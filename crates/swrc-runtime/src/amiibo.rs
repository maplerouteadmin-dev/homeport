//! amiibo: one virtual NFC reader (nfp:user, services::sdk) holding an
//! amiibo dump the player chose (F1 > Game > amiibo, devices.rs).
//!
//! Where things are (set by the Homeport app, all optional):
//! - `SWRC_AMIIBO_DIR`: the player's folder of .bin dumps. With none in it
//!   the console has no NFC reader, as before.
//! - `SWRC_AMIIBO_KEYS`: their own key_retail.bin (else one in that folder).
//! - `SWRC_AMIIBO_SAVES`: where this game's writes to a figure go, one file
//!   per figure (`<UID>.bin`); never the player's own dump. Default:
//!   `amiibo_data` in the current folder (the game's folder).
//! - `SWRC_AMIIBO`: a dump on the reader from the start (tests).
//! - `SWRC_AMIIBO_LIVE`: a file a test script writes to tap a dump (its
//!   path), take it off ("remove") or draw Game > amiibo as it is now
//!   ("menu <picture.bmp>") while the game runs (headless runs have no
//!   menu).
//!
//! The device follows the console's states (nn::nfp::DeviceState):
//! detection finds a figure on the reader (now, or when one is tapped),
//! mounting reads it, the game reads and writes its application area, and
//! taking it off ends that.

use crate::kernel::Event;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use swrc_formats::amiibo::{self as fmt, APP_AREA_SIZE, DUMP_SIZE, FLAG_APP_AREA, FLAG_REGISTERED, Form, RetailKeys, at};

/// nfp results (module 115).
pub mod res {
    const fn nfp(d: u32) -> u32 {
        115 | (d << 9)
    }
    pub const DEVICE_NOT_FOUND: u32 = nfp(64);
    pub const INVALID_ARGUMENT: u32 = nfp(65);
    pub const WRONG_AREA_SIZE: u32 = nfp(68);
    pub const WRONG_STATE: u32 = nfp(73);
    pub const TAG_REMOVED: u32 = nfp(97);
    pub const NOT_REGISTERED: u32 = nfp(120);
    pub const NO_APP_AREA: u32 = nfp(128);
    pub const WRONG_ACCESS_ID: u32 = nfp(152);
    pub const APP_AREA_EXISTS: u32 = nfp(168);
    pub const NOT_AN_AMIIBO: u32 = nfp(178);
}

/// nn::nfp::DeviceState.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Initialized = 0,
    Searching = 1,
    TagFound = 2,
    TagRemoved = 3,
    Mounted = 4,
    Unavailable = 5,
    Finalized = 6,
}

/// Mount target: read-only (Rom) mounts can't see the settings or the
/// application area.
const TARGET_ROM: u32 = 1;

/// An amiibo on the reader.
#[derive(Clone)]
pub struct Figure {
    /// The player's file, and the name shown for it.
    pub path: PathBuf,
    pub name: String,
    form: Form,
    /// The file's bytes (or those of this game's copy, when it has one).
    bytes: [u8; DUMP_SIZE],
}

impl Figure {
    /// The dump in tag layout (UID and model info are plain in both forms).
    fn tag(&self) -> [u8; DUMP_SIZE] {
        match self.form {
            Form::Encrypted => self.bytes,
            Form::Decrypted => fmt::internal_to_tag(&self.bytes),
        }
    }
    pub fn uid(&self) -> [u8; 7] {
        fmt::uid(&self.tag())
    }
    fn uid_hex(&self) -> String {
        self.uid().iter().map(|b| format!("{b:02X}")).collect()
    }
}

struct Mounted {
    /// Decrypted, internal layout.
    plain: [u8; DUMP_SIZE],
    target: u32,
    app_open: bool,
    modified: bool,
    /// No keys (or keys that don't open it): read as a figure with no
    /// application area, and nothing written.
    read_only: bool,
}

pub struct Device {
    pub state: State,
    figure: Option<Figure>,
    mounted: Option<Mounted>,
    pub activate: Arc<Event>,
    pub deactivate: Arc<Event>,
    pub availability: Arc<Event>,
    keys: Option<RetailKeys>,
    /// Why there are no keys (for the menu), when an encrypted one is read.
    keys_note: Option<String>,
    saves: PathBuf,
    program_id: u64,
    /// What the menu says about the last tap.
    pub note: String,
}

impl Device {
    pub fn new(keys: Result<RetailKeys, String>, saves: PathBuf) -> Self {
        let (keys, keys_note) = match keys {
            Ok(k) => (Some(k), None),
            Err(e) => (None, Some(e)),
        };
        Self {
            state: State::Unavailable,
            figure: None,
            mounted: None,
            activate: Arc::new(Event::default()),
            deactivate: Arc::new(Event::default()),
            availability: Arc::new(Event::default()),
            keys,
            keys_note,
            saves,
            program_id: 0,
            note: String::new(),
        }
    }

    pub fn has_keys(&self) -> bool {
        self.keys.is_some()
    }

    pub fn figure(&self) -> Option<&Figure> {
        self.figure.as_ref()
    }

    pub fn initialize(&mut self, program_id: u64) {
        self.program_id = program_id;
        self.mounted = None;
        self.state = State::Initialized;
    }

    pub fn finalize(&mut self) {
        if self.state == State::Mounted {
            let _ = self.unmount();
        }
        self.state = State::Finalized;
    }

    pub fn start_detection(&mut self) -> Result<(), u32> {
        if !matches!(self.state, State::Initialized | State::TagRemoved) {
            return Err(res::WRONG_STATE);
        }
        self.state = State::Searching;
        // A new search: nothing found or taken off yet. (Smash, searching
        // again after a figure was taken off, otherwise sees the last
        // search's "taken off" and says no controller supports NFC.)
        self.activate.clear();
        self.deactivate.clear();
        if self.figure.is_some() {
            self.found();
        }
        Ok(())
    }

    pub fn stop_detection(&mut self) -> Result<(), u32> {
        match self.state {
            State::Initialized => Ok(()),
            State::TagFound | State::Mounted | State::Searching | State::TagRemoved => {
                if matches!(self.state, State::TagFound | State::Mounted) {
                    self.lift();
                }
                self.state = State::Initialized;
                Ok(())
            }
            _ => Err(res::WRONG_STATE),
        }
    }

    fn found(&mut self) {
        self.state = State::TagFound;
        self.deactivate.clear();
        self.activate.signal();
    }

    /// The figure leaves the reader: unsaved writes first, then the
    /// deactivate event.
    fn lift(&mut self) {
        if self.state == State::Mounted {
            let _ = self.unmount();
        }
        self.state = State::TagRemoved;
        self.activate.clear();
        self.deactivate.signal();
    }

    /// The player puts `figure` on the reader (taking off the one there).
    pub fn place(&mut self, mut figure: Figure) {
        self.remove();
        // This game's copy, with what it wrote to this figure before.
        let copy = self.saves.join(format!("{}.bin", figure.uid_hex()));
        if let Ok(b) = std::fs::read(&copy)
            && let Ok((form, bytes)) = fmt::read(&b)
        {
            let c = Figure { form, bytes, ..figure.clone() };
            if c.uid() == figure.uid() {
                eprintln!("[amiibo] {}: this game's copy {}", figure.name, copy.display());
                figure = c;
            }
        }
        self.note = match (figure.form, &self.keys_note) {
            (Form::Encrypted, Some(why)) => format!("{} is on the reader. {why}", figure.name),
            _ => format!("{} is on the reader.", figure.name),
        };
        eprintln!("[amiibo] placed {} ({:?}, UID {})", figure.name, figure.form, figure.uid_hex());
        self.figure = Some(figure);
        if self.state == State::Searching {
            self.found();
        }
    }

    pub fn remove(&mut self) {
        if self.figure.is_none() {
            return;
        }
        if matches!(self.state, State::TagFound | State::Mounted) {
            self.lift();
        }
        if let Some(f) = self.figure.take() {
            eprintln!("[amiibo] removed {}", f.name);
        }
        self.note = "Nothing is on the reader.".into();
    }

    fn need_figure(&self) -> Result<(), u32> {
        match self.state {
            State::TagFound | State::Mounted => Ok(()),
            State::TagRemoved => Err(res::TAG_REMOVED),
            _ => Err(res::WRONG_STATE),
        }
    }

    fn need_mounted(&self, rom_ok: bool) -> Result<&Mounted, u32> {
        if self.state != State::Mounted {
            return Err(if self.state == State::TagRemoved { res::TAG_REMOVED } else { res::WRONG_STATE });
        }
        let m = self.mounted.as_ref().ok_or(res::WRONG_STATE)?;
        if !rom_ok && m.target == TARGET_ROM {
            return Err(res::WRONG_STATE);
        }
        Ok(m)
    }

    fn need_mounted_mut(&mut self) -> Result<&mut Mounted, u32> {
        self.need_mounted(false)?;
        Ok(self.mounted.as_mut().unwrap())
    }

    /// TagInfo (0x58): the 7-byte serial number, type A, NTAG (type 2).
    pub fn tag_info(&self) -> Result<[u8; 0x58], u32> {
        self.need_figure()?;
        let f = self.figure.as_ref().ok_or(res::WRONG_STATE)?;
        let mut t = [0u8; 0x58];
        t[..7].copy_from_slice(&f.uid());
        t[0xA] = 7;
        t[0x20..0x24].copy_from_slice(&1u32.to_le_bytes());
        t[0x24..0x28].copy_from_slice(&2u32.to_le_bytes());
        Ok(t)
    }

    pub fn mount(&mut self, model_type: u32, target: u32) -> Result<(), u32> {
        if model_type != 0 {
            return Err(res::INVALID_ARGUMENT);
        }
        if self.state != State::TagFound {
            return Err(self.need_figure().err().unwrap_or(res::WRONG_STATE));
        }
        let f = self.figure.as_ref().ok_or(res::WRONG_STATE)?;
        let (plain, read_only) = match f.form {
            Form::Decrypted => (f.bytes, false),
            Form::Encrypted => match self.keys.as_ref().map(|k| fmt::decrypt(k, &f.bytes)) {
                Some(Ok(p)) => (p, false),
                other => {
                    if let Some(Err(e)) = other {
                        self.note = format!("{} is on the reader, but {e}. The game can see which amiibo it is, but not its saved data.", f.name);
                        eprintln!("[amiibo] {}: {e}", f.name);
                    }
                    (keyless(f), true)
                }
            },
        };
        self.mounted = Some(Mounted { plain, target, app_open: false, modified: false, read_only });
        self.state = State::Mounted;
        Ok(())
    }

    pub fn unmount(&mut self) -> Result<(), u32> {
        self.need_mounted(true)?;
        if self.mounted.as_ref().is_some_and(|m| m.modified) {
            let _ = self.flush();
        }
        self.mounted = None;
        self.state = State::TagFound;
        Ok(())
    }

    /// ModelInfo (0x40): character id, variant, figure type, model number,
    /// series (plain in every dump: readable without keys).
    pub fn model_info(&self) -> Result<[u8; 0x40], u32> {
        self.need_mounted(true)?;
        let m = fmt::model(&self.figure.as_ref().ok_or(res::WRONG_STATE)?.tag());
        let mut o = [0u8; 0x40];
        o[..4].copy_from_slice(&m[..4]);
        o[4] = m[5];
        o[5] = m[4];
        o[6] = m[6];
        Ok(o)
    }

    /// CommonInfo (0x40).
    pub fn common_info(&self) -> Result<[u8; 0x40], u32> {
        let p = &self.need_mounted(false)?.plain;
        let (y, mo, d) = fmt::date([p[at::WRITE_DATE], p[at::WRITE_DATE + 1]]);
        let mut o = [0u8; 0x40];
        o[0..2].copy_from_slice(&y.to_le_bytes());
        o[2] = mo;
        o[3] = d;
        o[4..6].copy_from_slice(&be16(p, at::APP_WRITE_COUNTER).to_le_bytes());
        o[6] = p[at::VERSION];
        o[8..12].copy_from_slice(&(APP_AREA_SIZE as u32).to_le_bytes());
        Ok(o)
    }

    /// RegisterInfo (0x100): the owner (the player's own Mii stands in for
    /// the one on the figure), the date it was set up, its nickname.
    pub fn register_info(&self, mii: [u8; 0x58]) -> Result<[u8; 0x100], u32> {
        let p = &self.need_mounted(false)?.plain;
        if p[at::SETTINGS] & FLAG_REGISTERED == 0 {
            return Err(res::NOT_REGISTERED);
        }
        let mut o = [0u8; 0x100];
        o[..0x58].copy_from_slice(&mii);
        let (y, mo, d) = fmt::date([p[at::INIT_DATE], p[at::INIT_DATE + 1]]);
        o[0x58..0x5A].copy_from_slice(&y.to_le_bytes());
        o[0x5A] = mo;
        o[0x5B] = d;
        let name = fmt::nickname(p);
        let mut n = 0;
        for c in name.chars() {
            let mut b = [0u8; 4];
            let s = c.encode_utf8(&mut b).as_bytes();
            if n + s.len() > 40 {
                break;
            }
            o[0x5C + n..0x5C + n + s.len()].copy_from_slice(s);
            n += s.len();
        }
        o[0x85] = p[at::SETTINGS] & 0xF;
        Ok(o)
    }

    pub fn open_app_area(&mut self, access_id: u32) -> Result<(), u32> {
        let m = self.need_mounted_mut()?;
        if m.plain[at::SETTINGS] & FLAG_APP_AREA == 0 {
            return Err(res::NO_APP_AREA);
        }
        if be32(&m.plain, at::ACCESS_ID) != access_id {
            return Err(res::WRONG_ACCESS_ID);
        }
        m.app_open = true;
        Ok(())
    }

    pub fn app_area(&self) -> Result<&[u8], u32> {
        let m = self.need_mounted(false)?;
        if !m.app_open {
            return Err(res::WRONG_STATE);
        }
        Ok(&m.plain[at::APP_AREA..at::APP_AREA + APP_AREA_SIZE])
    }

    pub fn set_app_area(&mut self, data: &[u8]) -> Result<(), u32> {
        let m = self.need_mounted_mut()?;
        if !m.app_open {
            return Err(res::WRONG_STATE);
        }
        if data.len() > APP_AREA_SIZE {
            return Err(res::WRONG_AREA_SIZE);
        }
        write_area(&mut m.plain, data);
        m.modified = true;
        Ok(())
    }

    pub fn create_app_area(&mut self, access_id: u32, data: &[u8]) -> Result<(), u32> {
        if self.need_mounted_mut()?.plain[at::SETTINGS] & FLAG_APP_AREA != 0 {
            return Err(res::APP_AREA_EXISTS);
        }
        self.recreate_app_area(access_id, data)
    }

    pub fn recreate_app_area(&mut self, access_id: u32, data: &[u8]) -> Result<(), u32> {
        let pid = self.program_id;
        let m = self.need_mounted_mut()?;
        if m.app_open {
            return Err(res::WRONG_STATE);
        }
        if data.len() > APP_AREA_SIZE {
            return Err(res::WRONG_AREA_SIZE);
        }
        let p = &mut m.plain;
        write_area(p, data);
        // The game's id, its version nibble replaced by "Switch" (3).
        p[at::APP_ID_BYTE] = ((pid >> 0x1C) & 0xF) as u8;
        let app = (pid & !(0xF << 0x1C)) | (3 << 0x1C);
        p[at::APP_ID..at::APP_ID + 8].copy_from_slice(&app.to_be_bytes());
        p[at::ACCESS_ID..at::ACCESS_ID + 4].copy_from_slice(&access_id.to_be_bytes());
        p[at::SETTINGS] |= FLAG_APP_AREA;
        p[at::UNKNOWN] = 0;
        p[at::UNKNOWN2..at::REGISTER_CRC].fill(0);
        fmt::update_register_crc(p);
        m.modified = true;
        self.flush()
    }

    /// Writes the figure: into this game's copy (`<UID>.bin`), never the
    /// player's own file. Read-only figures (no keys) keep their writes for
    /// this session only.
    pub fn flush(&mut self) -> Result<(), u32> {
        let m = self.need_mounted_mut()?;
        let (y, mo, d) = today();
        let p = &mut m.plain;
        p[at::WRITE_DATE..at::WRITE_DATE + 2].copy_from_slice(&fmt::date_raw(y, mo, d));
        let wc = be16(p, at::WRITE_COUNTER).wrapping_add(1);
        p[at::WRITE_COUNTER..at::WRITE_COUNTER + 2].copy_from_slice(&wc.to_be_bytes());
        m.modified = false;
        if m.read_only {
            return Ok(());
        }
        let plain = m.plain;
        let Some(f) = self.figure.as_mut() else { return Ok(()) };
        f.bytes = match (f.form, &self.keys) {
            (Form::Decrypted, _) => plain,
            (Form::Encrypted, Some(k)) => fmt::encrypt(k, &plain),
            (Form::Encrypted, None) => return Ok(()),
        };
        let path = self.saves.join(format!("{}.bin", f.uid_hex()));
        match write_file(&path, &f.bytes) {
            Ok(()) => eprintln!("[amiibo] saved {} to {}", f.name, path.display()),
            Err(e) => eprintln!("[amiibo] can't save {} to {}: {e}", f.name, path.display()),
        }
        Ok(())
    }
}

fn be16(p: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([p[o], p[o + 1]])
}
fn be32(p: &[u8], o: usize) -> u32 {
    u32::from_be_bytes(p[o..o + 4].try_into().unwrap())
}

/// The application area set to `data` (the rest zero), its write count up.
fn write_area(p: &mut [u8; DUMP_SIZE], data: &[u8]) {
    let area = &mut p[at::APP_AREA..at::APP_AREA + APP_AREA_SIZE];
    area.fill(0);
    area[..data.len()].copy_from_slice(data);
    let c = be16(p, at::APP_WRITE_COUNTER);
    if c != 0xFFFF {
        p[at::APP_WRITE_COUNTER..at::APP_WRITE_COUNTER + 2].copy_from_slice(&(c + 1).to_be_bytes());
    }
}

/// An encrypted figure read without keys: its UID and model as they are, set
/// up with its file name as nickname, no application area.
fn keyless(f: &Figure) -> [u8; DUMP_SIZE] {
    let mut p = fmt::tag_to_internal(&f.bytes);
    p[at::SETTINGS..at::OWNER_MII].fill(0);
    p[at::OWNER_MII..at::TAG_HMAC].fill(0);
    p[at::WRITE_COUNTER..at::SETTINGS].fill(0);
    p[at::SETTINGS] = FLAG_REGISTERED;
    let (y, mo, d) = today();
    p[at::INIT_DATE..at::INIT_DATE + 2].copy_from_slice(&fmt::date_raw(y, mo, d));
    p[at::WRITE_DATE..at::WRITE_DATE + 2].copy_from_slice(&fmt::date_raw(y, mo, d));
    for (i, c) in f.name.encode_utf16().take(10).enumerate() {
        p[at::NAME + 2 * i..at::NAME + 2 * i + 2].copy_from_slice(&c.to_be_bytes());
    }
    p
}

fn write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("bin.new");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// Today's date (UTC) as (year, month, day).
fn today() -> (u16, u8, u8) {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() / 86400).unwrap_or(0) as i64;
    civil(days)
}

/// Days since 1970-01-01 to a calendar date (Howard Hinnant's algorithm).
fn civil(days: i64) -> (u16, u8, u8) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y as u16, m, d)
}

// ------------------------------------------------------------ the reader

/// This run's reader (None until a game opens nfp:user with amiibo set up).
static READER: Mutex<Option<Device>> = Mutex::new(None);

pub fn reader() -> std::sync::MutexGuard<'static, Option<Device>> {
    READER.lock().unwrap_or_else(|e| e.into_inner())
}

/// The player's amiibo folder, when the app set one.
pub fn folder() -> Option<PathBuf> {
    crate::envs::var("SWRC_AMIIBO_DIR").filter(|s| !s.is_empty()).map(PathBuf::from)
}

/// The .bin (and Flipper .nfc) files in the folder, by name.
pub fn files() -> Vec<PathBuf> {
    folder().map(|d| fmt::dump_files(&d)).unwrap_or_default()
}

/// A file of the folder as the menu lists it: the figure's name and what
/// it is ("Animal Crossing card"), or the file name and why it isn't one.
pub fn label(path: &Path) -> (String, String) {
    match fmt::identify(path) {
        Ok(i) => (i.shown_name(path), i.about()),
        Err(_) => (path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), "not an amiibo dump".into()),
    }
}

/// Whether the reader has the player's keys (None: no reader).
pub fn has_keys() -> Option<bool> {
    reader().as_ref().map(Device::has_keys)
}

/// Whether this run has a reader: a folder with at least one dump, or a
/// dump given to start with.
pub fn wanted() -> bool {
    crate::envs::var("SWRC_AMIIBO").is_some() || !files().is_empty()
}

/// The player's key_retail.bin, or why there's none.
fn load_keys() -> Result<RetailKeys, String> {
    let mut tried = Vec::new();
    if let Some(k) = crate::envs::var("SWRC_AMIIBO_KEYS").filter(|s| !s.is_empty()) {
        tried.push(PathBuf::from(k));
    }
    if let Some(d) = folder() {
        tried.push(d.join("key_retail.bin"));
    }
    // The first one that is a key file (one in the amiibo folder still
    // counts when the one beside prod.keys is something else).
    let mut bad = None;
    for p in &tried {
        if let Ok(b) = std::fs::read(p) {
            match RetailKeys::parse(&b) {
                Ok(k) => return Ok(k),
                Err(e) => bad = bad.or(Some(e.to_string())),
            }
        }
    }
    if let Some(e) = bad {
        return Err(e);
    }
    Err("There's no key_retail.bin next to your prod.keys (or in the amiibo folder), so the game can see which amiibo it is but can't read or save its data on the figure.".into())
}

/// Called when the game initializes nfp:user: makes the reader (once), with
/// the starting dump on it.
pub fn open(program_id: u64) -> bool {
    if !wanted() {
        return false;
    }
    let mut r = reader();
    if r.is_none() {
        let saves = crate::envs::var("SWRC_AMIIBO_SAVES").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("amiibo_data"));
        let keys = load_keys();
        match &keys {
            Ok(_) => eprintln!("[amiibo] reader ready, keys found"),
            Err(e) => eprintln!("[amiibo] reader ready; {e}"),
        }
        let mut d = Device::new(keys, saves);
        if let Some(p) = crate::envs::var("SWRC_AMIIBO") {
            match load(Path::new(p)) {
                Ok(f) => d.place(f),
                Err(e) => eprintln!("[amiibo] {p}: {e}"),
            }
        }
        *r = Some(d);
        if let Some(live) = crate::envs::var("SWRC_AMIIBO_LIVE") {
            watch_live(PathBuf::from(live));
        }
    }
    r.as_mut().unwrap().initialize(program_id);
    true
}

/// Taps or removes as a test script's file says, whenever it changes.
fn watch_live(file: PathBuf) {
    std::thread::spawn(move || {
        let mut last = None;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let m = std::fs::metadata(&file).and_then(|m| m.modified()).ok();
            if m.is_none() || m == last {
                continue;
            }
            last = m;
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            match text.trim() {
                "" => {}
                "remove" => remove(),
                t if t.starts_with("menu ") => menu_picture(Path::new(t[5..].trim())),
                p => eprintln!("[amiibo] live tap: {}", tap(Path::new(p))),
            }
        }
    });
}

/// Tests: Game > amiibo as the menu would show it now (this run's folder,
/// reader and keys), drawn into a picture (headless runs have no menu).
fn menu_picture(out: &Path) {
    let files: Vec<(PathBuf, String, String)> = files()
        .into_iter()
        .map(|f| {
            let (name, about) = label(&f);
            (f, name, about)
        })
        .collect();
    let (on, note) = status();
    let sel = on.as_ref().and_then(|p| files.iter().position(|f| f.0 == *p)).map_or(0, |i| i + 1);
    let lines = crate::devices::amiibo_lines(&files, sel, on.as_deref(), &note, has_keys());
    let (w, h) = (1280usize, 720usize);
    let mut buf = vec![0x203040u32; w * h];
    crate::menu_ui::draw(&mut buf, w, h, 0, &lines, true, 0);
    let rgba: Vec<u8> = buf.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
    let r = crate::display::Frame { width: w as u32, height: h as u32, rgba }.write_bmp(out);
    eprintln!("[amiibo] menu picture {}: {:?}", out.display(), r.map_err(|e| e.to_string()));
    for (t, sel) in &lines {
        if !t.is_empty() {
            eprintln!("[amiibo] menu {} {t}", if *sel { ">" } else { " " });
        }
    }
}

/// Reads a dump file the player chose.
pub fn load(path: &Path) -> Result<Figure, String> {
    let (form, bytes) = fmt::read_path(path)?;
    // Shown by the figure's name (the file's when the list doesn't know it).
    let name = fmt::Info::of(form, &bytes).shown_name(path);
    Ok(Figure { path: path.to_path_buf(), name, form, bytes })
}

/// The menu shows amiibo once the game has opened the reader.
pub fn offered() -> bool {
    reader().is_some()
}

/// The menu's "tap": puts the file on the reader. Says what happened.
pub fn tap(path: &Path) -> String {
    let mut r = reader();
    let Some(d) = r.as_mut() else { return "This game isn't looking for amiibo.".into() };
    match load(path) {
        Ok(f) => {
            d.place(f);
            d.note.clone()
        }
        Err(e) => {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            d.note = format!("{name}: {e}");
            d.note.clone()
        }
    }
}

pub fn remove() {
    if let Some(d) = reader().as_mut() {
        d.remove();
    }
}

/// The name of the figure on the reader now.
pub fn on_reader() -> Option<String> {
    reader().as_ref()?.figure().map(|f| f.name.clone())
}

/// The file on the reader now, and the last note.
pub fn status() -> (Option<PathBuf>, String) {
    match reader().as_ref() {
        Some(d) => (d.figure().map(|f| f.path.clone()), d.note.clone()),
        None => (None, String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use swrc_formats::amiibo::synth;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("swrc-amiibo-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn keys() -> RetailKeys {
        RetailKeys::parse(&synth::keys()).unwrap()
    }

    /// An encrypted figure file in `d`.
    fn figure_file(d: &Path, name: &str) -> PathBuf {
        let enc = fmt::encrypt(&keys(), &synth::plain([0x04, 0x22, 0x33], [0x01, 0x80]));
        let p = d.join(format!("{name}.bin"));
        std::fs::write(&p, enc).unwrap();
        p
    }

    #[test]
    fn detection_finds_a_figure_tapped_before_or_after() {
        let d = dir("detect");
        let file = figure_file(&d, "Mario");
        let mut dev = Device::new(Ok(keys()), d.join("saves"));
        assert_eq!(dev.start_detection(), Err(res::WRONG_STATE));
        dev.initialize(0x0100_0000_0000_1000);
        assert!(dev.tag_info().is_err());
        dev.start_detection().unwrap();
        assert_eq!(dev.state, State::Searching);
        assert!(!dev.activate.signaled.load(std::sync::atomic::Ordering::SeqCst));
        // Tapped while searching.
        dev.place(load(&file).unwrap());
        assert_eq!(dev.state, State::TagFound);
        assert!(dev.activate.signaled.load(std::sync::atomic::Ordering::SeqCst));
        let t = dev.tag_info().unwrap();
        assert_eq!(&t[..7], &[0x04, 0x22, 0x33, 0x12, 0x34, 0x56, 0x78]);
        assert_eq!(t[0xA], 7);
        // Taken off: removed, deactivate signalled; search again, tap again.
        dev.remove();
        assert_eq!(dev.state, State::TagRemoved);
        assert_eq!(dev.tag_info(), Err(res::TAG_REMOVED));
        assert!(dev.deactivate.signaled.load(std::sync::atomic::Ordering::SeqCst));
        dev.place(load(&file).unwrap());
        assert_eq!(dev.state, State::TagRemoved);
        dev.start_detection().unwrap();
        assert_eq!(dev.state, State::TagFound);
        dev.stop_detection().unwrap();
        assert_eq!(dev.state, State::Initialized);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn game_data_goes_to_its_own_copy() {
        let d = dir("save");
        let file = figure_file(&d, "Isabelle");
        let original = std::fs::read(&file).unwrap();
        let saves = d.join("saves");
        let mut dev = Device::new(Ok(keys()), saves.clone());
        dev.initialize(0x0100_0000_0000_1000);
        dev.place(load(&file).unwrap());
        dev.start_detection().unwrap();
        dev.mount(0, 3).unwrap();
        assert_eq!(dev.state, State::Mounted);
        let m = dev.model_info().unwrap();
        assert_eq!(&m[..7], &[0x01, 0x80, 0, 0, 0x02, 0x01, 5]);
        let c = dev.common_info().unwrap();
        assert_eq!((u16::from_le_bytes([c[0], c[1]]), c[2], c[3]), (2024, 5, 6));
        assert_eq!(u32::from_le_bytes(c[8..12].try_into().unwrap()), 0xD8);
        let r = dev.register_info([7; 0x58]).unwrap();
        assert_eq!(&r[0x5C..0x62], b"Tester");
        assert_eq!(u16::from_le_bytes([r[0x58], r[0x59]]), 2023);
        // No application area yet: the game makes one.
        assert_eq!(dev.open_app_area(0xABCD), Err(res::NO_APP_AREA));
        dev.create_app_area(0xABCD, b"hello").unwrap();
        assert_eq!(dev.create_app_area(0xABCD, b"again"), Err(res::APP_AREA_EXISTS));
        assert_eq!(dev.open_app_area(0x1234), Err(res::WRONG_ACCESS_ID));
        dev.open_app_area(0xABCD).unwrap();
        assert_eq!(&dev.app_area().unwrap()[..5], b"hello");
        assert_eq!(dev.set_app_area(&[0; 0xD9]), Err(res::WRONG_AREA_SIZE));
        dev.set_app_area(b"world").unwrap();
        dev.unmount().unwrap(); // flushes
        // The player's dump is untouched; the game's copy has the data.
        assert_eq!(std::fs::read(&file).unwrap(), original);
        let copy = std::fs::read(saves.join("04223312345678.bin")).unwrap();
        let plain = fmt::decrypt(&keys(), &fmt::read(&copy).unwrap().1).unwrap();
        assert_eq!(&plain[at::APP_AREA..at::APP_AREA + 5], b"world");
        assert_eq!(be32(&plain, at::ACCESS_ID), 0xABCD);
        // Next time the figure is tapped, the copy is read.
        dev.remove();
        dev.place(load(&file).unwrap());
        dev.start_detection().unwrap();
        dev.mount(0, 3).unwrap();
        dev.open_app_area(0xABCD).unwrap();
        assert_eq!(&dev.app_area().unwrap()[..5], b"world");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn without_keys_the_model_still_reads() {
        let d = dir("nokeys");
        let file = figure_file(&d, "Link");
        let mut dev = Device::new(Err("no keys".into()), d.join("saves"));
        dev.initialize(1);
        dev.place(load(&file).unwrap());
        assert!(dev.note.contains("no keys"));
        dev.start_detection().unwrap();
        dev.mount(0, 3).unwrap();
        assert_eq!(&dev.model_info().unwrap()[..2], &[0x01, 0x80]);
        // Named after the figure (character 0180, Villager), not the file.
        assert_eq!(&dev.register_info([0; 0x58]).unwrap()[0x5C..0x60], b"Vill");
        assert_eq!(dev.open_app_area(1), Err(res::NO_APP_AREA));
        // A game that makes an area: it works for this session, nothing is written.
        dev.create_app_area(1, b"x").unwrap();
        dev.unmount().unwrap();
        assert!(!d.join("saves").exists());
        // Read-only mounts see the model only.
        dev.mount(0, TARGET_ROM).unwrap();
        assert!(dev.model_info().is_ok());
        assert_eq!(dev.common_info(), Err(res::WRONG_STATE));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn decrypted_dumps_need_no_keys() {
        let d = dir("plain");
        let p = d.join("Kirby.bin");
        std::fs::write(&p, synth::plain([0x04, 0x55, 0x66], [0x1F, 0x00])).unwrap();
        let mut dev = Device::new(Err("no keys".into()), d.join("saves"));
        dev.initialize(1);
        dev.place(load(&p).unwrap());
        dev.start_detection().unwrap();
        dev.mount(0, 3).unwrap();
        dev.create_app_area(9, b"plain").unwrap();
        let copy = std::fs::read(d.join("saves").join("04556612345678.bin")).unwrap();
        assert_eq!(fmt::read(&copy).unwrap().0, Form::Decrypted);
        assert_eq!(&copy[at::APP_AREA..at::APP_AREA + 5], b"plain");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_new_search_starts_with_no_stale_events() {
        let d = dir("stale");
        let mut dev = Device::new(Err("no keys".into()), d.join("saves"));
        dev.initialize(1);
        dev.place(load(&figure_file(&d, "One")).unwrap());
        dev.start_detection().unwrap();
        assert!(dev.activate.is_signaled());
        dev.stop_detection().unwrap();
        assert!(dev.deactivate.is_signaled());
        dev.remove();
        dev.start_detection().unwrap();
        assert!(!dev.activate.is_signaled() && !dev.deactivate.is_signaled());
        assert_eq!(dev.state, State::Searching);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn other_files_are_told_apart() {
        let d = dir("sizes");
        let small = d.join("notes.bin");
        std::fs::write(&small, b"not an amiibo").unwrap();
        assert!(load(&small).err().unwrap().contains("isn't an amiibo dump Homeport knows"));
        let big = d.join("big.bin");
        std::fs::write(&big, vec![0u8; 10_000]).unwrap();
        assert!(load(&big).err().unwrap().contains("10000 bytes"));
        let huge = d.join("huge.bin");
        std::fs::write(&huge, vec![0u8; 100_000]).unwrap();
        assert!(load(&huge).err().unwrap().contains("100000 bytes"));
        // A 572-byte dump (32 bytes after the tag) reads as the tag.
        let f = figure_file(&d, "Signed");
        let mut b = std::fs::read(&f).unwrap();
        b.extend([7u8; 32]);
        std::fs::write(&f, &b).unwrap();
        assert_eq!(load(&f).unwrap().uid(), [0x04, 0x22, 0x33, 0x12, 0x34, 0x56, 0x78]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A real dump the player owns, read as a player without keys would
    /// (never committed; the file stays outside the repo):
    /// SWRC_AMIIBO_REAL=<file> cargo test -p swrc-runtime --lib amiibo::tests::real_dump_without_keys -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_dump_without_keys() {
        let path = PathBuf::from(std::env::var("SWRC_AMIIBO_REAL").unwrap());
        let d = dir("real");
        let mut dev = Device::new(load_keys_from(&d), d.join("saves"));
        dev.initialize(0x0100_6A80_0016_E000);
        let f = load(&path).unwrap();
        println!("form {:?}, uid length {}", f.form, f.uid().len());
        dev.place(f);
        println!("note: {}", dev.note);
        dev.start_detection().unwrap();
        println!("tag info ok: {}", dev.tag_info().is_ok());
        dev.mount(0, 3).unwrap();
        let m = dev.model_info().unwrap();
        println!("model: character {:02x}{:02x} variant {} type {} number {:04x} series {}", m[0], m[1], m[2], m[3], u16::from_le_bytes([m[4], m[5]]), m[6]);
        let r = dev.register_info([0; 0x58]).unwrap();
        println!("nickname shown: {}", String::from_utf8_lossy(&r[0x5C..0x5C + 40]).trim_end_matches('\0'));
        println!("open app area: {:?}", dev.open_app_area(0x34f80200));
        println!("note after mount: {}", dev.note);
        assert!(!d.join("saves").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The same with the player's own key_retail.bin (never committed, never
    /// printed): what's in the figure at a high level, and the round trip.
    /// SWRC_AMIIBO_REAL=<dump> SWRC_AMIIBO_REAL_KEYS=<key_retail.bin> cargo test -p swrc-runtime --lib amiibo::tests::real_dump_with_keys -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_dump_with_keys() {
        let path = PathBuf::from(std::env::var("SWRC_AMIIBO_REAL").unwrap());
        let keys = RetailKeys::parse(&std::fs::read(std::env::var("SWRC_AMIIBO_REAL_KEYS").unwrap()).unwrap()).unwrap();
        let f = load(&path).unwrap();
        assert_eq!(f.form, Form::Encrypted);
        let plain = fmt::decrypt(&keys, &f.bytes).expect("signatures check");
        println!("signatures verify: yes");
        let flags = plain[at::SETTINGS];
        println!("registered: {}, app data area: {}", flags & FLAG_REGISTERED != 0, flags & FLAG_APP_AREA != 0);
        println!("app id: {:016x}, app write counter: {}, write counter: {}", u64::from_be_bytes(plain[at::APP_ID..at::APP_ID + 8].try_into().unwrap()), be16(&plain, at::APP_WRITE_COUNTER), be16(&plain, at::WRITE_COUNTER));
        println!("nickname present: {}", !fmt::nickname(&plain).is_empty());
        println!("round trip same bytes: {}", fmt::encrypt(&keys, &plain) == f.bytes);
        assert_eq!(fmt::encrypt(&keys, &plain), f.bytes);
        // Through the device, as a game sees it.
        let d = dir("realkeys");
        let mut dev = Device::new(Ok(keys), d.join("saves"));
        dev.initialize(0x0100_6A80_0016_E000);
        dev.place(f);
        dev.start_detection().unwrap();
        dev.mount(0, 3).unwrap();
        println!("common info ok: {}, register info ok: {}", dev.common_info().is_ok(), dev.register_info([0; 0x58]).is_ok());
        let _ = std::fs::remove_dir_all(&d);
    }

    fn load_keys_from(d: &Path) -> Result<RetailKeys, String> {
        std::fs::read(d.join("key_retail.bin")).map_err(|_| "no keys".to_string()).and_then(|b| RetailKeys::parse(&b).map_err(|e| e.to_string()))
    }

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_454), (2026, 1, 1));
        assert_eq!(civil(19_782), (2024, 2, 29));
    }
}
