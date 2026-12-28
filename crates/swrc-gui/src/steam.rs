//! "Add to Steam": the prepared game as a non-Steam game, so it shows in
//! the Steam library and, on a Steam Deck, in Game Mode.
//!
//! Steam keeps non-Steam games in `userdata/<account>/config/shortcuts.vdf`
//! (binary KeyValues). Steam reads it when it starts and writes it back when
//! shortcuts change, so a running Steam shows the new entry after a restart.
//! The file is backed up (`shortcuts.vdf.bak`) before every change. An entry
//! Homeport made for the game is brought up to date instead of added twice;
//! another program's of the same name (an emulator's) stays.

use std::path::{Path, PathBuf};

use crate::sgdb::{self, Art, Kind};

/// A binary KeyValues value.
#[derive(Clone, Debug, PartialEq)]
enum Value {
    Map(Vec<(String, Value)>),
    Str(Vec<u8>),
    Int(u32),
    /// Float (type 3) or 64-bit integer (type 7): kept as read.
    Raw(u8, Vec<u8>),
}

fn parse_map(b: &[u8], at: &mut usize) -> Result<Vec<(String, Value)>, String> {
    let mut out = Vec::new();
    loop {
        let t = *b.get(*at).ok_or("shortcuts.vdf ends early")?;
        *at += 1;
        if t == 8 {
            return Ok(out);
        }
        let name = cstr(b, at)?;
        let v = match t {
            0 => Value::Map(parse_map(b, at)?),
            1 => Value::Str(cstr(b, at)?.into_bytes()),
            2 => {
                let v = b.get(*at..*at + 4).ok_or("shortcuts.vdf ends early")?;
                *at += 4;
                Value::Int(u32::from_le_bytes(v.try_into().unwrap()))
            }
            3 | 7 => {
                let n = if t == 3 { 4 } else { 8 };
                let v = b.get(*at..*at + n).ok_or("shortcuts.vdf ends early")?.to_vec();
                *at += n;
                Value::Raw(t, v)
            }
            _ => return Err(format!("shortcuts.vdf has a value type ({t}) Homeport doesn't know; nothing was changed")),
        };
        out.push((name, v));
    }
}

fn cstr(b: &[u8], at: &mut usize) -> Result<String, String> {
    let end = b[*at..].iter().position(|c| *c == 0).ok_or("shortcuts.vdf ends early")?;
    let s = String::from_utf8_lossy(&b[*at..*at + end]).into_owned();
    *at += end + 1;
    Ok(s)
}

fn write_map(m: &[(String, Value)], out: &mut Vec<u8>) {
    for (k, v) in m {
        let t = match v {
            Value::Map(_) => 0,
            Value::Str(_) => 1,
            Value::Int(_) => 2,
            Value::Raw(t, _) => *t,
        };
        out.push(t);
        out.extend_from_slice(k.as_bytes());
        out.push(0);
        match v {
            Value::Map(m) => write_map(m, out),
            Value::Str(s) => {
                out.extend_from_slice(s);
                out.push(0);
            }
            Value::Int(i) => out.extend_from_slice(&i.to_le_bytes()),
            Value::Raw(_, r) => out.extend_from_slice(r),
        }
    }
    out.push(8);
}

/// CRC-32 (IEEE), as Steam uses for non-Steam game ids.
fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

/// The id Steam gives a non-Steam game (also names its artwork in grid/).
pub fn app_id(exe_quoted: &str, name: &str) -> u32 {
    crc32(format!("{exe_quoted}{name}").as_bytes()) | 0x8000_0000
}

/// A shortcut to add.
#[derive(Clone)]
pub struct Shortcut {
    pub name: String,
    pub exe: PathBuf,
    pub start_dir: PathBuf,
    pub args: Vec<String>,
    pub icon: Option<PathBuf>,
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\\\""))
}

impl Shortcut {
    fn options(&self) -> String {
        self.args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
    }

    fn entry(&self) -> Vec<(String, Value)> {
        let exe = quote(&self.exe.display().to_string());
        let s = |v: &str| Value::Str(v.as_bytes().to_vec());
        vec![
            ("appid".into(), Value::Int(app_id(&exe, &self.name))),
            ("AppName".into(), s(&self.name)),
            ("Exe".into(), s(&exe)),
            ("StartDir".into(), s(&quote(&self.start_dir.display().to_string()))),
            ("icon".into(), s(&self.icon.as_ref().map(|i| i.display().to_string()).unwrap_or_default())),
            ("ShortcutPath".into(), s("")),
            ("LaunchOptions".into(), s(&self.options())),
            ("IsHidden".into(), Value::Int(0)),
            ("AllowDesktopConfig".into(), Value::Int(1)),
            ("AllowOverlay".into(), Value::Int(1)),
            ("OpenVR".into(), Value::Int(0)),
            ("Devkit".into(), Value::Int(0)),
            ("DevkitGameID".into(), s("")),
            ("DevkitOverrideAppID".into(), Value::Int(0)),
            ("LastPlayTime".into(), Value::Int(0)),
            ("FlatpakAppID".into(), s("")),
            ("tags".into(), Value::Map(Vec::new())),
        ]
    }
}

/// Whether a shortcut that starts `exe` is one Homeport made: Homeport, its
/// player (earlier versions), or a portable copy's script.
fn is_ours(exe: &str) -> bool {
    let name = exe.trim().trim_matches('"').rsplit(['/', '\\']).next().unwrap_or_default().to_ascii_lowercase();
    ["swrc-gui", "swrc-gui.exe", "swrc", "swrc.exe", "play.bat", "play.sh"].contains(&&*name)
}

/// `shortcuts.vdf` with `sc` added (or Homeport's entry of that name brought
/// up to date).
fn with_shortcut(old: Option<&[u8]>, sc: &Shortcut) -> Result<Vec<u8>, String> {
    let mut root = match old {
        Some(b) if !b.is_empty() => {
            let mut at = 0;
            parse_map(b, &mut at)?
        }
        _ => Vec::new(),
    };
    if !root.iter().any(|(k, _)| k.eq_ignore_ascii_case("shortcuts")) {
        root.push(("shortcuts".into(), Value::Map(Vec::new())));
    }
    let Some((_, Value::Map(list))) = root.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case("shortcuts")) else {
        return Err("shortcuts.vdf isn't laid out as expected; nothing was changed".into());
    };
    let text = |m: &[(String, Value)], key: &str| {
        m.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).and_then(|(_, v)| match v {
            Value::Str(s) => Some(String::from_utf8_lossy(s).into_owned()),
            _ => None,
        })
    };
    let same = |v: &Value| match v {
        Value::Map(m) => text(m, "AppName").as_deref() == Some(&sc.name) && text(m, "Exe").is_some_and(|e| is_ours(&e)),
        _ => false,
    };
    match list.iter_mut().find(|(_, v)| same(v)) {
        // What Homeport doesn't set (hidden, collections, last played, the
        // overlay) stays as the player has it, and so do launch options
        // they added to Homeport's own.
        Some((_, Value::Map(m))) => {
            let args = sc.options();
            let theirs = text(m, "LaunchOptions").filter(|o| !args.is_empty() && o.contains(&args));
            for (k, v) in sc.entry() {
                if !["appid", "AppName", "Exe", "StartDir", "icon", "LaunchOptions"].contains(&&*k) && m.iter().any(|(o, _)| o.eq_ignore_ascii_case(&k)) {
                    continue;
                }
                let v = match &theirs {
                    Some(o) if k == "LaunchOptions" => Value::Str(o.clone().into_bytes()),
                    _ => v,
                };
                match m.iter_mut().find(|(o, _)| o.eq_ignore_ascii_case(&k)) {
                    Some((_, old)) => *old = v,
                    None => m.push((k, v)),
                }
            }
        }
        Some(_) => {}
        None => {
            let n = list.len().to_string();
            list.push((n, Value::Map(sc.entry())));
        }
    }
    // Keys stay "0", "1", ... in order, as Steam writes them.
    for (i, (k, _)) in list.iter_mut().enumerate() {
        *k = i.to_string();
    }
    let mut out = Vec::new();
    write_map(&root, &mut out);
    Ok(out)
}

/// Steam's install folders on this machine (native, Flatpak, Windows).
fn steam_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(h) = std::env::var_os("HOME").map(PathBuf::from) {
        v.push(h.join(".local/share/Steam"));
        v.push(h.join(".steam/steam"));
        v.push(h.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"));
    }
    if cfg!(windows) {
        let mut reg = std::process::Command::new("reg");
        reg.args(["query", r"HKCU\Software\Valve\Steam", "/v", "SteamPath"]);
        // No console window flashing up (Homeport is a windowed program).
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            reg.creation_flags(0x0800_0000);
        }
        if let Ok(out) = reg.output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            if let Some(p) = text.lines().find_map(|l| l.split_once("REG_SZ").map(|(_, v)| v.trim().to_string())) {
                v.push(PathBuf::from(p));
            }
        }
        v.push(PathBuf::from(r"C:\Program Files (x86)\Steam"));
    }
    // ~/.steam/steam is usually a link to ~/.local/share/Steam.
    let mut seen = Vec::new();
    v.retain(|d| match std::fs::canonicalize(d) {
        Ok(c) if !seen.contains(&c) => {
            seen.push(c);
            true
        }
        _ => false,
    });
    v
}

/// Each Steam account's config folder (userdata/<account>/config).
pub fn account_dirs() -> Vec<PathBuf> {
    // HOMEPORT_STEAM_USERDATA=<a userdata folder>: that one only (tests,
    // on a copy; the real ones are left alone).
    if let Some(u) = std::env::var_os("HOMEPORT_STEAM_USERDATA") {
        return std::fs::read_dir(u)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path().join("config"))
            .filter(|c| c.is_dir())
            .collect();
    }
    let mut out = Vec::new();
    for steam in steam_dirs() {
        for e in std::fs::read_dir(steam.join("userdata")).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name != "0" && name.chars().all(|c| c.is_ascii_digit()) && e.path().join("config").is_dir() {
                out.push(e.path().join("config"));
            }
        }
    }
    out
}

/// The game's name from its control.nacp (American English first, then
/// the first language that has one), as `swrc extract` writes it.
pub fn nacp_name(output: &Path) -> Option<String> {
    let b = std::fs::read(output.join("control").join("control.nacp")).ok()?;
    (0..16).find_map(|i| {
        let e = b.get(i * 0x300..i * 0x300 + 0x200)?;
        let n = e.iter().position(|c| *c == 0).unwrap_or(e.len());
        let s = String::from_utf8_lossy(&e[..n]).trim().to_string();
        (!s.is_empty()).then_some(s)
    })
}

/// The game's icon (a JPEG; American English first).
pub fn icon_jpeg(output: &Path) -> Option<Vec<u8>> {
    let dir = output.join("control");
    std::fs::read(dir.join("icon_AmericanEnglish.dat")).ok().or_else(|| {
        let mut icons: Vec<PathBuf> = std::fs::read_dir(&dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("icon_")))
            .collect();
        icons.sort();
        std::fs::read(icons.first()?).ok()
    })
}

/// Library artwork from the square icon: a blurred, darkened fill of it
/// behind the icon, at Steam's sizes.
fn artwork(icon: &image::RgbImage, w: u32, h: u32, icon_size: u32) -> image::RgbImage {
    use image::imageops::{FilterType, resize};
    let side = w.max(h);
    // Blur: shrink hard, then grow back smoothly.
    let small = resize(icon, 12, 12, FilterType::Triangle);
    let fill = resize(&small, side, side, FilterType::Triangle);
    let mut out = image::imageops::crop_imm(&fill, (side - w) / 2, (side - h) / 2, w, h).to_image();
    for p in out.pixels_mut() {
        for c in p.0.iter_mut() {
            *c = (*c as u32 * 55 / 100) as u8;
        }
    }
    if icon_size > 0 {
        let i = resize(icon, icon_size, icon_size, FilterType::Lanczos3);
        image::imageops::overlay(&mut out, &i, ((w - icon_size) / 2) as i64, ((h - icon_size) / 2) as i64);
    }
    out
}

/// The capsule (600x900), wide capsule (920x430), hero (1920x620) and
/// logo made from the game's JPEG icon, as PNGs.
fn made_art(jpeg: &[u8]) -> Result<Vec<Art>, String> {
    let icon = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg)
        .map_err(|e| format!("the game's icon: {e}"))?
        .to_rgb8();
    let png = |img: image::DynamicImage| -> Result<Vec<u8>, String> {
        let mut b = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut b), image::ImageFormat::Png).map_err(|e| e.to_string())?;
        Ok(b)
    };
    let mut out = Vec::new();
    for (kind, w, h, s) in [(Kind::Grid, 600, 900, 520), (Kind::Wide, 920, 430, 380), (Kind::Hero, 1920, 620, 0)] {
        out.push(Art { kind, bytes: png(artwork(&icon, w, h, s).into())?, ext: "png" });
    }
    // The logo (the box over the hero, and in a Steam Deck's game menu):
    // the icon with rounded corners on transparency.
    let n = 400u32;
    let small = image::imageops::resize(&icon, n, n, image::imageops::FilterType::Lanczos3);
    let r = 48.0_f32;
    let logo = image::RgbaImage::from_fn(n, n, |x, y| {
        let p = small.get_pixel(x, y);
        let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
        let (qx, qy) = ((r - fx).max(fx - (n as f32 - r)).max(0.0), (r - fy).max(fy - (n as f32 - r)).max(0.0));
        let a = if qx > 0.0 && qy > 0.0 {
            (r - (qx * qx + qy * qy).sqrt() + 0.5).clamp(0.0, 1.0)
        } else {
            1.0
        };
        image::Rgba([p[0], p[1], p[2], (a * 255.0) as u8])
    });
    out.push(Art { kind: Kind::Logo, bytes: png(logo.into())?, ext: "png" });
    Ok(out)
}

/// Which art files in grid/ Homeport wrote (file name: SHA-256): those it
/// may replace. Any other picture there is the player's own, and stays.
const OURS: &str = "homeport_art.json";

fn sha(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// What placing art did.
#[derive(Debug, Default, PartialEq)]
pub struct Placed {
    pub written: usize,
    /// Kinds left alone: the player set their own.
    pub kept: usize,
    /// The shortcut's icon file, when there is one in grid/.
    pub icon: Option<PathBuf>,
}

/// Writes `art` for `app_id` into `grid` (the first of each kind wins),
/// never over a picture the player put there.
pub fn place_art(grid: &Path, app_id: u32, art: &[Art]) -> Result<Placed, String> {
    std::fs::create_dir_all(grid).map_err(|e| format!("could not make {}: {e}", grid.display()))?;
    let record = grid.join(OURS);
    let mut ours: serde_json::Map<String, serde_json::Value> = std::fs::read(&record)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let mut placed = Placed::default();
    let mut done = Vec::new();
    for a in art {
        if done.contains(&a.kind) {
            continue;
        }
        done.push(a.kind);
        let mut theirs = false;
        for ext in ["png", "jpg", "jpeg", "webp"] {
            let name = sgdb::file_name(app_id, a.kind, ext);
            let p = grid.join(&name);
            let Ok(old) = std::fs::read(&p) else { continue };
            // Homeport's: as recorded, or the very picture it would make
            // now (art from before the record, made from the icon).
            let made = art.iter().any(|x| x.kind == a.kind && x.bytes == old);
            if made || ours.get(&name).and_then(|h| h.as_str()) == Some(sha(&old).as_str()) {
                let _ = std::fs::remove_file(&p);
                ours.remove(&name);
            } else {
                theirs = true;
                if a.kind == Kind::Icon {
                    placed.icon = Some(p);
                }
            }
        }
        if theirs {
            placed.kept += 1;
            continue;
        }
        let name = sgdb::file_name(app_id, a.kind, a.ext);
        let p = grid.join(&name);
        std::fs::write(&p, &a.bytes).map_err(|e| format!("could not write {}: {e}", p.display()))?;
        ours.insert(name, sha(&a.bytes).into());
        placed.written += 1;
        if a.kind == Kind::Icon {
            placed.icon = Some(p);
        }
    }
    std::fs::write(&record, serde_json::to_vec_pretty(&ours).unwrap_or_default()).map_err(|e| e.to_string())?;
    Ok(placed)
}

/// Adds `sc` for every Steam account here, with library art: from
/// SteamGridDB when `key` (the player's API key) is given and it answers,
/// else made from `icon` (the game's JPEG icon). Says what happened.
pub fn add(sc: &Shortcut, icon: Option<&[u8]>, key: Option<&str>) -> Result<String, String> {
    add_with(sc, icon, key, &sgdb::Curl, &sgdb::api(), &account_dirs())
}

pub fn add_with(sc: &Shortcut, icon: Option<&[u8]>, key: Option<&str>, fetch: &dyn sgdb::Fetch, api: &str, accounts: &[PathBuf]) -> Result<String, String> {
    let added = add_detail(sc, icon, key, fetch, api, accounts)?;
    let note = match &added.art {
        ArtFrom::NoKey => String::new(),
        ArtFrom::Sgdb(found) => format!(" Its pictures are from SteamGridDB (\"{found}\")."),
        ArtFrom::SgdbNone => " SteamGridDB had no pictures for it: they're made from the game's icon.".into(),
        ArtFrom::SgdbFailed(e) => format!(" No pictures from SteamGridDB ({e}): they're made from the game's icon."),
    };
    let mut note = note;
    if added.kept > 0 {
        note.push_str(&if added.kept == 1 { " 1 picture you set yourself stayed.".to_owned() } else { format!(" {} pictures you set yourself stayed.", added.kept) });
    }
    let restart = if cfg!(windows) {
        "Restart Steam to see it in your library."
    } else {
        "Restart Steam to see it in your library (in Game Mode: Steam button > Power > Restart Steam). It's under Non-Steam."
    };
    Ok(format!("Added \"{}\" to Steam. {restart}{note}", added.name))
}

/// Where a shortcut's pictures came from.
#[derive(Clone, Debug, PartialEq)]
pub enum ArtFrom {
    /// No SteamGridDB key: made from the game's icon.
    NoKey,
    /// From SteamGridDB, for the game it has under this name.
    Sgdb(String),
    /// SteamGridDB answered but had none: made from the icon.
    SgdbNone,
    /// SteamGridDB couldn't be asked (why): made from the icon.
    SgdbFailed(String),
}

/// What add_detail did.
#[derive(Clone, Debug, PartialEq)]
pub struct Added {
    pub name: String,
    pub art: ArtFrom,
    /// Pictures the player had set themselves, left alone.
    pub kept: usize,
}

/// add_with, saying what happened as data rather than words.
pub fn add_detail(sc: &Shortcut, icon: Option<&[u8]>, key: Option<&str>, fetch: &dyn sgdb::Fetch, api: &str, accounts: &[PathBuf]) -> Result<Added, String> {
    if accounts.is_empty() {
        return Err("Steam wasn't found (no userdata folder). Install Steam and sign in once, then try again.".into());
    }
    let (mut art, from) = match key.map(str::trim).filter(|k| !k.is_empty()) {
        None => (Vec::new(), ArtFrom::NoKey),
        Some(k) => match sgdb::fetch_art(fetch, api, k, &sc.name) {
            Ok((found, art)) if !art.is_empty() => (art, ArtFrom::Sgdb(found)),
            Ok(_) => (Vec::new(), ArtFrom::SgdbNone),
            Err(e) => (Vec::new(), ArtFrom::SgdbFailed(e)),
        },
    };
    // What SteamGridDB didn't have, from the icon.
    if let Some(jpeg) = icon {
        art.extend(made_art(jpeg)?);
    }
    let mut kept = 0;
    for dir in accounts {
        let path = dir.join("shortcuts.vdf");
        let old = read_shortcuts(&path)?;
        let exe = quote(&sc.exe.display().to_string());
        let placed = place_art(&dir.join("grid"), app_id(&exe, &sc.name), &art)?;
        kept = kept.max(placed.kept);
        let mut sc = sc.clone();
        if let Some(i) = placed.icon {
            sc.icon = Some(i);
        }
        let new = with_shortcut(old.as_deref(), &sc)?;
        if let Some(old) = &old {
            back_up(dir, old)?;
        }
        // Whole or not at all: it holds the player's other shortcuts too.
        swrc_profiles::write_atomic(&path, &new).map_err(|e| format!("could not write {}: {e}", path.display()))?;
    }
    Ok(Added { name: sc.name.clone(), art: from, kept })
}

/// Whether Steam is running here now (then a new shortcut shows only
/// after it restarts).
pub fn steam_running() -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq steam.exe", "/NH"])
            .creation_flags(0x0800_0000)
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains("steam.exe"))
    }
    #[cfg(not(windows))]
    {
        std::fs::read_dir("/proc").into_iter().flatten().flatten().any(|e| {
            e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit())
                && std::fs::read_to_string(e.path().join("comm")).is_ok_and(|c| matches!(c.trim(), "steam" | "steamwebhelper"))
        })
    }
}

/// shortcuts.vdf; None only when there is none. One that is there but can't
/// be read just now (Steam or a virus scanner has it open) is an error: taken
/// for none, a new file would replace the player's other shortcuts.
fn read_shortcuts(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let mut tries = 0;
    loop {
        match std::fs::read(path) {
            Ok(b) => return Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) if tries < 10 => std::thread::sleep(std::time::Duration::from_millis(100)),
            Err(e) => {
                return Err(format!("Steam's list of shortcuts, {}, can't be read just now ({e}). Nothing was changed: close Steam and try again.", path.display()));
            }
        }
        tries += 1;
    }
}

/// Keeps `old` (an account's shortcuts.vdf) before a change: the latest as
/// shortcuts.vdf.bak, and the very first as it was before Homeport.
fn back_up(dir: &Path, old: &[u8]) -> Result<(), String> {
    let first = dir.join("shortcuts.vdf.before-homeport");
    // (Not when Homeport has been here already: that .bak is older.)
    if !first.exists() {
        let bak = std::fs::read(dir.join("shortcuts.vdf.bak"));
        let _ = swrc_profiles::write_atomic(&first, bak.as_deref().unwrap_or(old));
    }
    std::fs::write(dir.join("shortcuts.vdf.bak"), old).map_err(|e| format!("could not back up {}: {e}", dir.join("shortcuts.vdf").display()))
}

/// `text` with the folder `old` replaced by `new` wherever it stands as a
/// folder of its own or the start of a path in it; not in "Bayonetta 2" for
/// "Bayonetta". `options`: launch options, where outside quotes a space ends
/// a path too.
fn retarget_text(text: &str, old: &str, new: &str, options: bool) -> Option<String> {
    let mut out = String::new();
    let (mut at, mut hit) = (0, false);
    while let Some(i) = text[at..].find(old).map(|i| at + i) {
        let end = i + old.len();
        let quoted = text[..i].matches('"').count() % 2 == 1;
        let starts = text[..i].chars().next_back().is_none_or(|c| c == '"' || c == '\'' || c == '=' || c.is_whitespace());
        let ends = match text[end..].chars().next() {
            None | Some('"' | '\'' | '/' | '\\') => true,
            Some(c) => options && !quoted && c.is_whitespace(),
        };
        out.push_str(&text[at..i]);
        if starts && ends {
            out.push_str(new);
            hit = true;
        } else {
            out.push_str(old);
        }
        at = end;
    }
    out.push_str(&text[at..]);
    hit.then_some(out)
}

/// Points Steam shortcuts at a game's new folder after it moved: every
/// shortcut whose start folder, launch options or icon name `old` gets
/// `new` there instead (shortcuts.vdf backed up first). Returns how many.
pub fn retarget(old: &Path, new: &Path) -> Result<usize, String> {
    let (old_s, new_s) = (old.display().to_string(), new.display().to_string());
    let mut changed = 0;
    for dir in account_dirs() {
        let path = dir.join("shortcuts.vdf");
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let (out, here) = retarget_vdf(&bytes, &old_s, &new_s)?;
        if here > 0 {
            back_up(&dir, &bytes)?;
            swrc_profiles::write_atomic(&path, &out).map_err(|e| format!("could not write {}: {e}", path.display()))?;
            changed += here;
        }
    }
    Ok(changed)
}

/// shortcuts.vdf with `old` replaced by `new` in each shortcut's start
/// folder, launch options and icon; and how many shortcuts changed.
fn retarget_vdf(bytes: &[u8], old: &str, new: &str) -> Result<(Vec<u8>, usize), String> {
    let mut at = 0;
    let mut root = parse_map(bytes, &mut at)?;
    let mut changed = 0;
    for (_, list) in root.iter_mut().filter(|(k, _)| k.eq_ignore_ascii_case("shortcuts")) {
        let Value::Map(list) = list else { continue };
        for (_, entry) in list.iter_mut() {
            let Value::Map(fields) = entry else { continue };
            let mut hit = false;
            for (k, v) in fields.iter_mut() {
                if !["StartDir", "LaunchOptions", "icon"].iter().any(|n| k.eq_ignore_ascii_case(n)) {
                    continue;
                }
                if let Value::Str(b) = v {
                    let text = String::from_utf8_lossy(b).into_owned();
                    if let Some(t) = retarget_text(&text, old, new, k.eq_ignore_ascii_case("LaunchOptions")) {
                        *b = t.into_bytes();
                        hit = true;
                    }
                }
            }
            changed += hit as usize;
        }
    }
    let mut out = Vec::new();
    write_map(&root, &mut out);
    Ok((out, changed))
}

/// A tidy name from the game's file name: "Pokemon Shield [0100…][v0].nsp"
/// gives "Pokemon Shield".
pub fn name_from_file(p: &Path) -> String {
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut out = String::new();
    let mut depth = 0;
    for c in stem.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(if c == '_' { ' ' } else { c }),
            _ => {}
        }
    }
    let name = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() { "Homeport game".into() } else { name }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retargets_a_moved_game() {
        let game = Shortcut {
            name: "Game".into(),
            exe: PathBuf::from(r"C:\Homeport\swrc-gui.exe"),
            start_dir: PathBuf::from(r"C:\Games\Game"),
            args: vec!["--launch".into(), r"C:\Games\Game".into()],
            icon: Some(PathBuf::from(r"C:\Games\Game\control\icon.png")),
        };
        let other = Shortcut {
            name: "Other".into(),
            start_dir: PathBuf::from(r"D:\Other"),
            args: vec![],
            icon: None,
            ..game.clone()
        };
        let vdf = with_shortcut(Some(&with_shortcut(None, &game).unwrap()), &other).unwrap();
        let (out, n) = retarget_vdf(&vdf, r"C:\Games\Game", r"A:\Homeport Games\Game").unwrap();
        assert_eq!(n, 1);
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains(r#""A:\Homeport Games\Game""#));
        assert!(text.contains(r"A:\Homeport Games\Game\control\icon.png"));
        assert!(!text.contains(r"C:\Games\Game"));
        assert!(text.contains(r"D:\Other"));
        // The game's id doesn't depend on its folder: Steam keeps its artwork.
        let mut at = 0;
        assert_eq!(parse_map(&out, &mut at).unwrap().len(), 1);
    }

    fn sc(name: &str) -> Shortcut {
        Shortcut {
            name: name.into(),
            exe: "/home/deck/homeport/swrc".into(),
            start_dir: "/home/deck/homeport".into(),
            args: vec!["run".into(), "--module".into(), "/home/deck/game dir/game.so".into()],
            icon: None,
        }
    }

    #[test]
    fn crc() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn adds_then_replaces() {
        let first = with_shortcut(None, &sc("Game")).unwrap();
        let mut at = 0;
        let root = parse_map(&first, &mut at).unwrap();
        assert_eq!(at, first.len());
        let Value::Map(list) = &root[0].1 else { panic!() };
        assert_eq!(list.len(), 1);
        // Same name: replaced, not added twice; another name is added.
        let again = with_shortcut(Some(&first), &sc("Game")).unwrap();
        assert_eq!(again, first);
        let two = with_shortcut(Some(&first), &sc("Other")).unwrap();
        let mut at = 0;
        let root = parse_map(&two, &mut at).unwrap();
        let Value::Map(list) = &root[0].1 else { panic!() };
        assert_eq!(list.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["0", "1"]);
        let Value::Map(e) = &list[0].1 else { panic!() };
        let opts = e.iter().find(|(k, _)| k == "LaunchOptions").unwrap();
        assert_eq!(opts.1, Value::Str(br#""run" "--module" "/home/deck/game dir/game.so""#.to_vec()));
    }

    #[test]
    fn keeps_unknown_values() {
        // A float and a 64-bit value round-trip unchanged.
        let mut b = vec![0];
        b.extend_from_slice(b"shortcuts\0");
        b.extend_from_slice(b"\x000\0\x03f\0\x00\x00\x80\x3f\x07q\0\x01\x02\x03\x04\x05\x06\x07\x08\x08");
        b.extend_from_slice(&[8, 8]);
        let mut at = 0;
        let root = parse_map(&b, &mut at).unwrap();
        let mut out = Vec::new();
        write_map(&root, &mut out);
        assert_eq!(out, b);
    }

    /// Reads this machine's shortcuts.vdf files and checks they re-encode
    /// byte for byte (read only): cargo test -p swrc-gui -- --ignored real
    #[test]
    #[ignore]
    fn real_files_round_trip() {
        let accounts = account_dirs();
        println!("{} Steam account(s)", accounts.len());
        for dir in accounts {
            let Ok(b) = std::fs::read(dir.join("shortcuts.vdf")) else { continue };
            let mut at = 0;
            let root = parse_map(&b, &mut at).unwrap();
            let mut out = Vec::new();
            write_map(&root, &mut out);
            assert_eq!(out, b, "{}", dir.display());
            let Value::Map(list) = &root[0].1 else { panic!() };
            println!("{}: {} shortcut(s), round-trips", dir.display(), list.len());
        }
    }

    #[test]
    fn artwork_sizes() {
        let icon = image::RgbImage::from_fn(256, 256, |x, y| image::Rgb([x as u8, y as u8, 128]));
        for (w, h, s) in [(600, 900, 520), (920, 430, 380), (1920, 620, 0)] {
            assert_eq!(artwork(&icon, w, h, s).dimensions(), (w, h));
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hp_steam_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn jpeg() -> Vec<u8> {
        let mut b = Vec::new();
        image::RgbImage::from_fn(64, 64, |x, y| image::Rgb([x as u8 * 4, y as u8 * 4, 90]))
            .write_to(&mut std::io::Cursor::new(&mut b), image::ImageFormat::Jpeg)
            .unwrap();
        b
    }

    fn entry_of(vdf: &[u8], key: &str) -> String {
        let mut at = 0;
        let root = parse_map(vdf, &mut at).unwrap();
        let Value::Map(list) = &root[0].1 else { panic!() };
        let Value::Map(e) = &list[0].1 else { panic!() };
        match &e.iter().find(|(k, _)| k == key).unwrap().1 {
            Value::Str(s) => String::from_utf8_lossy(s).into_owned(),
            Value::Int(n) => n.to_string(),
            v => format!("{v:?}"),
        }
    }

    /// No key: the art is made from the icon, as before; nothing asked of
    /// the network.
    #[test]
    fn adds_with_art_from_the_icon() {
        let root = scratch("nokey");
        let acc = root.join("userdata/123/config");
        std::fs::create_dir_all(&acc).unwrap();
        let f = sgdb::tests::Fake { answers: vec![], asked: Default::default() };
        let sc = sc("Game");
        let said = add_with(&sc, Some(&jpeg()), None, &f, "API", std::slice::from_ref(&acc)).unwrap();
        assert!(said.starts_with("Added \"Game\" to Steam."), "{said}");
        assert!(f.asked.borrow().is_empty());
        let id = app_id(&quote(&sc.exe.display().to_string()), "Game");
        for n in [format!("{id}p.png"), format!("{id}.png"), format!("{id}_hero.png"), format!("{id}_logo.png")] {
            assert!(acc.join("grid").join(&n).is_file(), "{n}");
        }
        assert_eq!(entry_of(&std::fs::read(acc.join("shortcuts.vdf")).unwrap(), "appid"), id.to_string());
        // Again: Homeport's own pictures are replaced, nothing "kept".
        let again = add_with(&sc, Some(&jpeg()), None, &f, "API", std::slice::from_ref(&acc)).unwrap();
        assert!(!again.contains("stayed"), "{again}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// With a key: SteamGridDB's pictures first, the icon's for the rest,
    /// the player's own left alone, and its icon set in the shortcut.
    #[test]
    fn adds_with_art_from_steamgriddb() {
        let root = scratch("key");
        let acc = root.join("userdata/123/config");
        let grid = acc.join("grid");
        std::fs::create_dir_all(&grid).unwrap();
        let mut sc = sc("Pokémon Shield");
        sc.exe = "/home/deck/homeport/swrc-gui".into();
        let id = app_id(&quote(&sc.exe.display().to_string()), &sc.name);
        // The player's own hero (a JPEG they put there).
        std::fs::write(grid.join(format!("{id}_hero.jpg")), b"mine").unwrap();
        let mut f = sgdb::tests::fake();
        f.answers.insert(0, ("API/icons/game/2".into(), Ok(br#"{"success":true,"data":[{"url":"https://cdn/icon.png"}]}"#.to_vec())));
        f.answers.push(("https://cdn/icon.png".into(), Ok(sgdb::tests::png(4, 4))));
        let said = add_with(&sc, Some(&jpeg()), Some("secret"), &f, "API", std::slice::from_ref(&acc)).unwrap();
        assert!(said.contains("from SteamGridDB (\"Pokemon Shield\")"), "{said}");
        assert!(said.contains("1 picture you set yourself stayed"), "{said}");
        assert!(!said.contains("secret"));
        assert_eq!(std::fs::read(grid.join(format!("{id}p.png"))).unwrap(), sgdb::tests::png(6, 9), "SteamGridDB's grid");
        assert!(grid.join(format!("{id}.png")).is_file(), "the wide one, made from the icon");
        assert_eq!(std::fs::read(grid.join(format!("{id}_hero.jpg"))).unwrap(), b"mine");
        assert!(!grid.join(format!("{id}_hero.png")).exists());
        assert!(grid.join(format!("{id}_logo.png")).is_file(), "made: SteamGridDB's wasn't a picture");
        let icon = grid.join(format!("{id}_icon.png"));
        assert!(icon.is_file());
        assert_eq!(entry_of(&std::fs::read(acc.join("shortcuts.vdf")).unwrap(), "icon"), icon.display().to_string());
        // A wrong key or no answer: the icon's pictures, and why.
        let down = sgdb::tests::Fake { answers: vec![], asked: Default::default() };
        let said = add_with(&sc, Some(&jpeg()), Some("k"), &down, "API", std::slice::from_ref(&acc)).unwrap();
        assert!(said.contains("No pictures from SteamGridDB"), "{said}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Another program's shortcut of the same name stays, and Homeport's own
    /// keeps what the player set on it.
    #[test]
    fn adding_again_keeps_what_is_the_players() {
        let gui = |to: &str| Shortcut { exe: r"C:\Homeport\swrc-gui.exe".into(), args: vec!["--launch".into(), to.into()], ..sc("Pokemon Shield") };
        let theirs = Shortcut { exe: r"C:\Emulation\ryujinx.exe".into(), ..sc("Pokemon Shield") };
        let one = with_shortcut(None, &theirs).unwrap();
        let two = with_shortcut(Some(&one), &gui("A")).unwrap();
        let maps = |vdf: &[u8]| -> Vec<Vec<(String, Value)>> {
            let root = parse_map(vdf, &mut 0).unwrap();
            let Value::Map(list) = &root[0].1 else { panic!() };
            list.iter().map(|(_, e)| if let Value::Map(m) = e { m.clone() } else { panic!() }).collect()
        };
        assert_eq!(maps(&two).len(), 2);
        assert_eq!(maps(&two)[0], theirs.entry());
        // Hidden, in a collection, played, with options before Homeport's.
        let mut root = parse_map(&two, &mut 0).unwrap();
        {
            let Value::Map(list) = &mut root[0].1 else { panic!() };
            let Value::Map(m) = &mut list[1].1 else { panic!() };
            for (k, v) in m.iter_mut() {
                match k.as_str() {
                    "IsHidden" => *v = Value::Int(1),
                    "LastPlayTime" => *v = Value::Int(77),
                    "tags" => *v = Value::Map(vec![("0".into(), Value::Str(b"Favourites".to_vec()))]),
                    "LaunchOptions" => *v = Value::Str(b"gamemoderun %command% \"--launch\" \"A\"".to_vec()),
                    _ => {}
                }
            }
        }
        let mut set = Vec::new();
        write_map(&root, &mut set);
        assert_eq!(with_shortcut(Some(&set), &gui("A")).unwrap(), set, "added again: as the player has it");
        // The game is elsewhere now: its options follow, the rest stays.
        let moved = maps(&with_shortcut(Some(&set), &gui("B")).unwrap());
        let get = |k: &str| moved[1].iter().find(|(n, _)| n == k).unwrap().1.clone();
        assert_eq!(get("LaunchOptions"), Value::Str(b"\"--launch\" \"B\"".to_vec()));
        assert_eq!((get("IsHidden"), get("LastPlayTime")), (Value::Int(1), Value::Int(77)));
        for (exe, ours) in [("\"/home/deck/homeport/swrc\"", true), (r"D:\x\Play.bat", true), ("/usr/bin/retroarch", false), ("", false), ("swrc-gui-other", false)] {
            assert_eq!(is_ours(exe), ours, "{exe}");
        }
    }

    /// Moving Bayonetta leaves Bayonetta 2's shortcut alone.
    #[test]
    fn a_moved_game_changes_only_its_own_shortcut() {
        let entry = |name: &str, folder: &str| {
            Shortcut {
                name: name.into(),
                exe: r"C:\Homeport\swrc-gui.exe".into(),
                start_dir: folder.into(),
                args: vec!["--launch".into(), folder.into()],
                icon: Some(format!(r"{folder}\control\icon.ico").into()),
            }
        };
        let (one, two) = (r"A:\Homeport Games\Bayonetta", r"A:\Homeport Games\Bayonetta 2");
        let first = with_shortcut(None, &entry("Bayonetta", one)).unwrap();
        let both = with_shortcut(Some(&first), &entry("Bayonetta 2", two)).unwrap();
        let (out, n) = retarget_vdf(&both, one, r"D:\Games\Bayonetta").unwrap();
        assert_eq!(n, 1);
        let want = with_shortcut(None, &entry("Bayonetta", r"D:\Games\Bayonetta")).unwrap();
        assert_eq!(out, with_shortcut(Some(&want), &entry("Bayonetta 2", two)).unwrap());
        // Moving Bayonetta 2 leaves Bayonetta's.
        assert_eq!(retarget_vdf(&both, two, r"D:\B2").unwrap().1, 1);
        let re = |t: &str, options| retarget_text(t, "/g/Foo", "/n/Foo", options);
        assert_eq!(re("/g/Foo", false).as_deref(), Some("/n/Foo"));
        assert_eq!(re("/g/Foo/control/x.png", false).as_deref(), Some("/n/Foo/control/x.png"));
        assert_eq!(re("--launch \"/g/Foo\" --log=\"/g/Foo/l\"", true).as_deref(), Some("--launch \"/n/Foo\" --log=\"/n/Foo/l\""));
        assert_eq!(re("--launch /g/Foo --x", true).as_deref(), Some("--launch /n/Foo --x"));
        for (t, options) in [("/g/Foo 2", false), ("/g/Foo 2/x", false), ("\"/g/Foo 2\"", true), ("/g/Food", true), ("/mnt/g/Foo", false)] {
            assert_eq!(re(t, options), None, "{t}");
        }
    }

    /// A shortcuts.vdf that is there but can't be read isn't replaced.
    #[test]
    fn shortcuts_that_cannot_be_read_stay() {
        let root = scratch("unread");
        let acc = root.join("userdata/123/config");
        std::fs::create_dir_all(&acc).unwrap();
        let path = acc.join("shortcuts.vdf");
        let f = sgdb::tests::Fake { answers: vec![], asked: Default::default() };
        let add = |name: &str| add_with(&sc(name), Some(&jpeg()), None, &f, "API", std::slice::from_ref(&acc));
        add("Theirs").unwrap();
        let before = std::fs::read(&path).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Held open by another program that lets nobody read it.
            let held = std::fs::OpenOptions::new().read(true).share_mode(4).open(&path).unwrap();
            let e = add("Mine").unwrap_err();
            assert!(e.contains("Nothing was changed"), "{e}");
            drop(held);
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        // Not a file at all: an error as well, on every system.
        std::fs::rename(&path, acc.join("kept")).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(add("Mine").unwrap_err().contains("Nothing was changed"));
        std::fs::remove_dir(&path).unwrap();
        std::fs::rename(acc.join("kept"), &path).unwrap();
        // The first file from before Homeport's changes stays beside it.
        add("Mine").unwrap();
        add("Another").unwrap();
        assert_eq!(std::fs::read(acc.join("shortcuts.vdf.before-homeport")).unwrap(), before);
        assert_ne!(std::fs::read(acc.join("shortcuts.vdf.bak")).unwrap(), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn names() {
        assert_eq!(name_from_file(Path::new("/g/Pokemon Shield [0100ABF008968000][v0].nsp")), "Pokemon Shield");
        assert_eq!(name_from_file(Path::new("Some_Game (USA).nsp")), "Some Game");
        assert_eq!(name_from_file(Path::new("[0100ABF008968000].nsp")), "Homeport game");
    }
}
