//! `appletOE`: the application proxy libnx opens when running as an
//! application. The applet is always in focus; the message queue delivers a
//! single FocusStateChanged message, which is what libnx waits for at startup.

use super::{Ctx, Reply, Service, System, inline_keyboard, unknown};
use crate::ipc::Request;
use crate::kernel::{Event, Object};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const fn am_err(desc: u32) -> u32 {
    128 | (desc << 9)
}
/// ReceiveMessage: the queue is empty.
pub const NO_MESSAGE: u32 = am_err(3);

const MSG_EXIT_REQUEST: u32 = 4;
const MSG_FOCUS_STATE_CHANGED: u32 = 15;
const MSG_OPERATION_MODE_CHANGED: u32 = 30;
const MSG_PERFORMANCE_MODE_CHANGED: u32 = 31;
const FOCUS_IN_FOCUS: u8 = 1;
/// Applet resource user id handed to hid and other services.
pub const ARUID: u64 = 0x51;

/// State shared by the proxy's sub-interfaces.
pub struct AppletState {
    sys: Arc<System>,
    messages: Mutex<VecDeque<u32>>,
    exit_delivered: std::sync::atomic::AtomicBool,
    /// The console mode changes the game has been told about.
    modes_told: std::sync::atomic::AtomicU64,
}

impl AppletState {
    fn new(sys: Arc<System>) -> Arc<Self> {
        let s = AppletState {
            sys,
            messages: Mutex::new(VecDeque::from([MSG_FOCUS_STATE_CHANGED])),
            exit_delivered: Default::default(),
            modes_told: std::sync::atomic::AtomicU64::new(crate::graphics::mode_changes()),
        };
        s.sys.applet_event.signal();
        Arc::new(s)
    }
}

pub struct AppletOE {
    sys: Arc<System>,
}

impl AppletOE {
    pub fn new(sys: Arc<System>) -> Self {
        AppletOE { sys }
    }
}

impl Service for AppletOE {
    fn name(&self) -> &str {
        "appletOE"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // OpenApplicationProxy(reserved, pid, process handle)
            0 => Reply::ok().move_service(Box::new(ApplicationProxy {
                state: AppletState::new(self.sys.clone()),
            })),
            c => unknown(ctx, "appletOE", c),
        }
    }
}

struct ApplicationProxy {
    state: Arc<AppletState>,
}

impl Service for ApplicationProxy {
    fn name(&self) -> &str {
        "IApplicationProxy"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        let s = self.state.clone();
        let sub = |name: &'static str| Reply::ok().move_service(Box::new(Simple { name }));
        match req.cmd {
            0 => Reply::ok().move_service(Box::new(CommonStateGetter { state: s })),
            1 => sub("ISelfController"),
            2 => sub("IWindowController"),
            3 => sub("IAudioController"),
            4 => sub("IDisplayController"),
            10 => sub("IProcessWindingController"),
            11 => Reply::ok().move_service(Box::new(LibraryAppletCreator)),
            20 => sub("IApplicationFunctions"),
            1000 => sub("IDebugFunctions"),
            c => unknown(ctx, "IApplicationProxy", c),
        }
    }
}

struct CommonStateGetter {
    state: Arc<AppletState>,
}

impl Service for CommonStateGetter {
    fn name(&self) -> &str {
        "ICommonStateGetter"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // GetEventHandle
            0 => {
                let mut r = Reply::ok();
                r.copy.push(Object::Event(self.state.sys.applet_event.clone()));
                r
            }
            // ReceiveMessage
            1 => {
                use std::sync::atomic::Ordering::SeqCst;
                let mut q = self.state.messages.lock().unwrap_or_else(|e| e.into_inner());
                if self.state.sys.exit_requested.load(SeqCst) && !self.state.exit_delivered.swap(true, SeqCst) {
                    q.push_back(MSG_EXIT_REQUEST);
                }
                // Docked or handheld changed (F1 > Graphics).
                let modes = crate::graphics::mode_changes();
                if self.state.modes_told.swap(modes, SeqCst) != modes {
                    q.push_back(MSG_OPERATION_MODE_CHANGED);
                    q.push_back(MSG_PERFORMANCE_MODE_CHANGED);
                }
                let msg = q.pop_front();
                if q.is_empty() {
                    self.state.sys.applet_event.clear();
                }
                match msg {
                    Some(m) => Reply::ok().u32(m),
                    None => Reply::err(NO_MESSAGE),
                }
            }
            // GetOperationMode (0 handheld, 1 console) / GetPerformanceMode
            // (0 normal, 1 boost)
            5 | 6 => Reply::ok().u32(!crate::graphics::handheld() as u32),
            // GetBootMode / GetCurrentFocusState
            8 => Reply::ok().u32(0),
            9 => Reply::ok().u32(FOCUS_IN_FOCUS as u32),
            // GetDefaultDisplayResolution -> (w, h)
            60 if crate::graphics::handheld() => Reply::ok().u32(1280).u32(720),
            60 => Reply::ok().u32(1920).u32(1080),
            // GetDefaultDisplayResolutionChangeEvent / GetAcquiredSleepLockEvent
            61 | 13 => {
                let mut r = Reply::ok();
                r.copy.push(Object::Event(Arc::new(Event::default())));
                r
            }
            // Requests and notifications that need no state.
            10 | 11 | 12 | 20 | 31 | 50 | 51 | 52 | 53 | 54 | 55 | 66 | 67 | 68 => Reply::ok(),
            c => unknown(ctx, "ICommonStateGetter", c),
        }
    }
}

/// An am IStorage (launch parameters, applet input and output).
struct Storage {
    data: Arc<Mutex<Vec<u8>>>,
}

impl Storage {
    fn new(data: Vec<u8>) -> Storage {
        Storage {
            data: Arc::new(Mutex::new(data)),
        }
    }
}

impl Service for Storage {
    fn name(&self) -> &str {
        "am IStorage"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // Open -> IStorageAccessor
            0 => Reply::ok().move_service(Box::new(StorageAccessor { data: self.data.clone() })),
            c => unknown(ctx, "am IStorage", c),
        }
    }
}

struct StorageAccessor {
    data: Arc<Mutex<Vec<u8>>>,
}

impl Service for StorageAccessor {
    fn name(&self) -> &str {
        "am IStorageAccessor"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // GetSize
            0 => Reply::ok().u64(self.data.lock().unwrap_or_else(|e| e.into_inner()).len() as u64),
            // Write(offset, buffer)
            10 => {
                let off = req.arg_u64(0) as usize;
                let Some(b) = req.in_buffer(0) else {
                    return Reply::err(crate::result::INVALID_POINTER);
                };
                let bytes = match ctx.mem.read_vec(b.addr, b.size as usize) {
                    Ok(v) => v,
                    Err(e) => return Reply::err(e),
                };
                let mut d = self.data.lock().unwrap_or_else(|e| e.into_inner());
                if off + bytes.len() > d.len() {
                    return Reply::err(am_err(503));
                }
                d[off..off + bytes.len()].copy_from_slice(&bytes);
                Reply::ok()
            }
            // Read(offset) -> buffer
            11 => {
                let d = self.data.lock().unwrap_or_else(|e| e.into_inner());
                let off = (req.arg_u64(0) as usize).min(d.len());
                let data = d[off..].to_vec();
                drop(d);
                match super::write_out(ctx, req, 0, &data) {
                    Ok(_) => Reply::ok(),
                    Err(e) => Reply::err(e),
                }
            }
            c => unknown(ctx, "am IStorageAccessor", c),
        }
    }
}

/// Sub-interfaces whose commands only toggle settings: setters succeed,
/// the few getters libnx uses return fixed values.
struct Simple {
    name: &'static str,
}

impl Service for Simple {
    fn name(&self) -> &str {
        self.name
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match (self.name, req.cmd) {
            // IWindowController::GetAppletResourceUserId
            ("IWindowController", 1) => Reply::ok().u64(ARUID),
            // IWindowController::AcquireForegroundRights / SetAppletWindowVisibility...
            ("IWindowController", _) => Reply::ok(),
            // ISelfController::GetLibraryAppletLaunchableEvent: always launchable.
            ("ISelfController", 9) => {
                let mut r = Reply::ok();
                r.copy.push(Object::Event(Arc::new(Event::sticky())));
                r
            }
            // ISelfController::GetAccumulatedSuspendedTickChangedEvent
            ("ISelfController", 91) => {
                let mut r = Reply::ok();
                r.copy.push(Object::Event(Arc::new(Event::default())));
                r
            }
            // ISelfController::LockExit / UnlockExit
            ("ISelfController", 1 | 2) => {
                if crate::env_flag!("SWRC_SAVELOG") {
                    eprintln!("[save] {}", if req.cmd == 1 { "exit held back" } else { "exit allowed" });
                }
                Reply::ok()
            }
            // ISelfController::CreateManagedDisplayLayer -> layer id
            ("ISelfController", 40) => Reply::ok().u64(1),
            // ISelfController::CreateManagedDisplaySeparableLayer -> (layer id,
            // recording layer id): newer SDKs (Animal Crossing 3.0.x) make
            // their layer this way, then open layer 1 with vi OpenLayer.
            ("ISelfController", 44) => Reply::ok().u64(1).u64(2),
            // ISelfController::GetAccumulatedSuspendedTickValue
            ("ISelfController", 90) => Reply::ok().u64(0),
            // ISelfController::GetIdleTimeDetectionExtension -> u32 (none).
            // The SDK checks the reply's size: an empty one stopped Donkey
            // Kong Country: Tropical Freeze as its opening cutscene began
            // (CScreenDimmingUtil::DisableScreenDimming).
            ("ISelfController", 63) => Reply::ok().u32(0),
            ("ISelfController", _) => Reply::ok(),
            // IApplicationFunctions::GetDesiredLanguage -> LanguageCode
            // (the system language, or the closest the game has: its
            // control data's languages, as ns does on the console).
            ("IApplicationFunctions", 21) => {
                let system = super::set::system_language();
                let (lang, why) = super::set::desired_language(system, supported_languages());
                // (Xenoblade 3 has no American English: British instead.)
                let lang = crate::quirks::language_instead(ctx.program_id, lang);
                if !LANGUAGE_SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    let region = super::set::region_for(system);
                    let mut line = format!(
                        "[swrc] language: system {system}, region {} ({region}); the game is told {lang}",
                        super::set::region_name(region)
                    );
                    if let Some(why) = why {
                        line += &format!(" ({why})");
                    }
                    ctx.log.push(line);
                }
                Reply::ok().u64(super::set::language_code(lang))
            }
            // IApplicationFunctions::GetDisplayVersion -> char[0x10], the
            // version the game shows (Mario Kart 8 Deluxe on its title
            // screen; it read the reply's header there before).
            ("IApplicationFunctions", 23) => Reply::ok().with_data(&display_version()),
            // IApplicationFunctions::NotifyRunning -> bool
            ("IApplicationFunctions", 40) => Reply::ok().u32(0),
            // IApplicationFunctions::GetPseudoDeviceId -> Uuid
            ("IApplicationFunctions", 50) => Reply::ok().with_data(b"swrc-pseudo-id!!"),
            // IApplicationFunctions::PopLaunchParameter(kind): kind 2 is the
            // user picked at launch; nothing else is queued.
            ("IApplicationFunctions", 1) if req.arg_u32(0) == 2 => {
                let mut p = vec![0u8; 0x88];
                p[..4].copy_from_slice(&0xC794_97CAu32.to_le_bytes());
                p[4] = 1;
                p[8..24].copy_from_slice(&super::sdk::current_user());
                Reply::ok().move_service(Box::new(Storage::new(p)))
            }
            // Kind 1, the user channel: what the program before handed over
            // (ExecuteProgram; SWRC_USER_CHANNEL names the file), once.
            ("IApplicationFunctions", 1) if req.arg_u32(0) == 1 => {
                static TAKEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                match std::env::var_os("SWRC_USER_CHANNEL").and_then(|p| std::fs::read(p).ok()) {
                    Some(d) if !TAKEN.swap(true, std::sync::atomic::Ordering::SeqCst) => Reply::ok().move_service(Box::new(Storage::new(d))),
                    _ => Reply::err(am_err(2)),
                }
            }
            ("IApplicationFunctions", 1) => Reply::err(am_err(2)),
            // IApplicationFunctions::EnsureSaveData(uid) -> required size (0: exists)
            ("IApplicationFunctions", 20) => Reply::ok().u64(0),
            // ExtendSaveData(type, uid, size, journal size) -> required
            // size (0: done) and GetSaveDataSize(type, uid) -> (size,
            // journal size). Saves are host folders with room to grow;
            // Animal Crossing checks the island's size before a new
            // resident moves in.
            ("IApplicationFunctions", 25) => Reply::ok().u64(0),
            // CreateCacheStorage(index, size, journal size) -> (target
            // media, required size): the cache storage is a host folder
            // (fs.rs, cache_<index>), on the system memory, nothing more
            // needed. Tears of the Kingdom makes one at start; answered
            // "none" it asked to erase data, over and over.
            // (Tears of the Kingdom only, for now: other titles keep the
            // unknown-command answer they were tested with.)
            ("IApplicationFunctions", 27) if ctx.program_id & !0xF == crate::quirks::TEARS_OF_THE_KINGDOM => {
                let index = req.arg_u32(0) & 0xFFFF;
                if let Some(root) = super::save_root() {
                    let dir = root.join(format!("{:016x}", ctx.program_id & !0xF)).join(format!("cache_{index}"));
                    if let Err(e) = std::fs::create_dir_all(&dir) {
                        ctx.log.push(format!("[swrc] am: cannot create {}: {e}", dir.display()));
                    }
                }
                Reply::ok().u32(1).u32(0).u64(0)
            }
            // GetCacheStorageMax -> (largest index, largest journal size)
            ("IApplicationFunctions", 29) if ctx.program_id & !0xF == crate::quirks::TEARS_OF_THE_KINGDOM => Reply::ok().u32(16).u32(0).u64(SAVE_DATA_SIZE),

            ("IApplicationFunctions", 26) => Reply::ok().u64(SAVE_DATA_SIZE).u64(SAVE_DATA_SIZE / 4),
            // IApplicationFunctions::GetGpuErrorDetectedSystemEvent (130) and
            // GetFriendInvitationStorageChannelEvent (140): events that never
            // fire here. Animal Crossing waits on 130's at start; answering
            // without a handle left it waiting on handle 0 (svcBreak).
            ("IApplicationFunctions", 130 | 140) => {
                let mut r = Reply::ok();
                r.copy.push(Object::Event(Arc::new(Event::default())));
                r
            }
            // IApplicationFunctions::GetHealthWarningDisappearedSystemEvent
            // (210, newer SDKs): there is no health warning, so it has gone.
            ("IApplicationFunctions", 210) => {
                let mut r = Reply::ok();
                r.copy.push(Object::Event(Arc::new(Event::sticky())));
                r
            }
            ("IApplicationFunctions", 22 | 30 | 31 | 32 | 66 | 67 | 68 | 90 | 100 | 101) => Reply::ok(),
            // QueryApplicationPlayStatistics / ...ByUid(title ids) -> s32
            // count, stats in a buffer: no play records are kept for other
            // titles, so none. An empty reply left the count to whatever
            // followed it: the Picross S games took it as "you played the
            // earlier games" and unlocked their bonus puzzles on a first start.
            // The statistics buffer is zeroed too: with the count alone the
            // games still found "play data" in what was left in it.
            ("IApplicationFunctions", 110 | 111) => {
                let size = req.out_buffer(0).map(|b| b.size as usize).unwrap_or(0);
                if size > 0
                    && let Err(e) = super::write_out(ctx, req, 0, &vec![0u8; size])
                {
                    return Reply::err(e);
                }
                Reply::ok().u32(0)
            }
            // ClearUserChannel / UnpopToUserChannel(IStorage): what a program
            // hands the next one (pushed objects aren't resolved here: the
            // storage made last).
            ("IApplicationFunctions", 121) => {
                USER_CHANNEL.lock().unwrap_or_else(|e| e.into_inner()).clear();
                Reply::ok()
            }
            ("IApplicationFunctions", 122) => {
                let last = RECENT_STORAGES.lock().unwrap_or_else(|e| e.into_inner()).back().cloned();
                if let Some(d) = last {
                    let d = d.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    USER_CHANNEL.lock().unwrap_or_else(|e| e.into_inner()).push(d);
                }
                Reply::ok()
            }
            // ExecuteProgram(kind, value): kind 0 starts the program of this
            // multi-program title with index `value` in place of this one
            // (`swrc run` starts it when this one has stopped).
            ("IApplicationFunctions", 120) => {
                let (kind, value) = (req.arg_u32(0), req.arg_u64(8));
                if kind != 0 {
                    ctx.log.push(format!("[swrc] applet: ExecuteProgram kind {kind} ({value:#x}) is not supported"));
                    return Reply::ok();
                }
                let channel = USER_CHANNEL.lock().unwrap_or_else(|e| e.into_inner()).first().cloned().unwrap_or_default();
                ctx.log.push(format!("[swrc] applet: ExecuteProgram {value} ({} bytes handed over)", channel.len()));
                *NEXT_PROGRAM.lock().unwrap_or_else(|e| e.into_inner()) = Some((value as u32, channel));
                ctx.fatal = Some(format!("ExecuteProgram {value}"));
                Reply::ok()
            }
            // GetPreviousProgramIndex: the program of a multi-program title
            // that ran before this one (ExecuteProgram), or -1 at start.
            ("IApplicationFunctions", 123) => {
                let prev = std::env::var("SWRC_PREVIOUS_PROGRAM").ok().and_then(|v| v.parse::<i32>().ok()).unwrap_or(-1);
                Reply::ok().u32(prev as u32)
            }
            // IAudioController: volumes
            ("IAudioController", 1 | 3) => Reply::ok().with_data(&1.0f32.to_le_bytes()),
            ("IAudioController", _) => Reply::ok(),
            ("IDisplayController" | "IDebugFunctions" | "IProcessWindingController", _) => Reply::ok(),
            (name, c) => unknown(ctx, name, c),
        }
    }
}

// ---------------------------------------------------------------- library applets

/// What GetSaveDataSize reports: more than any game asks for (Animal
/// Crossing's island grows towards 1 GiB as residents move in).
const SAVE_DATA_SIZE: u64 = 4 << 30;

/// Applet ids (AppletId).
const APPLET_CONTROLLER: u32 = 0x0C;
const APPLET_ERROR: u32 = 0x0E;
const APPLET_PLAYER_SELECT: u32 = 0x10;
const APPLET_SWKBD: u32 = 0x11;
const APPLET_MII_EDIT: u32 = 0x12;
/// The web pages: web, shop, offline (HTML in the game), login, wifi.
const APPLET_WEB: [u32; 5] = [0x13, 0x14, 0x17, 0x18, 0x1A];

/// What to tell the player when a page (HTML in the game) can't be shown:
/// the start of the page's path, and the message (menu_ui::message).
static PAGE_NOTICES: Mutex<Vec<(&str, &str)>> = Mutex::new(Vec::new());

/// Web pages can't be shown, so they close at once, as if the player had
/// left them. For the pages starting with `path`, `text` says so in a box
/// the player closes, and the page closes then (quirks.rs). Only for pages
/// listed: some titles open one unasked (Super Smash Bros. Ultimate at its
/// first menu).
pub fn set_page_notice(path: &'static str, text: &'static str) {
    PAGE_NOTICES.lock().unwrap_or_else(|e| e.into_inner()).push((path, text));
}

/// Pages a title starts hidden when it starts and keeps open, to show at
/// once later (Super Mario 3D All-Stars' pause menu): such a page stays open
/// here until the game ends it or brings it forward (the player paused),
/// which closes it as if the player had resumed. Closed at once, the game
/// started it again and again.
static HELD_PAGES: Mutex<Vec<&str>> = Mutex::new(Vec::new());

pub fn set_held_page(path: &'static str) {
    HELD_PAGES.lock().unwrap_or_else(|e| e.into_inner()).push(path);
}

fn held_page(path: &str) -> bool {
    HELD_PAGES.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|p| path.starts_with(p))
}

fn page_notice(path: &str) -> Option<&'static str> {
    let notices = PAGE_NOTICES.lock().unwrap_or_else(|e| e.into_inner());
    notices.iter().find(|a| path.starts_with(a.0)).map(|a| a.1)
}

/// The page the game asks for, from a web applet's arguments: a header (u16
/// count, u32 kind at 4), then that many items (u16 type, u16 size, 4 bytes,
/// the data); type 6 is a local page's path.
fn page_path(args: &[u8]) -> Option<String> {
    let u16_at = |o: usize| Some(u16::from_le_bytes(args.get(o..o + 2)?.try_into().ok()?));
    let mut at = 8;
    for _ in 0..u16_at(0)? {
        let size = u16_at(at + 2)? as usize;
        let data = args.get(at + 8..at + 8 + size)?;
        if u16_at(at)? == 6 {
            let end = data.iter().position(|b| *b == 0).unwrap_or(size);
            return String::from_utf8(data[..end].to_vec()).ok();
        }
        at += 8 + size;
    }
    None
}

/// What the software keyboard answers by default: the name a title asks for.
pub const DEFAULT_KEYBOARD_TEXT: &str = "Player";

static KEYBOARD_TEXT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Sets what the software keyboard answers (the player's chosen name).
pub fn set_keyboard_text(text: &str) {
    *KEYBOARD_TEXT.lock().unwrap() = Some(text.to_string());
}

/// What the software keyboard answers (scripted runs can set it with
/// `SWRC_KEYBOARD_TEXT`, e.g. an arena ID to type).
pub fn keyboard_text() -> String {
    KEYBOARD_TEXT
        .lock()
        .unwrap()
        .clone()
        .or_else(|| crate::envs::var("SWRC_KEYBOARD_TEXT").map(str::to_string))
        .unwrap_or_else(|| DEFAULT_KEYBOARD_TEXT.to_string())
}

// The log says that text was asked for and typed, never the text: logs go
// into problem reports, and it can be a name, a message or a password. The
// game's question is left out too (it can hold a name typed before).
fn keyboard_asks(p: &crate::swkbd::Prompt) -> String {
    format!(
        "[swrc] applet: software keyboard asks for text (up to {} characters, starting with {})",
        p.max_len,
        p.initial.chars().count()
    )
}

fn keyboard_answered(text: Option<&str>) -> String {
    match text {
        Some(t) => format!("[swrc] applet: software keyboard: the player entered {} characters", t.chars().count()),
        None => "[swrc] applet: software keyboard: the player cancelled".into(),
    }
}

/// Storages the game created recently, so the keyboard can read its
/// settings from the one the game pushes in (pushed objects aren't resolved
/// here).
static RECENT_STORAGES: Mutex<VecDeque<Arc<Mutex<Vec<u8>>>>> = Mutex::new(VecDeque::new());

/// The user channel: storages handed to the next program (ExecuteProgram).
static USER_CHANNEL: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
/// The program asked for with ExecuteProgram (index) and what it is handed.
static NEXT_PROGRAM: Mutex<Option<(u32, Vec<u8>)>> = Mutex::new(None);

/// The program of a multi-program title to start now that this one has
/// stopped (ExecuteProgram), with the user channel's data.
pub fn next_program() -> Option<(u32, Vec<u8>)> {
    NEXT_PROGRAM.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The newest transfer-memory storage's contents when created: the
/// keyboard's work buffer, which holds the text to start from.
static WORK_BUFFER: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// The text to start from: in the work buffer at the settings' offset,
/// `length` UTF-16 units (or bytes, for UTF-8). The UTF-8 setting is about the
/// answer: Civilization VII's text is UTF-16 with it set, told by the zero
/// after its first character.
fn initial_text(config: &[u8], work: &[u8]) -> String {
    let u32_at = |o: usize| u32::from_le_bytes(config[o..o + 4].try_into().unwrap()) as usize;
    let (off, len) = (u32_at(0x3C0), u32_at(0x3C4));
    if len == 0 {
        return String::new();
    }
    if config[0x3BD] != 0 && (len == 1 || work.get(off + 1) != Some(&0)) {
        let Some(b) = work.get(off..off + len) else { return String::new() };
        return String::from_utf8_lossy(b).trim_end_matches('\0').to_string();
    }
    let Some(b) = work.get(off..off + 2 * len) else { return String::new() };
    let units: Vec<u16> = b.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|u| *u != 0).collect();
    String::from_utf16_lossy(&units)
}

/// The newest storage that looks like keyboard settings (SwkbdConfig).
fn keyboard_config() -> Option<Vec<u8>> {
    let recent = RECENT_STORAGES.lock().unwrap_or_else(|e| e.into_inner());
    recent.iter().rev().find_map(|d| {
        let d = d.lock().unwrap_or_else(|e| e.into_inner());
        ((0x3D4..=0x600).contains(&d.len()) && d.iter().any(|b| *b != 0)).then(|| d.clone())
    })
}

/// The mode of the newest Mii editor input pushed (AppletInput: 0x100
/// bytes, version 3 or 4, then the mode).
fn mii_edit_mode() -> Option<u32> {
    let recent = RECENT_STORAGES.lock().unwrap_or_else(|e| e.into_inner());
    recent.iter().rev().find_map(|d| {
        let d = d.lock().unwrap_or_else(|e| e.into_inner());
        let w = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
        (d.len() == 0x100 && matches!(w(0), 3 | 4)).then(|| w(4))
    })
}

/// Reads the keyboard settings (SwkbdConfigCommon) the game pushed in.
fn keyboard_prompt(data: &[u8]) -> crate::swkbd::Prompt {
    let u32_at = |o: usize| u32::from_le_bytes(data[o..o + 4].try_into().unwrap());
    let utf16 = |o: usize, n: usize| {
        let units: Vec<u16> = data[o..o + 2 * n]
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|u| *u != 0)
            .collect();
        String::from_utf16_lossy(&units)
    };
    let disabled = u32_at(0x1C);
    let max = match u32_at(0x3AC) as usize {
        0 => 500,
        n => n.min(500),
    };
    crate::swkbd::Prompt {
        header: utf16(0x24, 65),
        sub: utf16(0xA6, 129),
        guide: utf16(0x1A8, 257),
        initial: initial_text(data, &WORK_BUFFER.lock().unwrap_or_else(|e| e.into_inner())),
        min_len: (u32_at(0x3B0) as usize).min(max),
        max_len: max,
        password: u32_at(0x3B4) != 0,
        numeric: u32_at(0) == 1,
        no_space: disabled & 2 != 0,
        no_digits: disabled & 0x40 != 0,
    }
}

/// SwkbdResult: u32 result (0 = OK, 1 = cancelled), then the text (UTF-8
/// if the settings ask for it, else UTF-16).
fn keyboard_result(text: Option<&str>, utf8: bool) -> Vec<u8> {
    let mut out = vec![0u8; 0x7D8];
    match text {
        None => out[0] = 1,
        Some(t) if utf8 => {
            let b = t.as_bytes();
            let n = b.len().min(0x7D8 - 5);
            out[4..4 + n].copy_from_slice(&b[..n]);
        }
        Some(t) => {
            for (i, u) in t.encode_utf16().take((0x7D8 - 6) / 2).enumerate() {
                out[4 + 2 * i..6 + 2 * i].copy_from_slice(&u.to_le_bytes());
            }
        }
    }
    out
}

/// What the controller applet was asked (the arguments pushed in: the
/// private arguments, recognised by their size word, then the
/// ControllerSupportArg created after them).
fn controller_request() -> Option<crate::party::Request> {
    let recent = RECENT_STORAGES.lock().unwrap_or_else(|e| e.into_inner());
    let data: Vec<Vec<u8>> = recent.iter().map(|d| d.lock().unwrap_or_else(|e| e.into_inner()).clone()).collect();
    let i = data.iter().rposition(|d| d.len() == 0x14 && d[..4] == [0x14, 0, 0, 0])?;
    crate::party::parse(&data[i], data.get(i + 1)?)
}

/// The controller a single player chose: No1, or the handheld controls when
/// the game takes nothing else.
fn selected_npad() -> u32 {
    use crate::input::{STYLE_FULL_KEY, STYLE_JOY_DUAL};
    match crate::input::npad_config().style_set {
        Some(s) if s & (STYLE_FULL_KEY | STYLE_JOY_DUAL) == 0 => 0x20,
        _ => 0,
    }
}

/// Creates library applets (keyboard, user selector, error viewer...). They
/// are built in: the keyboard asks the player in the game window, the
/// others finish as soon as they start, with a fixed answer.
struct LibraryAppletCreator;

impl Service for LibraryAppletCreator {
    fn name(&self) -> &str {
        "ILibraryAppletCreator"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // CreateLibraryApplet(applet id, mode), and the newer form
            // (3) with more arguments after them (the controller screen
            // of SDK 20's nn::hid::ShowControllerSupport).
            0 | 3 => {
                let id = req.arg_u32(0);
                if req.cmd == 3 {
                    ctx.log.push(format!(
                        "[swrc] applet: CreateLibraryApplet (3) args {:02x?}",
                        &req.args[..req.args.len().min(32)]
                    ));
                }
                ctx.log.push(format!("[swrc] applet: library applet 0x{id:x} (built in, mode {})", req.arg_u32(4)));
                let mut applet = LibraryApplet::new(id);
                if id == APPLET_SWKBD && inline_keyboard::wanted(req.arg_u32(4)) {
                    applet.inline = Some(inline_keyboard::Session::new());
                }
                Reply::ok().move_service(Box::new(applet))
            }
            // TerminateAllLibraryApplets / AreAnyLibraryAppletsLeft
            1 => Reply::ok(),
            2 => Reply::ok().u32(0),
            // CreateStorage(size) / CreateTransferMemoryStorage / CreateHandleStorage
            10..=12 => {
                let size = if req.cmd == 10 { req.arg_u64(0) } else { req.arg_u64(8) };
                // A transfer-memory storage starts with what the game wrote
                // there (the keyboard's work buffer and its text).
                let mut data = vec![0; size.min(64 << 20) as usize];
                if req.cmd == 11
                    && let Some(&(addr, tsize)) = ctx.transfer_memory.first()
                {
                    let n = data.len().min(tsize as usize);
                    if let Ok(v) = ctx.mem.read_vec(addr, n) {
                        data[..n].copy_from_slice(&v);
                        ctx.log.push(format!("[swrc] applet: transfer-memory storage of 0x{n:x} bytes from 0x{addr:x}"));
                        *WORK_BUFFER.lock().unwrap_or_else(|e| e.into_inner()) = v;
                    }
                }
                let storage = Storage::new(data);
                let mut recent = RECENT_STORAGES.lock().unwrap_or_else(|e| e.into_inner());
                recent.push_back(storage.data.clone());
                if recent.len() > 8 {
                    recent.pop_front();
                }
                drop(recent);
                Reply::ok().move_service(Box::new(storage))
            }
            c => unknown(ctx, "ILibraryAppletCreator", c),
        }
    }
}

struct LibraryApplet {
    id: u32,
    finished: Arc<Event>,
    out: Arc<Event>,
    /// Shared with the keyboard's answer, which comes from the window.
    output: Arc<Mutex<VecDeque<Vec<u8>>>>,
    started: bool,
    /// The keyboard in its inline form, which runs beside the game.
    inline: Option<inline_keyboard::Session>,
    /// A held page (`set_held_page`) that is open.
    held: bool,
}

impl LibraryApplet {
    fn new(id: u32) -> Self {
        LibraryApplet {
            id,
            finished: Arc::new(Event::default()),
            out: Arc::new(Event::default()),
            output: Arc::new(Mutex::new(VecDeque::new())),
            started: false,
            inline: None,
            held: false,
        }
    }

    /// The applet's answer.
    fn answer(&self) -> Vec<u8> {
        match self.id {
            // SwkbdResult: u32 result (0 = OK) and the text in UTF-16.
            APPLET_SWKBD => keyboard_result(Some(&keyboard_text()), keyboard_config().is_some_and(|c| c[0x3BD] != 0)),
            // PlayerSelect: u64 result (0 = OK) and the chosen user.
            APPLET_PLAYER_SELECT => {
                let mut out = vec![0u8; 0x18];
                out[8..24].copy_from_slice(&super::sdk::current_user());
                out
            }
            APPLET_ERROR => Vec::new(),
            // The Mii editor (MiiEdit; AppletInput 0x100 bytes: version,
            // mode). There is no editor: where the database holds the
            // player's Mii (services::mii), "add a Mii" answers with it, at
            // index 0; making or editing one (modes 4 and 5) gives it back
            // (AppletOutputForCharInfoEditing). Else: cancelled.
            APPLET_MII_EDIT => {
                let mode = mii_edit_mode();
                let mine = super::mii::profile_mii();
                if matches!(mode, Some(4 | 5)) {
                    let mut out = vec![0u8; 0x80];
                    if mine {
                        out[4..0x5c].copy_from_slice(&super::mii::profile_char_info());
                    } else {
                        out[0] = 1;
                    }
                    out
                } else {
                    let mut out = vec![0u8; 0x20];
                    out[0] = (!mine) as u8;
                    out
                }
            }
            // A web page closed at once: WebCommonReturnValue (exit reason
            // 0, the end button; last URL 0x1000 bytes; its size), as
            // nn::web's JoinAndFinishLibraryApplet expects (Super Smash
            // Bros. Ultimate shows an offline page at its first menu).
            id if APPLET_WEB.contains(&id) => vec![0u8; 0x1010],
            // Without a window to ask in: the controllers connected are the
            // players (as many as the game takes).
            APPLET_CONTROLLER => {
                let req = controller_request().unwrap_or_default();
                let n = crate::input::CONNECTED_PLAYERS.load(std::sync::atomic::Ordering::Relaxed);
                let n = if req.single { 1 } else { (n as u8).clamp(req.min, req.max) };
                crate::input::applet_answered(Some(n), req.single, selected_npad());
                crate::party::result(Some(n), selected_npad())
            }
            _ => vec![0u8; 0x10],
        }
    }
}

impl Service for LibraryApplet {
    fn name(&self) -> &str {
        "ILibraryAppletAccessor"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        let event = |e: &Arc<Event>| {
            let mut r = Reply::ok();
            r.copy.push(Object::Event(e.clone()));
            r
        };
        if let Some(k) = &self.inline {
            match req.cmd {
                // IsCompleted: once the game has ended it.
                1 => return Reply::ok().u32(self.finished.is_signaled() as u32),
                // Start: it runs until the game ends it.
                10 => {
                    self.started = true;
                    ctx.log.push("[swrc] applet: inline keyboard started".to_string());
                    return Reply::ok();
                }
                // PushInteractiveInData: a request, in the storage the game
                // made for it just before.
                103 => {
                    let last = RECENT_STORAGES.lock().unwrap_or_else(|e| e.into_inner()).back().cloned();
                    if let Some(d) = last {
                        let d = d.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        if crate::envs::var("SWRC_INLINE_LOG").is_some() {
                            eprintln!("[swrc] inline keyboard request: {} bytes {:02x?}", d.len(), &d[..d.len().min(0x70)]);
                        }
                        if k.push(&d) {
                            self.finished.signal();
                        }
                    }
                    return Reply::ok();
                }
                // PopInteractiveOutData / GetPopInteractiveOutDataEvent
                104 => {
                    return match k.pop() {
                        Some(d) => Reply::ok().move_service(Box::new(Storage::new(d))),
                        None => Reply::err(am_err(2)),
                    };
                }
                106 => return event(&k.out),
                // RequestExit / Terminate
                20 | 25 => {
                    crate::swkbd::withdraw();
                    self.finished.signal();
                    return Reply::ok();
                }
                // GetIndirectLayerConsumerHandle: for its picture (vi).
                160 => return Reply::ok().u64(1),
                _ => {}
            }
        }
        match req.cmd {
            // GetAppletStateChangedEvent / IsCompleted
            0 => event(&self.finished),
            1 => Reply::ok().u32(self.started as u32),
            // Start: the keyboard asks the player (the game waits on the
            // state-changed event meanwhile); the others finish at once.
            10 => {
                self.started = true;
                // The error viewer (0xE): log what it was asked to show.
                if self.id == 0xE
                    && let Some(d) = RECENT_STORAGES.lock().unwrap_or_else(|e| e.into_inner()).back()
                {
                    let d = d.lock().unwrap_or_else(|e| e.into_inner());
                    ctx.log.push(format!("[swrc] applet: error viewer asked to show {:02x?}", &d[..d.len().min(0x30)]));
                }
                if APPLET_WEB.contains(&self.id) {
                    // The arguments pushed last: 0x2000 bytes.
                    let recent = RECENT_STORAGES.lock().unwrap_or_else(|e| e.into_inner());
                    let args = recent.back().map(|d| d.lock().unwrap_or_else(|e| e.into_inner()).clone());
                    drop(recent);
                    if let Some(page) = args.filter(|a| a.len() == 0x2000).and_then(|a| page_path(&a)) {
                        if held_page(&page) {
                            ctx.log.push(format!("[swrc] applet: the page \"{page}\" is held open, hidden"));
                            self.held = true;
                            return Reply::ok();
                        }
                        ctx.log.push(format!("[swrc] applet: the page \"{page}\" can't be shown: closed"));
                        // A page listed in quirks.rs: the player is told, in
                        // a box over the game, and the page closes when they
                        // close it (as if they had left it), so the game
                        // doesn't seem to ignore the choice that opened it.
                        if let Some(text) = page_notice(&page) {
                            let (output, out, finished) = (self.output.clone(), self.out.clone(), self.finished.clone());
                            let closed = Box::new(move || {
                                output.lock().unwrap_or_else(|e| e.into_inner()).push_back(vec![0u8; 0x1010]);
                                out.signal();
                                finished.signal();
                            });
                            if crate::menu_ui::message(text, closed).is_ok() {
                                return Reply::ok();
                            }
                        }
                    }
                }
                if self.id == APPLET_SWKBD
                    && let Some(config) = keyboard_config()
                {
                    let prompt = keyboard_prompt(&config);
                    let utf8 = config[0x3BD] != 0;
                    let (output, out, finished) = (self.output.clone(), self.out.clone(), self.finished.clone());
                    ctx.log.push(keyboard_asks(&prompt));
                    let reply = Box::new(move |text: Option<String>| {
                        eprintln!("{}", keyboard_answered(text.as_deref()));
                        output
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push_back(keyboard_result(text.as_deref(), utf8));
                        out.signal();
                        finished.signal();
                    });
                    if crate::swkbd::ask(prompt, reply).is_ok() {
                        return Reply::ok();
                    }
                }
                // Controllers: the players join in the window.
                if self.id == APPLET_CONTROLLER
                    && let Some(req) = controller_request()
                {
                    ctx.log.push(format!(
                        "[swrc] applet: controllers: the game asks for {}-{} players{}",
                        req.min,
                        req.max,
                        if req.single { " (one, choosing a controller)" } else { "" }
                    ));
                    if !req.single {
                        let (output, out, finished) = (self.output.clone(), self.out.clone(), self.finished.clone());
                        let reply = Box::new(move |players: Option<u8>| {
                            match players {
                                Some(n) => eprintln!("[swrc] applet: controllers: {n} players joined"),
                                None => eprintln!("[swrc] applet: controllers: cancelled"),
                            }
                            crate::input::applet_answered(players, false, 0);
                            output.lock().unwrap_or_else(|e| e.into_inner()).push_back(crate::party::result(players, 0));
                            out.signal();
                            finished.signal();
                        });
                        if crate::party::ask(req, reply).is_ok() {
                            return Reply::ok();
                        }
                    }
                }
                let a = self.answer();
                if !a.is_empty() {
                    self.output.lock().unwrap_or_else(|e| e.into_inner()).push_back(a);
                }
                if self.id == APPLET_SWKBD {
                    ctx.log.push(format!("[swrc] applet: software keyboard answers by itself ({} characters)", keyboard_text().chars().count()));
                }
                if self.id == APPLET_MII_EDIT {
                    ctx.log.push(format!(
                        "[swrc] applet: Mii editor, mode {:?}: {}",
                        mii_edit_mode(),
                        if super::mii::profile_mii() { "the player's Mii" } else { "cancelled (no Mii)" }
                    ));
                }
                self.out.signal();
                self.finished.signal();
                Reply::ok()
            }
            // RequestExit / Terminate, and RequestForAppletToGetForeground:
            // a held page closes (as if the player had left it).
            20 | 25 | 150 if self.held => {
                self.held = false;
                ctx.log.push(format!("[swrc] applet: held page closed (command {})", req.cmd));
                self.output.lock().unwrap_or_else(|e| e.into_inner()).push_back(vec![0u8; 0x1010]);
                self.out.signal();
                self.finished.signal();
                Reply::ok()
            }
            // RequestExit / Terminate / GetResult
            20 | 25 | 30 => Reply::ok(),
            // Settings and input the built-in applets do not need.
            50 | 60 | 100 | 102 | 103 | 150 => Reply::ok(),
            // PopOutData -> IStorage
            101 => {
                let mut output = self.output.lock().unwrap_or_else(|e| e.into_inner());
                match output.pop_front() {
                    Some(d) => {
                        if output.is_empty() {
                            self.out.clear();
                        }
                        Reply::ok().move_service(Box::new(Storage::new(d)))
                    }
                    None => Reply::err(am_err(2)),
                }
            }
            // PopInteractiveOutData: nothing
            104 => Reply::err(am_err(2)),
            // GetPopOutDataEvent / GetPopInteractiveOutDataEvent
            105 => event(&self.out),
            106 => event(&Arc::new(Event::default())),
            // NeedsToExitProcess
            110 => Reply::ok().u32(0),
            // GetLibraryAppletInfo -> (applet id, mode)
            120 => Reply::ok().u32(self.id).u32(0),
            c => unknown(ctx, "ILibraryAppletAccessor", c),
        }
    }
}

#[cfg(test)]
mod page_tests {
    use super::*;

    #[test]
    fn finds_the_page() {
        // Two items: a flag (type 0x1E) and the path (type 6, padded).
        let mut a = vec![0u8; 0x2000];
        a[..8].copy_from_slice(&[2, 0, 0, 0, 3, 0, 0, 0]);
        a[8..17].copy_from_slice(&[0x1E, 0, 1, 0, 0, 0, 0, 0, 1]);
        a[17..21].copy_from_slice(&[6, 0, 0, 0x0C]);
        a[25..41].copy_from_slice(b"a.htdocs/i.html\0");
        assert_eq!(page_path(&a).as_deref(), Some("a.htdocs/i.html"));
        a[0] = 1;
        assert_eq!(page_path(&a), None);
        assert_eq!(page_path(&a[..10]), None);
        set_page_notice("a.htdocs/", "text");
        assert_eq!(page_notice("a.htdocs/i.html"), Some("text"));
        assert_eq!(page_notice("b.htdocs/i.html"), None);
    }
}

#[cfg(test)]
mod keyboard_tests {
    use super::*;

    #[test]
    fn the_log_has_lengths_not_text() {
        let p = crate::swkbd::Prompt { header: "Sam's town?".into(), initial: "Eevee".into(), max_len: 12, ..Default::default() };
        assert_eq!(keyboard_asks(&p), "[swrc] applet: software keyboard asks for text (up to 12 characters, starting with 5)");
        assert_eq!(keyboard_answered(Some("Bébé")), "[swrc] applet: software keyboard: the player entered 4 characters");
        assert!(keyboard_answered(None).ends_with("cancelled"));
    }

    #[test]
    fn reads_keyboard_settings_and_answers() {
        let mut c = vec![0u8; 0x3E0];
        for (i, u) in "Nickname?".encode_utf16().enumerate() {
            c[0x24 + 2 * i..0x26 + 2 * i].copy_from_slice(&u.to_le_bytes());
        }
        c[0x3AC] = 12;
        c[0x3B0] = 1;
        // Initial text "Eevee" at 0x10 in the work buffer.
        c[0x3C0] = 0x10;
        c[0x3C4] = 5;
        let mut work = vec![0u8; 0x40];
        for (i, u) in "Eevee".encode_utf16().enumerate() {
            work[0x10 + 2 * i..0x12 + 2 * i].copy_from_slice(&u.to_le_bytes());
        }
        assert_eq!(initial_text(&c, &work), "Eevee");
        // UTF-8 answers: the text is UTF-8 too, or still UTF-16.
        let mut utf8 = c.clone();
        utf8[0x3BD] = 1;
        assert_eq!(initial_text(&utf8, &work), "Eevee");
        assert_eq!(initial_text(&utf8, &[vec![0u8; 0x10], b"Eevee".to_vec()].concat()), "Eevee");
        let p = keyboard_prompt(&c);
        assert_eq!((p.header.as_str(), p.max_len, p.min_len, p.numeric), ("Nickname?", 12, 1, false));
        let r = keyboard_result(Some("Bé"), false);
        assert_eq!(&r[..10], &[0, 0, 0, 0, b'B', 0, 0xE9, 0, 0, 0]);
        assert_eq!(keyboard_result(None, false)[0], 1);
        assert_eq!(&keyboard_result(Some("Bé"), true)[4..8], &[b'B', 0xC3, 0xA9, 0]);
    }
}

/// The game's display version (its control.nacp at 0x3060, in the control
/// folder beside the RomFS image, as `swrc extract` writes it).
// Set again when the kernel gets its real config (the first registry is a
// default one, with no RomFS).
static DISPLAY_VERSION: std::sync::Mutex<[u8; 16]> = std::sync::Mutex::new([0; 16]);

pub fn set_display_version(romfs: Option<&std::path::Path>) {
    let nacp = romfs.and_then(|r| std::fs::read(r.parent()?.join("control").join("control.nacp")).ok());
    let mut v = [0u8; 16];
    if let Some(src) = nacp.as_ref().and_then(|d| d.get(0x3060..0x3070)) {
        v.copy_from_slice(src);
    }
    *DISPLAY_VERSION.lock().unwrap_or_else(|e| e.into_inner()) = v;
    // Its languages too (SupportedLanguageFlag at 0x302C; 0 when unknown:
    // GetDesiredLanguage then tells it the system language as it is).
    let flags = nacp.as_deref().map_or(0, swrc_profiles::language::nacp_flags);
    SUPPORTED_LANGUAGES.store(flags, std::sync::atomic::Ordering::Relaxed);
}

/// The game's supported-language flags (control.nacp), set_display_version.
static SUPPORTED_LANGUAGES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The language the game was told, logged once.
static LANGUAGE_SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn supported_languages() -> u32 {
    SUPPORTED_LANGUAGES.load(std::sync::atomic::Ordering::Relaxed)
}

fn display_version() -> [u8; 16] {
    *DISPLAY_VERSION.lock().unwrap_or_else(|e| e.into_inner())
}
