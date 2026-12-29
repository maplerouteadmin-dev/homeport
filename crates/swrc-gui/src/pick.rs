//! Choosing a file or folder inside Homeport, with a controller: in Steam's
//! Game Mode the system's file picker opens as another program that the
//! controller can't use (and may not even show). Elsewhere the system
//! picker is kept.

#[allow(unused_imports)]
use crate::i18n::{t, tr};
use eframe::egui;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use crate::{brand, look};

/// What the chosen file or folder is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Keys,
    TitleKeys,
    Game,
    /// Updates and DLC: several files at once.
    Extras,
    Save,
    Fonts,
    Firmware,
    /// A prepared game's folder, or a folder of them.
    Prepared,
    /// A folder for the games library.
    Library,
    /// A folder the computers share (save sync).
    SyncFolder,
    /// A mod's folder (Advanced > Mods).
    ModFolder,
    /// Where a portable copy of a game goes (Properties).
    Portable,
    /// amiibo dumps to add (several at once).
    Amiibo,
    /// The amiibo key file, key_retail.bin.
    AmiiboKeys,
}

impl Target {
    pub fn title(self) -> &'static str {
        match self {
            Target::Keys => "Choose prod.keys",
            Target::TitleKeys => "Choose title.keys",
            Target::Game => "Choose the game (.nsp or .xci)",
            Target::Extras => "Choose updates and DLC (.nsp)",
            Target::Save => "Choose the save folder",
            Target::Fonts => "Choose the console fonts folder",
            Target::Firmware => "Choose the console firmware folder",
            Target::Prepared => "Choose a prepared game's folder, or a folder of games",
            Target::Library => "Choose a folder for your games",
            Target::SyncFolder => "Choose a folder your computers share",
            Target::ModFolder => "Choose a mod's folder (with a romfs folder or code patches in it)",
            Target::Portable => "Choose where the portable copy goes",
            Target::Amiibo => "Choose amiibo dumps to add (.bin or .nfc)",
            Target::AmiiboKeys => "Choose your key_retail.bin",
        }
    }

    /// The files that can be chosen; none: a folder is chosen.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Target::Keys | Target::TitleKeys => &["keys"],
            Target::Game => &["nsp", "xci"],
            Target::Extras => &["nsp"],
            Target::Amiibo => &["bin", "nfc"],
            Target::AmiiboKeys => &["bin"],
            // A save: its folder, or a .zip of it.
            Target::Save => &["zip"],
            _ => &[],
        }
    }

    /// A folder can be chosen (a save: a folder or a .zip).
    pub fn folder(self) -> bool {
        self.extensions().is_empty() || self == Target::Save
    }

    /// Several files are ticked, then added together.
    pub fn several(self) -> bool {
        matches!(self, Target::Extras | Target::Amiibo)
    }
}

thread_local! {
    static ASKED: RefCell<Option<Target>> = const { RefCell::new(None) };
    static FORCE: Cell<bool> = const { Cell::new(false) };
}

/// Whether only a controller can be counted on (Steam's Game Mode): files
/// are chosen in Homeport, and nothing opens other programs.
pub fn controller_only() -> bool {
    crate::game_mode() || FORCE.with(Cell::get)
}

/// Tests: as in Game Mode (on this thread).
#[cfg(test)]
pub fn force(on: bool) {
    FORCE.with(|f| f.set(on));
}

/// Asks for Homeport's own picker (from a Browse button); the window opens
/// it on its next frame.
pub fn ask(target: Target) {
    ASKED.with(|a| *a.borrow_mut() = Some(target));
}

pub fn asked() -> Option<Target> {
    ASKED.with(|a| a.borrow_mut().take())
}

/// Guide words for a controller: nothing is clicked there.
pub fn words(s: &str) -> String {
    if !controller_only() {
        return s.to_owned();
    }
    s.replace("Scroll down and click", "Go down to").replace("click", "select").replace("Click", "Select")
}

pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub folder: bool,
}

pub struct Picker {
    pub target: Target,
    /// The folder shown; None: the places to start from.
    pub dir: Option<PathBuf>,
    pub entries: Vec<Entry>,
    /// Ticked files (Updates and DLC).
    pub chosen: Vec<PathBuf>,
    pub note: String,
    seen: Option<egui::Id>,
    /// The controller goes to the first row on the next frame (a folder
    /// just opened).
    focus_first: bool,
    /// The Browse… button that opened it, to go back to.
    pub came_from: Option<egui::Id>,
}

pub enum Outcome {
    Open,
    Done(Vec<PathBuf>),
    Cancel,
}

/// Where to start: drives, home, Downloads, and SD cards and USB drives on
/// Linux.
fn places() -> Vec<Entry> {
    let mut v: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from) {
        for p in [home.join("Downloads"), home.join("Desktop"), home.join("Documents"), home.clone()] {
            if p.is_dir() {
                v.push(p);
            }
        }
    }
    if cfg!(unix) {
        // SD cards and USB drives (a Steam Deck mounts them under /run/media).
        for base in ["/run/media", "/media", "/mnt"] {
            for e in std::fs::read_dir(base).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    // /run/media/<user>/<card> or /run/media/<card>.
                    let inner: Vec<PathBuf> = std::fs::read_dir(&p).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
                    if base == "/run/media" && !inner.is_empty() && inner.iter().all(|i| std::fs::read_dir(i).is_ok()) {
                        v.extend(inner);
                    } else {
                        v.push(p);
                    }
                }
            }
        }
    }
    for d in crate::library::drives() {
        if !v.contains(&d.root) {
            v.push(d.root);
        }
    }
    if cfg!(unix) && !v.iter().any(|p| p == Path::new("/")) {
        v.push(PathBuf::from("/"));
    }
    // The same card can be mounted twice (a Steam Deck's SD card shows as
    // /run/media/mmcblk0p1 and /run/media/deck/<id>): once each.
    let mut seen = Vec::new();
    v.retain(|p| {
        let key = same_place(p);
        let new = !seen.contains(&key);
        seen.push(key);
        new
    });
    v.into_iter()
        .map(|p| {
            let name = p.display().to_string();
            Entry { path: p, name, folder: true }
        })
        .collect()
}

/// What tells two names of one place apart from two places: the device
/// and inode on Linux, else the path with links resolved.
fn same_place(p: &Path) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(m) = std::fs::metadata(p) {
            return format!("{}:{}", m.dev(), m.ino());
        }
    }
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()).display().to_string()
}

impl Picker {
    /// Opened where `now` (the current value) is, when it exists.
    pub fn new(target: Target, now: &str) -> Picker {
        let now = Path::new(now.trim());
        let start = if now.as_os_str().is_empty() {
            None
        } else if now.is_dir() && target.folder() {
            now.parent().map(Path::to_path_buf).filter(|p| p.is_dir()).or(Some(now.to_path_buf()))
        } else {
            now.parent().map(Path::to_path_buf).filter(|p| p.is_dir())
        };
        let mut p = Picker { target, dir: None, entries: Vec::new(), chosen: Vec::new(), note: String::new(), seen: None, focus_first: true, came_from: None };
        p.open(start);
        p
    }

    /// Shows `dir` (None: the places).
    pub fn open(&mut self, dir: Option<PathBuf>) {
        self.note.clear();
        let Some(d) = dir.clone() else {
            self.entries = places();
            self.dir = None;
            self.focus_first = true;
            return;
        };
        let read = match std::fs::read_dir(&d) {
            Ok(r) => r,
            Err(e) => {
                self.note = format!("Can't open {}: {e}", d.display());
                return;
            }
        };
        let exts = self.target.extensions();
        let mut v: Vec<Entry> = read
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    return None;
                }
                let folder = path.is_dir();
                let wanted = folder
                    || (!exts.is_empty()
                        && path.extension().map(|x| x.to_string_lossy().to_ascii_lowercase()).is_some_and(|x| exts.contains(&x.as_str())));
                wanted.then_some(Entry { path, name, folder })
            })
            .collect();
        v.sort_by(|a, b| b.folder.cmp(&a.folder).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        v.truncate(2000);
        self.entries = v;
        self.dir = Some(d);
        self.seen = None;
        self.focus_first = true;
    }

    /// One frame of its window.
    pub fn show(&mut self, ctx: &egui::Context) -> Outcome {
        let mut open = true;
        let mut out = Outcome::Open;
        let mut go: Option<Option<PathBuf>> = None;
        egui::Window::new(look::strong(self.target.title(), 19.0))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(640.0_f32.min(ctx.content_rect().width() - 80.0));
                let here = self.dir.as_ref().map_or("Places".to_owned(), |d| d.display().to_string());
                ui.label(egui::RichText::new(tr(here)).strong().color(brand::TEXT));
                if !self.target.extensions().is_empty() {
                    let exts: Vec<String> = self.target.extensions().iter().map(|e| format!(".{e}")).collect();
                    ui.label(egui::RichText::new(tr(format!("Showing folders and {} files", exts.join(" and ")))).color(brand::MUTED));
                }
                if !self.note.is_empty() {
                    ui.label(egui::RichText::new(tr(&self.note)).color(brand::WARN));
                }
                ui.add_space(6.0);
                if let Some(d) = &self.dir
                    && ui.button(t("⬆  Up a folder")).clicked()
                {
                    go = Some(d.parent().map(Path::to_path_buf));
                }
                let height = (ctx.content_rect().height() - 330.0).clamp(160.0, 400.0);
                egui::ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                    if self.entries.is_empty() {
                        ui.label(egui::RichText::new(t("Nothing to choose here.")).color(brand::MUTED));
                    }
                    for e in &self.entries {
                        let ticked = self.chosen.contains(&e.path);
                        let text = if e.folder {
                            format!("›   {}", e.name)
                        } else if ticked {
                            format!("✔  {}", e.name)
                        } else {
                            format!("      {}", e.name)
                        };
                        let b = egui::Button::new(egui::RichText::new(tr(text)).size(15.0).color(brand::TEXT))
                            .selected(ticked)
                            .min_size(egui::vec2(ui.available_width(), 32.0));
                        let r = ui.add(b);
                        if std::mem::take(&mut self.focus_first) {
                            r.request_focus();
                        }
                        if r.clicked() {
                            if e.folder {
                                go = Some(Some(e.path.clone()));
                            } else if self.target.several() {
                                if ticked {
                                    self.chosen.retain(|c| c != &e.path);
                                } else {
                                    self.chosen.push(e.path.clone());
                                }
                            } else {
                                out = Outcome::Done(vec![e.path.clone()]);
                            }
                        }
                    }
                    self.seen = crate::couch::follow_focus(ui, self.seen);
                });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if self.target.folder() {
                        if ui.add_enabled(self.dir.is_some(), crate::SwrcApp::big("Use this folder", brand::TEAL)).clicked()
                            && let Some(d) = &self.dir
                        {
                            out = Outcome::Done(vec![d.clone()]);
                        }
                    } else if self.target.several() {
                        let n = self.chosen.len();
                        let label = match n {
                            0 => "Choose files to add".to_owned(),
                            1 => "Add 1 file".to_owned(),
                            n => format!("Add {n} files"),
                        };
                        if ui.add_enabled(n > 0, crate::SwrcApp::big(&label, brand::TEAL)).clicked() {
                            out = Outcome::Done(self.chosen.clone());
                        }
                    }
                    if ui.button(t("Cancel")).clicked() {
                        out = Outcome::Cancel;
                    }
                });
            });
        if let Some(dir) = go {
            // The controller goes on at its first row.
            self.open(dir);
        }
        if !open { Outcome::Cancel } else { out }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One place, two names (a card mounted twice, a link): listed once.
    #[test]
    fn one_place_two_names() {
        let t = std::env::temp_dir().join(format!("hp_place_{}", std::process::id()));
        std::fs::create_dir_all(t.join("card").join("sub")).unwrap();
        assert_eq!(same_place(&t.join("card")), same_place(&t.join("card").join("sub").join("..")));
        assert_ne!(same_place(&t.join("card")), same_place(&t.join("card").join("sub")));
        let _ = std::fs::remove_dir_all(&t);
    }
}
