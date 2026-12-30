//! Report a problem: everything needed to look into a problem with a game,
//! packed into one zip the player sends.
//!
//! What goes in: what the player wrote; Homeport's version and the system;
//! the game's ids and version (meta.json); the last run's log and the
//! latest crash reports; the moments marked in the game (Game > Report a
//! problem here: picture, figures, settings, a copy of the save then); what
//! the converter said about the game (unsupported instructions, suspect
//! switches, code learned at run time); and, when the player allows it, the
//! save. Never keys, never the game's own files. The player's home folder
//! is cut out of every path in the text files, and so is what was typed on
//! the game's keyboard and the profile's name (older versions logged them).

use std::io::Write;
use std::path::{Path, PathBuf};

/// Where reports are sent, when the build was given an address
/// (HOMEPORT_REPORT_URL, as the update feed is): a page the player opens
/// to attach the zip.
pub fn address() -> Option<&'static str> {
    option_env!("HOMEPORT_REPORT_URL").filter(|u| !u.is_empty())
}

/// The moments marked in the game, newest first.
pub fn marked(folder: &Path) -> Vec<PathBuf> {
    newest(&folder.join("problem_reports"), |p| p.is_dir())
}

fn newest(dir: &Path, keep: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| keep(p))
        .collect();
    v.sort();
    v.reverse();
    v
}

/// One line per thing a report would hold, for the player to read first.
pub fn contents(folder: &Path, include_save: bool) -> Vec<String> {
    let mut v = vec![
        "What you write here".to_owned(),
        "Homeport's version, your system (Windows or Linux, graphics card)".to_owned(),
        "The game's id and version, and which update and DLC it was prepared with".to_owned(),
    ];
    if folder.join("last_run.log").is_file() {
        v.push("The log of the last time you played".to_owned());
    }
    if folder.join("prepare.log").is_file() {
        v.push("The log of the last time it was prepared".to_owned());
    }
    let older = ["last_run.log", "prepare.log"].iter().flat_map(|l| swrc_profiles::older_logs(&folder.join(l))).filter(|p| p.is_file()).count();
    if older > 0 {
        v.push(if older == 1 { "The earlier log kept from the time before".to_owned() } else { format!("The {older} earlier logs kept from the times before") });
    }
    let crashes = newest(&folder.join("crash_reports"), |p| p.is_file()).len().min(3);
    if crashes > 0 {
        v.push(if crashes == 1 { "The last crash report".to_owned() } else { format!("The last {crashes} crash reports") });
    }
    let marks = marked(folder).len().min(3);
    if marks > 0 {
        v.push(match (marks, include_save) {
            (1, false) => "1 moment you marked in the game (a picture and performance figures)".to_owned(),
            (1, true) => "1 moment you marked in the game (a picture and performance figures, with a copy of your save at that moment)".to_owned(),
            (_, false) => format!("{marks} moments you marked in the game (a picture and performance figures)"),
            (_, true) => format!("{marks} moments you marked in the game (a picture and performance figures, with a copy of your save at that moment)"),
        });
    }
    v.push("What the converter noted about the game's code (no game code or files)".to_owned());
    if include_save && marks == 0 {
        v.push("A copy of your current save".to_owned());
    }
    v
}

/// The largest report: what a GitHub issue takes, with a little room.
const LIMIT: usize = 24 << 20;

/// Builds the report; returns the zip's path.
pub fn build(folder: &Path, described: &str, homeport_log: &str, include_save: bool) -> Result<PathBuf, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let name = crate::games::name(folder);
    let zip = build_zip(folder, described, homeport_log, include_save)?;
    // GitHub issues take attachments up to 25 MB: a report that would be
    // larger is made again without the saves (said in report.txt).
    let mut bytes = zip.finish();
    if bytes.len() > LIMIT && include_save {
        let mut again = build_zip(folder, described, homeport_log, false)?;
        again.add(
            "note.txt",
            b"The save was left out: with it the report was larger than an issue page takes (25 MB).",
        );
        bytes = again.finish();
    }
    let dir = folder.join("reports");
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    let path = dir.join(format!("Homeport report - {} - {stamp}.zip", crate::games::file_name_for(&name)));
    std::fs::write(&path, bytes).map_err(|e| format!("could not write {}: {e}", path.display()))?;
    Ok(path)
}

/// Everything in the report, as a zip not yet written.
fn build_zip(folder: &Path, described: &str, homeport_log: &str, include_save: bool) -> Result<Zip, String> {
    let name = crate::games::name(folder);
    let mut zip = Zip::default();
    let read = |p: &Path| std::fs::read_to_string(p).ok();
    let log = read(&folder.join("last_run.log")).unwrap_or_default();

    // The summary a person reads first.
    let mut gpu: Vec<&str> = log.lines().filter(|l| l.contains("rendering with") || l.starts_with("swrc ")).take(3).collect();
    // The system block (sysinfo.rs) of the last play, else of the last Prepare.
    let prepared_log = read(&folder.join("prepare.log")).unwrap_or_default();
    if let Some(b) = swrc_profiles::sysinfo::find_block(&log).or_else(|| swrc_profiles::sysinfo::find_block(&prepared_log)) {
        gpu.push(b);
    }
    let extras: Vec<String> = read(&folder.join("homeport_game.json"))
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .map(|v| {
            let file = |p: &str| Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let mut names: Vec<String> = v
                .get("nsp")
                .and_then(|x| x.as_str())
                .map(|n| format!("game: {}", file(n)))
                .into_iter()
                .collect();
            names.extend(
                v.get("extras")
                    .and_then(|x| x.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str())
                    .map(|n| format!("with: {}", file(n))),
            );
            names
        })
        .unwrap_or_default();
    let meta = read(&folder.join("meta.json")).and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let field = |k: &str| meta.as_ref().and_then(|m| m.get(k)).map(|v| v.to_string()).unwrap_or_else(|| "?".into());
    let summary = format!(
        "Homeport problem report\n\nGame: {name}\nTitle id: {}\nVersion: {}\n{}\n\nHomeport {} ({}) on {} {}\n{}\n\nWhat happened, in the player's words:\n\n{}\n",
        field("title_id"),
        field("version"),
        extras.join("\n"),
        crate::updater::VERSION,
        crate::updater::GIT,
        std::env::consts::OS,
        std::env::consts::ARCH,
        gpu.join("\n"),
        if described.trim().is_empty() { "(nothing written)" } else { described.trim() },
    );
    zip.add("report.txt", scrub(&summary).as_bytes());

    // The last run, whole when small, else its start (the system, what
    // was opened) and its end (what went wrong).
    if !log.is_empty() {
        zip.add("last_run.log", ends(&scrub(&log), 400 << 10, 1600 << 10).as_bytes());
    }
    if let Some(prepared) = read(&folder.join("prepare.log")).filter(|l| !l.trim().is_empty()) {
        zip.add("prepare.log", ends(&scrub(&prepared), 200 << 10, 800 << 10).as_bytes());
    }
    // The logs kept from before (rotate_log): a retry overwrote the one
    // that failed until 0.4.9. Smaller cuts: the newest says the most.
    for (log, start, end) in [("last_run.log", 200 << 10, 600 << 10), ("prepare.log", 100 << 10, 400 << 10)] {
        for older in swrc_profiles::older_logs(&folder.join(log)) {
            if let (Some(t), Some(n)) = (read(&older).filter(|t| !t.trim().is_empty()), older.file_name()) {
                zip.add(&n.to_string_lossy(), ends(&scrub(&t), start, end).as_bytes());
            }
        }
    }
    if !homeport_log.trim().is_empty() {
        zip.add("homeport_log.txt", ends(&scrub(homeport_log), 100 << 10, 400 << 10).as_bytes());
    }
    for c in newest(&folder.join("crash_reports"), |p| p.is_file()).into_iter().take(3) {
        if let (Some(t), Some(n)) = (read(&c), c.file_name()) {
            zip.add(&format!("crash_reports/{}", n.to_string_lossy()), scrub(&t).as_bytes());
        }
    }

    // The moments marked in the game.
    let marks: Vec<PathBuf> = marked(folder).into_iter().take(3).collect();
    for m in &marks {
        let at = format!("marked/{}", m.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        if let Some(t) = read(&m.join("diagnostics.txt")) {
            zip.add(&format!("{at}/diagnostics.txt"), scrub(&t).as_bytes());
        }
        // The picture as a PNG (a tenth of the BMP).
        if let Ok(img) = image::open(m.join("screenshot.bmp")) {
            let mut png = std::io::Cursor::new(Vec::new());
            if img.write_to(&mut png, image::ImageFormat::Png).is_ok() {
                zip.add(&format!("{at}/screenshot.png"), png.get_ref());
            }
        }
        if include_save {
            zip.add_tree(&m.join("save"), &format!("{at}/save"), 256 << 20);
        }
    }
    if include_save && marks.is_empty() {
        let slots = crate::games::Slots::load(folder);
        if let Some(slot) = slots.get(&slots.current) {
            zip.add_tree(&folder.join(&slot.dir), "save", 256 << 20);
        }
    }

    // What the converter said about this game's code: counts and
    // addresses, nothing of the game's own.
    if let Some(v) = read(&folder.join("recomp").join("recomp_report.json")).and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) {
        let pick = |k: &str| v.get(k).cloned().unwrap_or(serde_json::Value::Null);
        let unresolved = v.get("unresolved_indirect_jumps").and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(0);
        let short = serde_json::json!({
            "functions": pick("functions"), "instructions": pick("instructions"),
            "unimplemented_total": pick("unimplemented_total"), "unimplemented_by_class": pick("unimplemented_by_class"),
            "unresolved_indirect_jumps": unresolved, "suspect_jump_tables": pick("suspect_jump_tables"),
            "modules": pick("modules"),
        });
        zip.add("converter/report.json", serde_json::to_string_pretty(&short).unwrap_or_default().as_bytes());
    }
    for f in ["learned_functions.txt", "swrc_build_opt.txt"] {
        if let Some(t) = read(&folder.join("recomp").join(f)) {
            zip.add(&format!("converter/{f}"), scrub(&t).as_bytes());
        }
    }
    if let Some(t) = read(&folder.join("meta.json")) {
        zip.add("meta.json", t.as_bytes());
    }

    Ok(zip)
}

/// The start and the end of a long text, with a line saying what was cut.
fn ends(text: &str, head: usize, tail: usize) -> String {
    if text.len() <= head + tail {
        return text.to_owned();
    }
    let cut = |i: usize, back: bool| {
        let mut i = i;
        while !text.is_char_boundary(i) {
            i = if back { i - 1 } else { i + 1 };
        }
        i
    };
    let (a, b) = (cut(head, true), cut(text.len() - tail, false));
    format!("{}\n\n[... {} bytes left out ...]\n\n{}", &text[..a], b - a, &text[b..])
}

/// The text without the player's home folder (which holds their user
/// name) in its paths, without the LAN addresses local play logs, and
/// without typed text and profile names. (Before `ends` cuts a log: a cut
/// could part a line from what shows it holds typed text.)
fn scrub(text: &str) -> String {
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
    scrub_secret(&scrub_addresses(&scrub_home(&scrub_typed(text), &home)), crate::ocw::token().as_deref())
}

/// The text without the player's OpenCourse World token (the runtime never
/// logs it; this is in case anything ever does).
fn scrub_secret(text: &str, secret: Option<&str>) -> String {
    match secret.filter(|s| s.len() >= 8) {
        Some(s) if text.contains(s) => text.replace(s, "[OCW token removed]"),
        _ => text.to_owned(),
    }
}

/// Up to 0.4.0 the log held the text typed on the game's keyboard, the
/// text it started from and the name of the profile playing: cut out.
fn scrub_typed(text: &str) -> String {
    // How such a line goes on, and how it ends: the text (and the game's
    // question) can hold line breaks.
    const TYPED: [(&str, &str); 3] = [
        ("software keyboard asks \"", "\")"),
        ("software keyboard: the player entered \"", "\""),
        ("software keyboard answers \"", "\""),
    ];
    const MOST_LINES: usize = 20;
    let mut out = String::with_capacity(text.len());
    let mut inside: Option<(&str, usize)> = None;
    for line in text.split_inclusive('\n') {
        let words = line.trim_end_matches(['\r', '\n']);
        if let Some((end, left)) = inside {
            inside = (!words.ends_with(end) && left > 1).then_some((end, left - 1));
            continue;
        }
        if let Some((at, start, end)) = TYPED.iter().find_map(|(s, e)| words.find(s).map(|at| (at, *s, *e))) {
            let from = at + start.len();
            out.push_str(&words[..from - 1]);
            out.push_str("(text left out)\n");
            inside = (!words[from..].ends_with(end)).then_some((end, MOST_LINES));
        } else if let Some(at) = words.find("Playing as ").filter(|_| words.ends_with(" profiles)")) {
            out.push_str(&words[..at]);
            out.push_str("Playing as (name left out)");
            out.push_str(words.rfind(" (").map_or("", |i| &words[i..]));
            out.push('\n');
        } else {
            out.push_str(line);
        }
    }
    out
}

/// Local play's log lines (`ldn:`, `vsock:`) name machines on the player's
/// network: their addresses keep the first two numbers only (loopback
/// stays, it is the same on every machine).
fn scrub_addresses(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if !(line.contains("ldn:") || line.contains("vsock:")) {
            out.push_str(line);
            continue;
        }
        let b = line.as_bytes();
        let mut i = 0;
        while i < b.len() {
            // An a.b.c.d starting here (not inside a longer number).
            let start_ok = i == 0 || !(b[i - 1].is_ascii_digit() || b[i - 1] == b'.');
            if start_ok && b[i].is_ascii_digit() {
                let mut parts = Vec::new();
                let mut j = i;
                loop {
                    let k = j;
                    while j < b.len() && b[j].is_ascii_digit() && j - k < 3 {
                        j += 1;
                    }
                    if j == k {
                        break;
                    }
                    parts.push(&line[k..j]);
                    if parts.len() == 4 || j >= b.len() || b[j] != b'.' {
                        break;
                    }
                    j += 1;
                }
                let end_ok = j >= b.len() || !(b[j].is_ascii_digit());
                if parts.len() == 4 && end_ok {
                    if parts[0] == "127" {
                        out.push_str(&line[i..j]);
                    } else {
                        out.push_str(&format!("{}.{}.x.x", parts[0], parts[1]));
                    }
                    i = j;
                    continue;
                }
            }
            let ch = line[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn scrub_home(text: &str, home: &str) -> String {
    if home.len() < 4 {
        return text.to_owned();
    }
    let mut out = text.to_owned();
    for h in [home.to_owned(), home.replace('\\', "/"), home.replace('\\', "\\\\")] {
        out = out.replace(&h, "~");
    }
    out
}

/// A zip written whole in memory, files stored as they are (logs and a
/// save are small; no compression library needed).
#[derive(Default)]
pub(crate) struct Zip {
    data: Vec<u8>,
    /// (name, crc, size, offset of the local header)
    entries: Vec<(String, u32, u32, u32)>,
    /// Tests: files added deflated (name, packed size).
    #[cfg(test)]
    raw: Vec<(String, u32)>,
}

impl Zip {
    pub(crate) fn add(&mut self, name: &str, bytes: &[u8]) {
        let (Ok(size), Ok(offset)) = (u32::try_from(bytes.len()), u32::try_from(self.data.len())) else {
            return;
        };
        let crc = crc32(bytes);
        let d = &mut self.data;
        d.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        // Version 2.0, UTF-8 names, stored, no time.
        d.extend_from_slice(&[20, 0, 0, 8, 0, 0, 0, 0, 0x21, 0]);
        d.extend_from_slice(&crc.to_le_bytes());
        d.extend_from_slice(&size.to_le_bytes());
        d.extend_from_slice(&size.to_le_bytes());
        d.extend_from_slice(&(name.len() as u16).to_le_bytes());
        d.extend_from_slice(&0u16.to_le_bytes());
        d.extend_from_slice(name.as_bytes());
        d.extend_from_slice(bytes);
        self.entries.push((name.to_owned(), crc, size, offset));
    }

    /// Tests: a file already deflated (`size` bytes unpacked, their `crc`).
    #[cfg(test)]
    pub(crate) fn add_raw(&mut self, name: &str, packed: &[u8], size: u32, crc: u32) {
        let offset = self.data.len() as u32;
        let d = &mut self.data;
        d.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        d.extend_from_slice(&[20, 0, 0, 8, 8, 0, 0, 0, 0x21, 0]);
        d.extend_from_slice(&crc.to_le_bytes());
        d.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        d.extend_from_slice(&size.to_le_bytes());
        d.extend_from_slice(&(name.len() as u16).to_le_bytes());
        d.extend_from_slice(&0u16.to_le_bytes());
        d.extend_from_slice(name.as_bytes());
        d.extend_from_slice(packed);
        self.entries.push((name.to_owned(), crc, size, offset));
        self.raw.push((name.to_owned(), packed.len() as u32));
    }

    /// Every file under `dir`, as `at/...` (at most `limit` bytes in all).
    fn add_tree(&mut self, dir: &Path, at: &str, limit: usize) {
        let mut todo = vec![(dir.to_path_buf(), at.to_owned())];
        let mut total = 0;
        while let Some((d, at)) = todo.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let name = format!("{at}/{}", e.file_name().to_string_lossy());
                if e.path().is_dir() {
                    todo.push((e.path(), name));
                } else if let Ok(bytes) = std::fs::read(e.path()) {
                    total += bytes.len();
                    if total > limit {
                        return;
                    }
                    self.add(&name, &bytes);
                }
            }
        }
    }

    pub(crate) fn finish(mut self) -> Vec<u8> {
        let start = self.data.len() as u32;
        for (name, crc, size, offset) in &self.entries {
            #[cfg(not(test))]
            let (method, packed) = (0u8, *size);
            #[cfg(test)]
            let (method, packed) = self.raw.iter().find(|r| r.0 == *name).map_or((0u8, *size), |r| (8, r.1));
            let d = &mut self.data;
            d.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            d.extend_from_slice(&[20, 0, 20, 0, 0, 8, method, 0, 0, 0, 0x21, 0]);
            d.extend_from_slice(&crc.to_le_bytes());
            d.extend_from_slice(&packed.to_le_bytes());
            d.extend_from_slice(&size.to_le_bytes());
            d.extend_from_slice(&(name.len() as u16).to_le_bytes());
            d.extend_from_slice(&[0; 12]);
            d.extend_from_slice(&offset.to_le_bytes());
            d.extend_from_slice(name.as_bytes());
        }
        let size = self.data.len() as u32 - start;
        let n = self.entries.len() as u16;
        let d = &mut self.data;
        d.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        d.extend_from_slice(&[0; 4]);
        d.extend_from_slice(&n.to_le_bytes());
        d.extend_from_slice(&n.to_le_bytes());
        d.extend_from_slice(&size.to_le_bytes());
        d.extend_from_slice(&start.to_le_bytes());
        d.extend_from_slice(&0u16.to_le_bytes());
        let _ = d.flush();
        self.data
    }
}

/// What a report zip holds: (name, size) per file, from its directory.
pub fn entries(zip: &Path) -> Result<Vec<(String, u64)>, String> {
    let bytes = std::fs::read(zip).map_err(|e| format!("could not read {}: {e}", zip.display()))?;
    Ok(read_entries(&bytes)?.into_iter().map(|e| (e.0, e.2 as u64)).collect())
}

/// (name, offset of the local header, size) of each stored file.
fn read_entries(d: &[u8]) -> Result<Vec<(String, usize, usize)>, String> {
    let bad = || "not a report zip".to_string();
    let u16_at = |i: usize| d.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or_else(bad);
    let u32_at = |i: usize| d.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize).ok_or_else(bad);
    let end = (0..d.len().saturating_sub(21)).rev().find(|&i| d[i..i + 4] == [0x50, 0x4b, 5, 6]).ok_or_else(bad)?;
    let (n, mut at) = (u16_at(end + 10)?, u32_at(end + 16)?);
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        if d.get(at..at + 4) != Some(&[0x50, 0x4b, 1, 2][..]) {
            return Err(bad());
        }
        let (method, size, len, extra, comment, offset) = (u16_at(at + 10)?, u32_at(at + 24)?, u16_at(at + 28)?, u16_at(at + 30)?, u16_at(at + 32)?, u32_at(at + 42)?);
        let name = d.get(at + 46..at + 46 + len).ok_or_else(bad)?;
        if method != 0 {
            return Err(bad());
        }
        v.push((String::from_utf8_lossy(name).into_owned(), offset, size));
        at += 46 + len + extra + comment;
    }
    Ok(v)
}

/// A file of the player's save in a report (`save/...`, `marked/*/save/...`).
pub fn is_save(name: &str) -> bool {
    name.starts_with("save/") || (name.starts_with("marked/") && name.split('/').nth(2) == Some("save"))
}

/// The report again without the copies of the save, beside it ("... -
/// without save.zip"): what is sent when the player leaves the save out.
pub fn without_saves(zip: &Path) -> Result<PathBuf, String> {
    let d = std::fs::read(zip).map_err(|e| format!("could not read {}: {e}", zip.display()))?;
    let mut out = Zip::default();
    for (name, offset, size) in read_entries(&d)? {
        if is_save(&name) {
            continue;
        }
        let bad = || "not a report zip".to_string();
        let len = d.get(offset + 26..offset + 28).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or_else(bad)?;
        let extra = d.get(offset + 28..offset + 30).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or_else(bad)?;
        let start = offset + 30 + len + extra;
        out.add(&name, d.get(start..start + size).ok_or_else(bad)?);
    }
    let stem = zip.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let path = zip.with_file_name(format!("{stem} - without save.zip"));
    std::fs::write(&path, out.finish()).map_err(|e| format!("could not write {}: {e}", path.display()))?;
    Ok(path)
}

/// Where "Send to the Homeport team" goes: Homeport's server, or for tests
/// HOMEPORT_STATS_URL (only one on this computer).
pub fn send_address() -> String {
    let test = std::env::var("HOMEPORT_STATS_URL").ok().filter(|u| u.starts_with("http://127.0.0.1:"));
    format!("{}/report", test.as_deref().unwrap_or(crate::warmshare::DEFAULT_SERVER))
}

/// The largest report the team's server takes.
pub const SEND_LIMIT: u64 = 50 << 20;

/// Sends a report zip to the Homeport team (curl, as the rest of Homeport
/// does). Ok: the code to paste in a Discord post (`HP-7K3Q`). Err: why
/// not, in plain words.
pub fn send(zip: &Path) -> Result<String, String> {
    let size = std::fs::metadata(zip).map_err(|_| "The report file is gone. Make it again.".to_string())?.len();
    if size > SEND_LIMIT {
        return Err("The report is bigger than 50 MB. Leave the save out, or ask on Discord for an upload link.".into());
    }
    let mut c = std::process::Command::new("curl");
    c.args(["-q", "-s", "-w", "\n%{http_code}", "-A", "Homeport", "--max-filesize", "8192"])
        .args(["--connect-timeout", "10", "--max-time", "900", "-H", "Content-Type: application/zip", "--data-binary"])
        .arg(format!("@{}", zip.display()))
        .arg(send_address())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = c.output().map_err(|_| "Couldn't start curl, which Homeport sends with.".to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let (body, status) = text.rsplit_once('\n').unwrap_or(("", text.as_str()));
    answer(status.trim(), body)
}

/// What the server's answer means for the player.
fn answer(status: &str, body: &str) -> Result<String, String> {
    match status {
        "200" => serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v["code"].as_str().map(str::to_owned))
            .filter(|c| c.len() == 7 && c.starts_with("HP-") && c[3..].bytes().all(|b| b.is_ascii_alphanumeric()))
            .ok_or_else(|| "The server answered strangely. Try again later.".to_string()),
        "413" => Err("The report is bigger than the server takes (50 MB). Leave the save out, or ask on Discord for an upload link.".into()),
        "415" => Err("The server didn't take this file as a Homeport report.".into()),
        "429" => Err("You've sent several reports just now. Try again in an hour.".into()),
        "503" => Err("The server is busy. Try again in a few minutes.".into()),
        "507" => Err("The team's upload space is full right now. Try again tomorrow, or post the file on Discord.".into()),
        "000" | "" => Err("No connection to Homeport's server. Check your internet connection and try again.".into()),
        s => Err(format!("The server refused the report ({s}). Try again later.")),
    }
}

pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for b in bytes {
        crc ^= *b as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (!(crc & 1)).wrapping_add(1));
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_is_read_back_and_sent_without_its_save() {
        let dir = std::env::temp_dir().join(format!("swrc-report-send-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut z = Zip::default();
        z.add("report.txt", b"summary");
        z.add("marked/1/save/0/main.sav", b"save bytes");
        z.add("marked/1/screenshot.png", b"png");
        z.add("save/0/main.sav", b"current save");
        let path = dir.join("r.zip");
        std::fs::write(&path, z.finish()).unwrap();
        let all = entries(&path).unwrap();
        assert_eq!(all.len(), 4);
        assert_eq!(all.iter().filter(|e| is_save(&e.0)).count(), 2);
        let lean = without_saves(&path).unwrap();
        let left = entries(&lean).unwrap();
        assert_eq!(left, vec![("report.txt".to_string(), 7), ("marked/1/screenshot.png".to_string(), 3)]);
        assert!(!is_save("marked/1/diagnostics.txt") && !is_save("saves.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_servers_answers_in_plain_words() {
        assert_eq!(answer("200", r#"{"code":"HP-7K3Q"}"#), Ok("HP-7K3Q".to_string()));
        assert!(answer("200", r#"{"code":"<script>"}"#).is_err());
        assert!(answer("000", "").unwrap_err().contains("No connection"));
        assert!(answer("429", "").unwrap_err().contains("hour"));
        assert!(answer("413", "").unwrap_err().contains("50 MB"));
        assert!(send_address().ends_with("/report"));
    }

    #[test]
    fn crc_and_zip_layout() {
        // The standard check value.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let mut z = Zip::default();
        z.add("a.txt", b"hello");
        z.add("dir/b.txt", b"");
        let bytes = z.finish();
        assert_eq!(&bytes[..4], b"PK\x03\x04");
        // End record: two entries, and the directory where it says.
        let end = bytes.len() - 22;
        assert_eq!(&bytes[end..end + 4], b"PK\x05\x06");
        assert_eq!(u16::from_le_bytes([bytes[end + 10], bytes[end + 11]]), 2);
        let dir = u32::from_le_bytes(bytes[end + 16..end + 20].try_into().unwrap()) as usize;
        assert_eq!(&bytes[dir..dir + 4], b"PK\x01\x02");
    }

    #[test]
    fn typed_text_and_names_in_older_logs_are_cut_out() {
        let log = [
            "Playing as Sam (the 2nd) (1 of 3 profiles)",
            "[swrc] applet: software keyboard asks \"Sam's town?\" (up to 12 characters, starting with \"Eevee\")",
            "kept 1",
            "[swrc] applet: software keyboard: the player entered \"my \"secret\" word\"",
            "[swrc] applet: software keyboard: the player entered \"\"",
            "[swrc] applet: software keyboard asks \"Two",
            "lines, Sam?\" (up to 9 characters, starting with \"Eevee\")",
            "[swrc] applet: software keyboard answers \"secret\"",
            "[swrc] applet: software keyboard: the player cancelled",
            "[swrc] applet: software keyboard: the player entered 5 characters",
            "Playing as profile 1 of 3",
        ];
        let want = [
            "Playing as (name left out) (1 of 3 profiles)",
            "[swrc] applet: software keyboard asks (text left out)",
            "kept 1",
            "[swrc] applet: software keyboard: the player entered (text left out)",
            "[swrc] applet: software keyboard: the player entered (text left out)",
            "[swrc] applet: software keyboard asks (text left out)",
            "[swrc] applet: software keyboard answers (text left out)",
            "[swrc] applet: software keyboard: the player cancelled",
            "[swrc] applet: software keyboard: the player entered 5 characters",
            "Playing as profile 1 of 3",
            "",
        ];
        assert_eq!(scrub_typed(&(log.join("\n") + "\n")), want.join("\n"));
        // Windows line ends, and a log cut off inside the text.
        assert_eq!(scrub_typed(&(log.join("\r\n") + "\r\n")).replace('\r', ""), want.join("\n"));
        assert!(!scrub_typed("x software keyboard: the player entered \"sec").contains("sec"));
    }

    #[test]
    fn a_report_leaves_typed_text_out_of_every_log() {
        let dir = std::env::temp_dir().join(format!("homeport_report_typed_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mark = dir.join("problem_reports").join("100");
        std::fs::create_dir_all(&mark).unwrap();
        std::fs::create_dir_all(dir.join("crash_reports")).unwrap();
        let typed = "Playing as Zebedee (1 of 1 profiles)\n[swrc] applet: software keyboard: the player entered \"Zebedee\"\n";
        // Where a long log is cut: inside the typed text's line.
        let long = format!("{typed}{}{typed}{}", "x".repeat(500 << 10), "y".repeat((1600 << 10) - 10));
        std::fs::write(dir.join("last_run.log"), long).unwrap();
        for f in ["prepare.log", "crash_reports/crash_1.txt", "problem_reports/100/diagnostics.txt"] {
            std::fs::write(dir.join(f), typed).unwrap();
        }
        let bytes = std::fs::read(build(&dir, "", typed, false).unwrap()).unwrap();
        let has = |w: &str| bytes.windows(w.len()).any(|b| b == w.as_bytes());
        assert!(has("(text left out)") && has("crash_1.txt") && has("homeport_log.txt"));
        assert!(!has("Zebedee") && !has("bedee\""));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_ocw_token_is_cut_out() {
        let t = "ocw: sent NEX: AbCdEfGhIjKlMnOpQrStUv\nagain AbCdEfGhIjKlMnOpQrStUv";
        let s = scrub_secret(t, Some("AbCdEfGhIjKlMnOpQrStUv"));
        assert!(!s.contains("AbCdEfGhIjKlMnOpQrStUv"));
        assert_eq!(s.matches("[OCW token removed]").count(), 2);
        assert_eq!(scrub_secret(t, None), t);
        assert_eq!(scrub_secret("abc", Some("")), "abc");
    }

    #[test]
    fn local_play_addresses_are_cut_out() {
        let input = [
            "[swrc] ldn: joined 192.168.1.5 as node 1 (192.168.1.20:11452), version 1.2.3",
            "[swrc] vsock: fd 3 got 9 bytes from 127.0.0.2:12345",
            "frame 10.20.30.40 stays outside local play lines",
        ]
        .join(
            "
",
        );
        let want = [
            "[swrc] ldn: joined 192.168.x.x as node 1 (192.168.x.x:11452), version 1.2.3",
            "[swrc] vsock: fd 3 got 9 bytes from 127.0.0.2:12345",
            "frame 10.20.30.40 stays outside local play lines",
        ]
        .join(
            "
",
        );
        assert_eq!(scrub_addresses(&input), want);
    }

    #[test]
    fn home_is_cut_out_and_long_logs_keep_their_ends() {
        let t = scrub_home(r"opened C:\Users\sam\Games\x and C:/Users/sam/y", r"C:\Users\sam");
        assert_eq!(t, r"opened ~\Games\x and ~/y");
        let long = "a".repeat(1000) + "END";
        let e = ends(&long, 10, 3);
        assert!(e.starts_with("aaaaaaaaaa\n") && e.ends_with("END") && e.contains("left out"));
    }

    /// The logs kept from before go in, with the system block in the summary.
    #[test]
    fn a_report_holds_the_earlier_logs() {
        let dir = std::env::temp_dir().join(format!("homeport_report_older_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let block = swrc_profiles::sysinfo::block(&swrc_profiles::sysinfo::Facts { os: "Testix 1".into(), ..Default::default() });
        std::fs::write(dir.join("prepare.log"), format!("Homeport 0.4.9\n\n{block}second try\n")).unwrap();
        std::fs::write(dir.join("prepare.1.log"), "first try failed: zebra\n").unwrap();
        std::fs::write(dir.join("last_run.2.log"), "an old run: walrus\n").unwrap();
        assert!(contents(&dir, false).iter().any(|l| l == "The 2 earlier logs kept from the times before"));
        let bytes = std::fs::read(build(&dir, "", "", false).unwrap()).unwrap();
        let has = |w: &str| bytes.windows(w.len()).any(|b| b == w.as_bytes());
        assert!(has("prepare.1.log") && has("zebra") && has("last_run.2.log") && has("walrus"));
        assert!(has("System: Testix 1"), "the block in report.txt");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_report_holds_what_the_folder_has() {
        let dir = std::env::temp_dir().join(format!("homeport_report_test_{}", std::process::id()));
        let mark = dir.join("problem_reports").join("100");
        std::fs::create_dir_all(mark.join("save")).unwrap();
        std::fs::write(mark.join("diagnostics.txt"), "figures").unwrap();
        std::fs::write(mark.join("save").join("main"), [1, 2, 3]).unwrap();
        std::fs::write(dir.join("last_run.log"), "swrc 0.1.0\n[nvn] rendering with Vulkan on a card\n").unwrap();
        std::fs::write(dir.join("meta.json"), r#"{"title_id":"0100","version":0}"#).unwrap();
        let zip = build(&dir, "the screen went black", "", true).unwrap();
        let bytes = std::fs::read(&zip).unwrap();
        let has = |name: &str| bytes.windows(name.len()).any(|w| w == name.as_bytes());
        assert!(has("report.txt") && has("the screen went black") && has("last_run.log"));
        assert!(has("marked/100/diagnostics.txt") && has("marked/100/save/main"));
        // Without the save when the player says no.
        let zip = build(&dir, "", "", false).unwrap();
        let bytes = std::fs::read(&zip).unwrap();
        assert!(!bytes.windows(9).any(|w| w == b"save/main"));
        assert_eq!(contents(&dir, true).len(), 6);
        let _ = std::fs::remove_dir_all(dir);
    }
}
