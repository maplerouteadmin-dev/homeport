//! "Add to Steam": the prepared game as a non-Steam game, so it shows in
//! the Steam library and, on a Steam Deck, in Game Mode.
//!
//! Steam keeps non-Steam games in `userdata/<account>/config/shortcuts.vdf`
//! (binary KeyValues). Steam reads it when it starts and writes it back when
//! shortcuts change, so a running Steam shows the new entry after a restart.
//! The file is backed up (`shortcuts.vdf.bak`) before every change, and an
//! entry with the same name is replaced instead of added twice.

use std::path::{Path, PathBuf};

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
            ("LaunchOptions".into(), s(&self.args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" "))),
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

/// `shortcuts.vdf` with `sc` added (or replacing the entry of that name).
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
    let same = |v: &Value| match v {
        Value::Map(m) => m
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("AppName") && *v == Value::Str(sc.name.as_bytes().to_vec())),
        _ => false,
    };
    match list.iter_mut().find(|(_, v)| same(v)) {
        Some((_, v)) => *v = Value::Map(sc.entry()),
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

/// Writes the capsule (600x900), wide capsule (920x430) and hero
/// (1920x620) for `app_id` into `grid`.
fn write_artwork(jpeg: &[u8], app_id: u32, grid: &Path) -> Result<(), String> {
    let icon = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg)
        .map_err(|e| format!("the game's icon: {e}"))?
        .to_rgb8();
    std::fs::create_dir_all(grid).map_err(|e| e.to_string())?;
    for (suffix, w, h, s) in [("p", 600, 900, 520), ("", 920, 430, 380), ("_hero", 1920, 620, 0)] {
        let path = grid.join(format!("{app_id}{suffix}.png"));
        artwork(&icon, w, h, s)
            .save(&path)
            .map_err(|e| format!("could not write {}: {e}", path.display()))?;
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
    let path = grid.join(format!("{app_id}_logo.png"));
    logo.save(&path).map_err(|e| format!("could not write {}: {e}", path.display()))?;
    Ok(())
}

/// Adds `sc` for every Steam account here (with library artwork made from
/// `icon`, the game's JPEG icon, when given); says what happened.
pub fn add(sc: &Shortcut, icon: Option<&[u8]>) -> Result<String, String> {
    let accounts = account_dirs();
    if accounts.is_empty() {
        return Err("Steam wasn't found (no userdata folder). Install Steam and sign in once, then try again.".into());
    }
    for dir in &accounts {
        let path = dir.join("shortcuts.vdf");
        let old = std::fs::read(&path).ok();
        let new = with_shortcut(old.as_deref(), sc)?;
        if let Some(old) = &old {
            std::fs::write(dir.join("shortcuts.vdf.bak"), old).map_err(|e| format!("could not back up {}: {e}", path.display()))?;
        }
        // Whole or not at all: it holds the player's other shortcuts too.
        swrc_profiles::write_atomic(&path, &new).map_err(|e| format!("could not write {}: {e}", path.display()))?;
        if let Some(jpeg) = icon {
            let exe = quote(&sc.exe.display().to_string());
            write_artwork(jpeg, app_id(&exe, &sc.name), &dir.join("grid"))?;
        }
    }
    let restart = if cfg!(windows) {
        "Restart Steam to see it in your library."
    } else {
        "Restart Steam to see it in your library (in Game Mode: Steam button > Power > Restart Steam). It's under Non-Steam."
    };
    Ok(format!("Added \"{}\" to Steam. {restart}", sc.name))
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
            std::fs::write(dir.join("shortcuts.vdf.bak"), &bytes).map_err(|e| format!("could not back up {}: {e}", path.display()))?;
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
                    if text.contains(old) {
                        *b = text.replace(old, new).into_bytes();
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

    #[test]
    fn names() {
        assert_eq!(name_from_file(Path::new("/g/Pokemon Shield [0100ABF008968000][v0].nsp")), "Pokemon Shield");
        assert_eq!(name_from_file(Path::new("Some_Game (USA).nsp")), "Some Game");
        assert_eq!(name_from_file(Path::new("[0100ABF008968000].nsp")), "Homeport game");
    }
}
