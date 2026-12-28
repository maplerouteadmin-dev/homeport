//! amiibo: the player's own amiibo dumps, in the `amiibo` folder beside
//! Homeport (made on the first play). The game is told where it is, where
//! the player's key_retail.bin is (beside their prod.keys) and where this
//! game keeps what it writes to a figure (its folder's `amiibo_data`); the
//! game's in-game menu (F1 > Game > amiibo) taps one. Passed as environment
//! variables, which a game kept on an older Homeport ignores.
//!
//! Homeport's amiibo page (home screen and full screen alike) lists the
//! folder's figures by name, adds dumps and the key file to it, and takes
//! them out (to the Recycle Bin). Reading a dump is swrc_formats::amiibo's,
//! the same code the game uses. The key file is only checked, never shown.

#[allow(unused_imports)]
use crate::i18n::{t, tr};
use eframe::egui;
use std::path::{Path, PathBuf};
use swrc_formats::amiibo as fmt;

use crate::{SwrcApp, brand, look, pick};

/// The amiibo folder beside Homeport (next to the "games" folder).
pub fn folder() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("amiibo")
}

const README: &str = "Put your own amiibo dumps here (.bin files, or Flipper Zero .nfc files, of amiibo you own),\n\
or add them with the amiibo page in Homeport (under Profiles, or in the full-screen menu).\n\
In a game that uses amiibo, open Homeport's menu (F1, or - and + together on a controller),\n\
choose Game > amiibo, and pick one: it is tapped on the reader.\n\n\
Encrypted dumps also need your own key_retail.bin (dumped from your console), next to your\n\
prod.keys or in this folder. Without it a game can see which amiibo it is, but not read or\n\
save its data on the figure. Homeport never includes or downloads keys or amiibo.\n\n\
What a game saves to an amiibo is kept in that game's folder (amiibo_data), never in your file.\n";

/// The player's key_retail.bin: beside the prod.keys chosen in Homeport.
fn keys_beside(prod_keys: &str) -> Option<PathBuf> {
    if prod_keys.trim().is_empty() {
        return None;
    }
    let k = Path::new(prod_keys.trim()).parent()?.join(fmt::KEYS_FILE);
    k.is_file().then_some(k)
}

fn chosen_prod_keys() -> Option<String> {
    let text = std::fs::read_to_string(crate::settings_path()?).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v.get("keys")?.as_str().map(str::to_owned)
}

/// The environment the game in `folder` starts with.
pub fn game_env(game: &Path) -> Vec<(String, String)> {
    env_for(&folder(), chosen_prod_keys().as_deref(), game)
}

fn env_for(dir: &Path, prod_keys: Option<&str>, game: &Path) -> Vec<(String, String)> {
    if !dir.is_dir() && std::fs::create_dir_all(dir).is_ok() {
        let _ = std::fs::write(dir.join("README.txt"), README);
    }
    let mut env = vec![
        ("SWRC_AMIIBO_DIR".to_owned(), dir.display().to_string()),
        ("SWRC_AMIIBO_SAVES".to_owned(), game.join("amiibo_data").display().to_string()),
    ];
    if let Some(k) = prod_keys.and_then(keys_beside) {
        env.push(("SWRC_AMIIBO_KEYS".to_owned(), k.display().to_string()));
    }
    env
}

// ------------------------------------------------------------ the page

/// One file of the folder as the page lists it.
#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    /// The figure's name (the file's when the list doesn't know it).
    pub name: String,
    /// "Animal Crossing card", or why the file isn't a dump.
    pub about: String,
    pub ok: bool,
    /// The amiibo id (from the dump).
    pub id: Option<u64>,
    /// How our own figure looks (when there's no picture).
    pub look: crate::figure::Look,
    /// The player's own picture beside the dump.
    pub own_picture: Option<PathBuf>,
    /// What AmiiboAPI said (cached), when the player allows it.
    pub known: Option<crate::amiibopics::Known>,
}

pub fn entries(dir: &Path) -> Vec<Entry> {
    fmt::dump_files(dir)
        .into_iter()
        .map(|path| {
            let own_picture = crate::figure::own_picture(&path);
            match fmt::identify(&path) {
                Ok(i) => {
                    let name = i.shown_name(&path);
                    let look = crate::figure::Look { series: i.series, kind: i.kind, initials: crate::figure::initials(&name) };
                    Entry { name, about: i.about(), ok: true, id: Some(i.id()), look, own_picture, known: None, path }
                }
                Err(e) => {
                    let look = crate::figure::Look { series: 0xFE, kind: 0, initials: "?".into() };
                    Entry { name: file_name(&path), about: e, ok: false, id: None, look, own_picture, known: None, path }
                }
            }
        })
        .collect()
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Where the key file is, as the game looks for it: beside prod.keys
/// first, then in the amiibo folder.
#[derive(Clone, Debug, PartialEq)]
pub enum Keys {
    Found(PathBuf),
    /// There is one, but it isn't the amiibo key file.
    NotKeys(PathBuf),
    Missing,
}

pub fn key_status(dir: &Path, prod_keys: Option<&str>) -> Keys {
    let mut bad = None;
    let tried = prod_keys.and_then(keys_beside).into_iter().chain(Some(dir.join(fmt::KEYS_FILE)));
    for p in tried {
        // Read only to check it; its bytes go nowhere.
        if let Ok(b) = std::fs::read(&p) {
            if fmt::RetailKeys::parse(&b).is_ok() {
                return Keys::Found(p);
            }
            bad = bad.or(Some(p));
        }
    }
    bad.map_or(Keys::Missing, Keys::NotKeys)
}

pub const NO_KEYS: &str = "Without your key_retail.bin, games can see which amiibo it is, but can't read or save its data on the figure.";

/// Copies the chosen dumps into the folder (each checked first): what
/// happened, a line each.
pub fn add_files(dir: &Path, chosen: &[PathBuf]) -> Vec<String> {
    let _ = std::fs::create_dir_all(dir);
    chosen.iter().map(|src| add_one(dir, src)).collect()
}

fn add_one(dir: &Path, src: &Path) -> String {
    let shown = file_name(src);
    if fmt::is_key_file(src) {
        return format!("{shown} is a key file, not an amiibo: use Choose key file… for it.");
    }
    let info = match fmt::identify(src) {
        Ok(i) => i,
        Err(e) => return format!("{shown} wasn't added: {e}."),
    };
    let name = info.shown_name(src);
    let Ok(bytes) = std::fs::read(src) else { return format!("{shown} couldn't be read.") };
    // Already there (the same file, under any name)?
    if fmt::dump_files(dir).iter().any(|f| std::fs::read(f).is_ok_and(|b| b == bytes)) {
        return format!("{name} is in the amiibo folder already.");
    }
    let dest = free_name(dir, src);
    match std::fs::write(&dest, &bytes) {
        Ok(()) => format!("Added {name} ({}).", info.about()),
        Err(e) => format!("{name} couldn't be copied into the amiibo folder ({e})."),
    }
}

/// The file's name in the folder, or "name (2).bin" when that is taken.
fn free_name(dir: &Path, src: &Path) -> PathBuf {
    let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "amiibo".into());
    let ext = src.extension().map(|s| s.to_string_lossy().to_lowercase()).filter(|e| e == "nfc").unwrap_or_else(|| "bin".into());
    let mut dest = dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while dest.exists() {
        dest = dir.join(format!("{stem} ({n}).{ext}"));
        n += 1;
    }
    dest
}

/// Copies the chosen key file into the folder as key_retail.bin, when it
/// is one.
pub fn add_key(dir: &Path, src: &Path) -> Result<String, String> {
    let small = std::fs::metadata(src).is_ok_and(|m| m.len() <= 4096);
    let b = if small { std::fs::read(src).map_err(|e| e.to_string())? } else { Vec::new() };
    fmt::RetailKeys::parse(&b).map_err(|e| e.to_string())?;
    let _ = std::fs::create_dir_all(dir);
    let dest = dir.join(fmt::KEYS_FILE);
    std::fs::write(&dest, &b).map_err(|e| format!("couldn't copy it into the amiibo folder ({e})"))?;
    Ok("The key file is in the amiibo folder now: games can read and save your amiibo's data.".into())
}

/// Moves a file to the Recycle Bin (the trash on Linux).
pub fn to_trash(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW, SHFileOperationW};
        let full = std::path::absolute(path).map_err(|e| e.to_string())?;
        // Two NULs end the list.
        let mut from: Vec<u16> = full.as_os_str().encode_wide().collect();
        from.extend([0, 0]);
        let mut op = SHFILEOPSTRUCTW {
            hwnd: std::ptr::null_mut(),
            wFunc: FO_DELETE,
            pFrom: from.as_ptr(),
            pTo: std::ptr::null(),
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16,
            fAnyOperationsAborted: 0,
            hNameMappings: std::ptr::null_mut(),
            lpszProgressTitle: std::ptr::null(),
        };
        let r = unsafe { SHFileOperationW(&mut op) };
        if r != 0 || op.fAnyOperationsAborted != 0 || path.exists() {
            return Err(format!("the Recycle Bin didn't take it (error {r})"));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        // The freedesktop trash: the file in Trash/files, a note of where
        // it was in Trash/info.
        let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
        let trash = data.ok_or("no home folder")?.join("Trash");
        let (files, info) = (trash.join("files"), trash.join("info"));
        std::fs::create_dir_all(&files).and_then(|_| std::fs::create_dir_all(&info)).map_err(|e| e.to_string())?;
        let full = std::path::absolute(path).map_err(|e| e.to_string())?;
        let name = file_name(path);
        let mut dest = name.clone();
        let mut n = 2;
        while files.join(&dest).exists() || info.join(format!("{dest}.trashinfo")).exists() {
            dest = format!("{n}.{name}");
            n += 1;
        }
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let (y, mo, d) = civil(secs / 86400);
        let t = secs % 86400;
        let note = format!("[Trash Info]\nPath={}\nDeletionDate={y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}\n", full.display(), t / 3600, t / 60 % 60, t % 60);
        std::fs::write(info.join(format!("{dest}.trashinfo")), note).map_err(|e| e.to_string())?;
        std::fs::rename(path, files.join(&dest)).map_err(|e| {
            let _ = std::fs::remove_file(info.join(format!("{dest}.trashinfo")));
            format!("the trash didn't take it ({e})")
        })
    }
}

/// Days since 1970 to (year, month, day).
#[cfg(not(windows))]
fn civil(days: u64) -> (i64, u32, u32) {
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// The page's state.
#[derive(Default)]
pub struct Page {
    pub open: bool,
    pub dir: Option<PathBuf>,
    pub list: Vec<Entry>,
    pub keys: Option<Keys>,
    /// What the last add or remove did.
    pub note: Vec<String>,
    /// Remove asked for: the file, and whether the Recycle Bin refused it
    /// (then it asks before deleting it for good).
    pub removing: Option<(Entry, bool)>,
    read_at: Option<std::time::Instant>,
    /// "Show amiibo pictures" switched off (on by default): no network.
    pub pictures_off: bool,
    /// Where AmiiboAPI's answers are kept (tests: their own folder).
    pub cache: Option<PathBuf>,
    /// Figures asked about this session (each once).
    asked: std::collections::HashSet<u64>,
    /// Set by the fetching thread when it has something new.
    fetched: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Pictures as textures, by file and its time.
    textures: std::collections::HashMap<(PathBuf, Option<std::time::SystemTime>), Option<egui::TextureHandle>>,
}

impl Page {
    pub fn dir(&self) -> PathBuf {
        self.dir.clone().unwrap_or_else(folder)
    }

    /// Reads the folder again.
    pub fn refresh(&mut self, prod_keys: &str) {
        let dir = self.dir();
        self.list = entries(&dir);
        self.keys = Some(key_status(&dir, Some(prod_keys)));
        self.read_at = Some(std::time::Instant::now());
        if !self.pictures_off
            && let Some(cache) = self.cache_dir()
        {
            for e in &mut self.list {
                e.known = e.id.and_then(|id| crate::amiibopics::cached(&cache, id));
                if let Some(n) = e.known.as_ref().and_then(|k| k.name.clone()) {
                    e.name = n;
                }
            }
        }
    }

    fn cache_dir(&self) -> Option<PathBuf> {
        self.cache.clone().or_else(crate::amiibopics::cache_dir)
    }

    /// Fetches AmiiboAPI's pictures, in the background, of the figures in
    /// the folder it hasn't asked about (not those with the player's own
    /// picture). Only with pictures on.
    pub fn fetch_missing(&mut self, ctx: &egui::Context, fetcher: impl crate::sgdb::Fetch + Send + 'static) {
        let Some(cache) = self.cache_dir().filter(|_| !self.pictures_off) else { return };
        let ids: Vec<u64> = self.list.iter().filter(|e| e.ok && e.own_picture.is_none() && e.known.is_none()).filter_map(|e| e.id).filter(|id| self.asked.insert(*id)).collect();
        if ids.is_empty() {
            return;
        }
        let (done, ctx) = (self.fetched.clone(), ctx.clone());
        std::thread::spawn(move || {
            for id in ids {
                if let Err(e) = crate::amiibopics::fetch(&fetcher, &cache, id) {
                    eprintln!("[amiibo] no picture for {id:016x}: {e}");
                }
                done.store(true, std::sync::atomic::Ordering::SeqCst);
                ctx.request_repaint();
            }
        });
    }

    /// The texture of a picture file (read once, again when it changes).
    fn texture(&mut self, ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
        let key = (path.to_path_buf(), std::fs::metadata(path).and_then(|m| m.modified()).ok());
        self.textures
            .entry(key)
            .or_insert_with(|| crate::figure::load_picture(path).map(|img| ctx.load_texture(format!("amiibo {}", path.display()), img, egui::TextureOptions::LINEAR)))
            .clone()
    }
}

impl SwrcApp {
    pub fn open_amiibo(&mut self) {
        let dir = self.amiibo.dir();
        if !dir.is_dir() && std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(dir.join("README.txt"), README);
        }
        self.amiibo.open = true;
        self.amiibo.note.clear();
        self.amiibo.removing = None;
        self.amiibo.refresh(&self.keys);
        self.amiibo.asked.clear();
    }

    /// Homeport's own picker with a controller (it can't use the system's).
    fn amiibo_own_picker(&self) -> bool {
        pick::controller_only() || self.couch.on
    }

    fn amiibo_add_dumps(&mut self) {
        if self.amiibo_own_picker() {
            return pick::ask(pick::Target::Amiibo);
        }
        if let Some(files) = rfd::FileDialog::new().set_title("Add amiibo").add_filter("amiibo dumps (.bin, .nfc)", &fmt::DUMP_EXTENSIONS).pick_files() {
            self.amiibo_picked(pick::Target::Amiibo, files);
        }
    }

    fn amiibo_choose_key(&mut self) {
        if self.amiibo_own_picker() {
            return pick::ask(pick::Target::AmiiboKeys);
        }
        if let Some(f) = rfd::FileDialog::new().set_title("Choose key_retail.bin").add_filter("key_retail.bin", &["bin"]).pick_file() {
            self.amiibo_picked(pick::Target::AmiiboKeys, vec![f]);
        }
    }

    /// Files chosen in either picker.
    pub fn amiibo_picked(&mut self, t: pick::Target, files: Vec<PathBuf>) {
        let dir = self.amiibo.dir();
        self.amiibo.note = match t {
            pick::Target::AmiiboKeys => match files.first().map(|f| add_key(&dir, f)) {
                Some(Ok(words)) => vec![words],
                Some(Err(e)) => vec![format!("That file wasn't used: {e}.")],
                None => Vec::new(),
            },
            _ => add_files(&dir, &files),
        };
        self.amiibo.refresh(&self.keys);
    }

    fn amiibo_remove(&mut self, e: Entry, for_good: bool) {
        let result = if for_good { std::fs::remove_file(&e.path).map_err(|e| e.to_string()) } else { to_trash(&e.path) };
        match result {
            Ok(()) => {
                let whence = if for_good { "deleted" } else if cfg!(windows) { "moved to the Recycle Bin" } else { "moved to the trash" };
                self.amiibo.note = vec![format!("{} ({}) {whence}.", e.name, file_name(&e.path))];
                self.amiibo.removing = None;
            }
            Err(why) if !for_good => {
                self.amiibo.note = vec![format!("{} couldn't be moved to the Recycle Bin: {why}.", file_name(&e.path))];
                self.amiibo.removing = Some((e, true));
            }
            Err(why) => {
                self.amiibo.note = vec![format!("{} couldn't be deleted: {why}.", file_name(&e.path))];
                self.amiibo.removing = None;
            }
        }
        self.amiibo.refresh(&self.keys);
    }

    /// The amiibo page.
    pub fn amiibo_window(&mut self, ctx: &egui::Context) {
        if !self.amiibo.open {
            return;
        }
        // Files put in by hand show up while it is open, and pictures as
        // they arrive.
        let arrived = self.amiibo.fetched.swap(false, std::sync::atomic::Ordering::SeqCst);
        if arrived || self.amiibo.read_at.is_none_or(|t| t.elapsed().as_secs() >= 3) {
            self.amiibo.refresh(&self.keys);
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(3));
        if !cfg!(test) {
            self.amiibo.fetch_missing(ctx, crate::sgdb::Curl);
        }
        // Each one's picture: the player's own, AmiiboAPI's, or none (our
        // own figure is drawn).
        let pictures: Vec<Option<(egui::TextureHandle, bool)>> = (0..self.amiibo.list.len())
            .map(|i| {
                let e = &self.amiibo.list[i];
                let (own, api) = (e.own_picture.clone(), e.known.as_ref().and_then(|k| k.picture.clone()));
                own.and_then(|p| self.amiibo.texture(ctx, &p).map(|t| (t, true))).or_else(|| api.and_then(|p| self.amiibo.texture(ctx, &p).map(|t| (t, false))))
            })
            .collect();
        let time = ctx.input(|i| i.time) as f32;
        enum Op {
            Pictures(bool),
            Add,
            Key,
            Folder,
            AskRemove(Entry),
            Remove(Entry, bool),
            Keep,
            Close,
        }
        let mut op = None;
        let mut open = true;
        let page = &self.amiibo;
        let covered = self.file_pick.is_some();
        egui::Window::new(look::strong("amiibo", 19.0))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .enabled(!covered)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(16)))
            .show(ctx, |ui| {
                ui.set_width(520.0_f32.min(ctx.content_rect().width() - 80.0));
                ui.label(
                    egui::RichText::new(
                        t("Your own amiibo, for games that use them. While playing, open Homeport's menu (F1, or − and + together on a controller), \
                         choose Game > amiibo and pick one: it is tapped on the reader."),
                    )
                    .size(12.0)
                    .color(brand::MUTED),
                );
                ui.add_space(8.0);
                if let Some((e, refused)) = &page.removing {
                    egui::Frame::new().fill(brand::CARD).corner_radius(egui::CornerRadius::same(8)).inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let q = if *refused {
                            format!("Delete {} ({}) for good? It can't be brought back.", e.name, file_name(&e.path))
                        } else {
                            let bin = if cfg!(windows) { "the Recycle Bin" } else { "the trash" };
                            format!("Remove {} ({}) from the amiibo folder? It goes to {bin}.", e.name, file_name(&e.path))
                        };
                        ui.label(egui::RichText::new(tr(q)).color(brand::TEXT));
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            let yes = if *refused { "Delete it" } else { "Remove it" };
                            if ui.add(SwrcApp::big(yes, brand::WARN)).clicked() {
                                op = Some(Op::Remove(e.clone(), *refused));
                            }
                            let keep = ui.button(t("Keep it"));
                            if keep.clicked() {
                                op = Some(Op::Keep);
                            }
                        });
                    });
                } else {
                    let height = (ctx.content_rect().height() - 420.0).clamp(120.0, 320.0);
                    egui::ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                        if page.list.is_empty() {
                            ui.label(egui::RichText::new(t("No amiibo yet. Add dumps of your own amiibo (.bin, or Flipper Zero .nfc).")).color(brand::MUTED));
                        }
                        for (e, picture) in page.list.iter().zip(&pictures) {
                            egui::Frame::new().fill(brand::CARD).corner_radius(egui::CornerRadius::same(8)).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    // Its picture; the one pointed at or chosen rocks gently.
                                    let (card, _) = ui.allocate_exact_size(egui::vec2(62.0, 78.0), egui::Sense::hover());
                                    let row = card.expand2(egui::vec2(ui.available_width(), 6.0));
                                    let lively = ui.rect_contains_pointer(row) || ui.ctx().memory(|m| m.focused()).is_some_and(|f| ui.ctx().read_response(f).is_some_and(|r| row.intersects(r.rect)));
                                    let sway = if lively { (time * 1.7).sin() * 0.9 } else { 0.0 };
                                    if lively {
                                        ui.ctx().request_repaint();
                                    }
                                    match picture {
                                        Some((tex, fill)) => crate::figure::draw_picture(ui, card, tex, e.look.series, *fill),
                                        None => crate::figure::draw(ui.painter(), card, &e.look, sway),
                                    }
                                    ui.add_space(4.0);
                                    ui.vertical(|ui| {
                                        ui.set_width(ui.available_width() - 90.0);
                                        ui.add_space(16.0);
                                        ui.label(look::strong(&e.name, 15.0).color(brand::TEXT));
                                        let about = if e.ok { format!("{}   ·   {}", e.about, file_name(&e.path)) } else { format!("{}: {}", file_name(&e.path), e.about) };
                                        ui.label(egui::RichText::new(tr(about)).size(12.0).color(if e.ok { brand::MUTED } else { brand::WARN }));
                                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        let r = ui.button(t("Remove")).on_hover_text(t("Takes it out of the amiibo folder (to the Recycle Bin)"));
                                        if r.clicked() {
                                            op = Some(Op::AskRemove(e.clone()));
                                        }
                                    });
                                });
                            });
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add(SwrcApp::big("Add amiibo…", brand::TEAL)).on_hover_text(t("Copies your .bin or .nfc dumps into the amiibo folder")).clicked() {
                            op = Some(Op::Add);
                        }
                        if !pick::controller_only() && ui.button(t("Open amiibo folder")).clicked() {
                            op = Some(Op::Folder);
                        }
                    });
                }
                for n in &page.note {
                    ui.label(egui::RichText::new(tr(n)).color(brand::SAND));
                }
                ui.add_space(10.0);
                ui.separator();
                let (status, colour) = match &page.keys {
                    Some(Keys::Found(p)) if p.parent() == Some(page.dir().as_path()) => ("Key file: key_retail.bin found in the amiibo folder.".to_owned(), brand::TEAL),
                    Some(Keys::Found(_)) => ("Key file: key_retail.bin found beside your prod.keys.".to_owned(), brand::TEAL),
                    Some(Keys::NotKeys(p)) => (format!("Key file: {} isn't the amiibo key file (it should be 160 bytes).", p.display()), brand::WARN),
                    _ => ("Key file: key_retail.bin not found.".to_owned(), brand::SAND),
                };
                ui.label(egui::RichText::new(tr(status)).color(colour));
                if !matches!(page.keys, Some(Keys::Found(_))) {
                    ui.label(egui::RichText::new(tr(format!("{NO_KEYS} Dump it from your own console; Homeport never includes or downloads it."))).size(12.0).color(brand::MUTED));
                }
                ui.add_space(4.0);
                ui.add_space(6.0);
                let mut on = !page.pictures_off;
                if ui.checkbox(&mut on, t("Show amiibo pictures (downloads them from AmiiboAPI)")).on_hover_text(t("Gets from AmiiboAPI's picture collection on GitHub the pictures of the amiibo in your folder (only which figure it is is sent) and keeps them for next time. Off: nothing is downloaded, and Homeport draws its own figures.")).changed() {
                    op = Some(Op::Pictures(on));
                }
                if on {
                    ui.label(egui::RichText::new(t("Toy pictures from AmiiboAPI, a community amiibo database (github.com/N3evin/AmiiboAPI).")).size(11.0).color(brand::MUTED));
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button(t("Choose key file…")).on_hover_text(t("Copies your key_retail.bin into the amiibo folder")).clicked() {
                        op = Some(Op::Key);
                    }
                    if ui.button(t("Close")).clicked() {
                        op = Some(Op::Close);
                    }
                });
            });
        if !open {
            op = Some(Op::Close);
        }
        match op {
            Some(Op::Pictures(on)) => {
                self.amiibo.pictures_off = !on;
                self.amiibo.asked.clear();
                self.amiibo.refresh(&self.keys);
            }
            Some(Op::Add) => self.amiibo_add_dumps(),
            Some(Op::Key) => self.amiibo_choose_key(),
            Some(Op::Folder) => {
                let _ = std::process::Command::new(if cfg!(windows) { "explorer" } else { "xdg-open" }).arg(self.amiibo.dir()).spawn();
            }
            Some(Op::AskRemove(e)) => self.amiibo.removing = Some((e, false)),
            Some(Op::Remove(e, for_good)) => self.amiibo_remove(e, for_good),
            Some(Op::Keep) => self.amiibo.removing = None,
            Some(Op::Close) => {
                self.amiibo.open = false;
                self.amiibo.removing = None;
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("homeport-amiibo-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn adds_checked_dumps_and_lists_them_by_name() {
        let root = scratch("add");
        let (src, dir) = (root.join("picked"), root.join("amiibo"));
        std::fs::create_dir_all(&src).unwrap();
        let villager = fmt::synth::plain([0x04, 0x01, 0x02], [0x01, 0x80]);
        let blathers = fmt::synth::plain([0x04, 0x03, 0x04], [0x01, 0x92]);
        std::fs::write(src.join("v.bin"), villager).unwrap();
        // 572 bytes (a signature after the tag) and padded to 1 KB are fine.
        let mut signed = blathers.to_vec();
        signed.extend([0x11; 32]);
        std::fs::write(src.join("owl.BIN"), &signed).unwrap();
        std::fs::write(src.join("photo.bin"), [7u8; 999]).unwrap();
        std::fs::write(src.join("huge.bin"), vec![0u8; 100_000]).unwrap();
        std::fs::write(src.join("key_retail.bin"), fmt::synth::keys()).unwrap();
        let picked: Vec<PathBuf> = ["v.bin", "owl.BIN", "photo.bin", "huge.bin", "key_retail.bin", "v.bin"].iter().map(|n| src.join(n)).collect();
        let said = add_files(&dir, &picked);
        assert_eq!(said[0], "Added Villager (Animal Crossing).");
        assert_eq!(said[1], "Added Blathers (Animal Crossing).");
        assert!(said[2].starts_with("photo.bin wasn't added: this file isn't an amiibo dump Homeport knows (999 bytes"), "{}", said[2]);
        assert!(said[3].contains("100000 bytes"), "{}", said[3]);
        assert!(said[4].contains("key file"), "{}", said[4]);
        assert_eq!(said[5], "Villager is in the amiibo folder already.");
        // Another dump with a name in use: a name of its own.
        let other = fmt::synth::plain([0x04, 0x05, 0x06], [0x01, 0x80]);
        std::fs::write(src.join("v2.bin"), other).unwrap();
        std::fs::copy(src.join("v2.bin"), root.join("v.bin")).unwrap();
        add_files(&dir, &[root.join("v.bin")]);
        let list = entries(&dir);
        let files: Vec<String> = list.iter().map(|e| file_name(&e.path)).collect();
        assert_eq!(files, ["owl.bin", "v (2).bin", "v.bin"]);
        assert!(list.iter().all(|e| e.ok));
        assert_eq!(list[0].name, "Blathers");
        // Something wrong put in by hand: listed by its file name, with why.
        std::fs::write(dir.join("broken.bin"), [1u8; 540]).unwrap();
        let bad = entries(&dir).into_iter().find(|e| !e.ok).unwrap();
        assert_eq!((bad.name.as_str(), bad.about.contains("isn't an amiibo dump")), ("broken.bin", true));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn key_file_is_checked_found_and_copied() {
        let root = scratch("keys");
        let (keys, dir) = (root.join("keys"), root.join("amiibo"));
        std::fs::create_dir_all(&keys).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let prod = keys.join("prod.keys").display().to_string();
        assert_eq!(key_status(&dir, Some(&prod)), Keys::Missing);
        assert_eq!(key_status(&dir, Some("")), Keys::Missing);
        // Not a key file: refused, nothing copied.
        std::fs::write(root.join("wrong.bin"), [0u8; 160]).unwrap();
        assert!(add_key(&dir, &root.join("wrong.bin")).is_err());
        assert!(!dir.join(fmt::KEYS_FILE).exists());
        std::fs::write(root.join("mine.bin"), fmt::synth::keys()).unwrap();
        assert!(add_key(&dir, &root.join("mine.bin")).is_ok());
        assert_eq!(std::fs::read(dir.join(fmt::KEYS_FILE)).unwrap(), fmt::synth::keys());
        assert_eq!(key_status(&dir, Some(&prod)), Keys::Found(dir.join(fmt::KEYS_FILE)));
        // One beside prod.keys comes first, as in the game; a wrong one
        // there doesn't hide the good one in the folder.
        std::fs::write(keys.join(fmt::KEYS_FILE), [0u8; 10]).unwrap();
        assert_eq!(key_status(&dir, Some(&prod)), Keys::Found(dir.join(fmt::KEYS_FILE)));
        std::fs::write(keys.join(fmt::KEYS_FILE), fmt::synth::keys()).unwrap();
        assert_eq!(key_status(&dir, Some(&prod)), Keys::Found(keys.join(fmt::KEYS_FILE)));
        std::fs::remove_file(dir.join(fmt::KEYS_FILE)).unwrap();
        std::fs::write(keys.join(fmt::KEYS_FILE), [0u8; 10]).unwrap();
        assert_eq!(key_status(&dir, Some(&prod)), Keys::NotKeys(keys.join(fmt::KEYS_FILE)));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Puts a made-up file in the Recycle Bin (by hand only: it stays there).
    #[test]
    #[ignore]
    fn removes_to_the_recycle_bin() {
        let root = scratch("trash");
        let f = root.join("homeport-amiibo-trash-test.bin");
        std::fs::write(&f, fmt::synth::plain([0x04, 0x01, 0x02], [0x01, 0x80])).unwrap();
        to_trash(&f).unwrap();
        assert!(!f.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn makes_the_folder_and_finds_keys_beside_prod_keys() {
        let root = std::env::temp_dir().join(format!("homeport-amiibo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let keys = root.join("keys");
        std::fs::create_dir_all(&keys).unwrap();
        let prod = keys.join("prod.keys").display().to_string();
        let dir = root.join("amiibo");
        let env = env_for(&dir, Some(&prod), &root.join("Game"));
        assert!(dir.join("README.txt").is_file());
        assert!(env.iter().any(|(k, v)| k == "SWRC_AMIIBO_SAVES" && v.ends_with("amiibo_data")));
        assert!(!env.iter().any(|(k, _)| k == "SWRC_AMIIBO_KEYS"));
        std::fs::write(keys.join("key_retail.bin"), [0u8; 160]).unwrap();
        let env = env_for(&dir, Some(&prod), &root.join("Game"));
        assert!(env.iter().any(|(k, v)| k == "SWRC_AMIIBO_KEYS" && v.ends_with("key_retail.bin")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
