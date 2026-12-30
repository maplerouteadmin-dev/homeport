//! HLE services. Each session object implements [`Service`]; `sm:` looks names
//! up in the [`Registry`] and hands out new sessions.

pub mod apm;
pub mod applet;
pub mod audout;
pub mod audren;
pub mod audren_engine;
pub mod audren_effects;
pub mod bsd;
pub mod fs;
pub mod hid;
pub mod hwopus;
pub mod ro;
pub mod ldn;
pub mod inline_keyboard;
pub mod mii;
pub mod ocw;
pub mod online;
pub mod nvdrv;
pub mod sdk;
pub mod set;
pub mod ssl;
pub mod sm;
pub mod time;
pub mod vi;

use crate::ipc::{Request, Response};
use crate::kernel::Object;
use crate::memory::GuestMemory;
use crate::result;
use std::collections::BTreeMap;

/// What a command handler can touch.
pub struct Ctx<'a> {
    pub mem: &'a mut GuestMemory,
    pub registry: &'a Registry,
    pub log: &'a mut Vec<String>,
    pub lenient: bool,
    pub hos_version: u32,
    /// `--trace`: services may log extra detail (e.g. nvdrv ioctls).
    pub trace: bool,
    /// `--trace-gpu`: log GPU draws and shader programs.
    pub trace_gpu: bool,
    /// The running program's ID (from its NPDM; 0 for homebrew).
    pub program_id: u64,
    /// Set by a handler to stop the process with this message (fatal:u).
    pub fatal: Option<String>,
    /// Transfer memory the request copies in: (guest address, size), in
    /// the order of its copied handles.
    pub transfer_memory: Vec<(u64, u64)>,
}

/// A command reply. New objects are turned into handles (or domain objects) by
/// the dispatcher.
#[derive(Default)]
pub struct Reply {
    pub result: u32,
    pub data: Vec<u8>,
    pub copy: Vec<Object>,
    pub moves: Vec<Object>,
    /// Set when the command has to wait (a socket receive, an ldn scan): the
    /// rest of this reply is ignored and the caller's guest thread blocks in
    /// [`Blocking::wait`] with the kernel lock released, then gets
    /// [`Blocking::finish`]'s reply. Other threads keep running meanwhile,
    /// on this session too.
    pub blocking: Option<Blocking>,
}

/// What a waiting command returns when it is done waiting.
pub type Waited = Box<dyn std::any::Any + Send>;

/// [`Blocking::wait`]: gets the process's exit flag.
pub type WaitFn = Box<dyn FnOnce(&std::sync::atomic::AtomicBool) -> Waited + Send>;
/// [`Blocking::finish`].
pub type FinishFn = Box<dyn FnOnce(&mut Ctx, Waited, &Request) -> Reply + Send>;

/// The two halves of a command that waits (see [`Reply::blocking`]).
pub struct Blocking {
    /// Runs on the calling guest thread with the kernel lock and the
    /// emulated core released. It must not touch guest memory, and must
    /// return promptly (every 50 ms at most) once `exit` is set.
    pub wait: WaitFn,
    /// Runs with the lock held again: writes output buffers and builds the
    /// reply from what `wait` returned. It must not block itself.
    pub finish: FinishFn,
}

impl Reply {
    pub fn ok() -> Self {
        Self::default()
    }
    pub fn err(result: u32) -> Self {
        Reply { result, ..Self::default() }
    }
    pub fn with_data(mut self, d: &[u8]) -> Self {
        self.data.extend_from_slice(d);
        self
    }
    pub fn u32(self, v: u32) -> Self {
        self.with_data(&v.to_le_bytes())
    }
    pub fn u64(self, v: u64) -> Self {
        self.with_data(&v.to_le_bytes())
    }
    /// A reply that waits: see [`Reply::blocking`].
    pub fn block<T: Send + 'static>(
        wait: impl FnOnce(&std::sync::atomic::AtomicBool) -> T + Send + 'static,
        finish: impl FnOnce(&mut Ctx, T, &Request) -> Reply + Send + 'static,
    ) -> Self {
        Reply {
            blocking: Some(Blocking {
                wait: Box::new(move |exit| Box::new(wait(exit)) as Waited),
                finish: Box::new(move |ctx, v, req| match v.downcast::<T>() {
                    Ok(v) => finish(ctx, *v, req),
                    Err(_) => Reply::err(result::INVALID_STATE),
                }),
            }),
            ..Self::default()
        }
    }
    pub fn move_service(mut self, s: Box<dyn Service>) -> Self {
        self.moves.push(Object::Session(crate::kernel::Session::Single(s)));
        self
    }
}

pub trait Service: Send {
    fn name(&self) -> &str;
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply;
}

/// Reply for a command a service does not know.
pub fn unknown(ctx: &mut Ctx, service: &str, cmd: u32) -> Reply {
    if ctx.lenient {
        ctx.log.push(format!("[swrc] {service}: stubbed unknown command {cmd}"));
        Reply::ok()
    } else {
        ctx.log.push(format!("[swrc] {service}: unimplemented command {cmd}"));
        Reply::err(result::SF_UNKNOWN_COMMAND)
    }
}

/// Fallback for services that exist on hardware but are not emulated yet
/// (only handed out in lenient mode).
pub struct Stub(pub String);
impl Service for Stub {
    fn name(&self) -> &str {
        &self.0
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        let name = self.0.clone();
        unknown(ctx, &name, req.cmd)
    }
}

pub type Factory = Box<dyn Fn() -> Box<dyn Service> + Send + Sync>;

/// Host-side settings that services need.
#[derive(Clone, Debug)]
pub struct HostConfig {
    /// Host folder presented to the guest as the SD card (`sdmc:/`).
    pub sdmc_root: std::path::PathBuf,
    /// Host files shown read-only at guest SD paths, e.g. the program's own
    /// NRO at its argv[0] path so libnx can mount the embedded RomFS.
    pub sd_overlays: Vec<(String, std::path::PathBuf)>,
    /// Folder for save data (`<folder>/<program id>/<user or kind>`).
    pub save_root: std::path::PathBuf,
    /// The program's RomFS image, served by OpenDataStorageByCurrentProcess.
    pub romfs: Option<std::path::PathBuf>,
    /// Mod folders laid over the RomFS (each laid out like it; later ones
    /// win). Empty: the image as it is.
    pub mods: Vec<std::path::PathBuf>,
    /// Folder with the system shared fonts (.bfttf) dumped from a console.
    pub shared_fonts: Option<std::path::PathBuf>,
}

impl Default for HostConfig {
    fn default() -> Self {
        HostConfig {
            sdmc_root: std::path::PathBuf::from("sdmc"),
            sd_overlays: Vec::new(),
            save_root: std::path::PathBuf::from("save"),
            romfs: None,
            mods: Vec::new(),
            shared_fonts: None,
        }
    }
}

/// Process-wide state shared by services and the host (display, GPU memory,
/// applet messages).
pub struct System {
    pub nv: std::sync::Mutex<nvdrv::NvState>,
    pub display: crate::display::Display,
    /// The applet message event (shared by every application proxy).
    pub applet_event: std::sync::Arc<crate::kernel::Event>,
    /// Set by the host (window closed); delivered as an ExitRequest message.
    pub exit_requested: std::sync::atomic::AtomicBool,
    /// Controller state from the host (window keyboard, tests).
    pub input: crate::input::InputState,
    /// The hid shared memory, once the guest has created it.
    pub hid_shmem: std::sync::Mutex<Option<std::sync::Arc<std::sync::Mutex<crate::kernel::SharedMemory>>>>,
    pub hid_writer: std::sync::Mutex<crate::input::HidWriter>,
    /// Where audio goes (device, null sink, capture); set by the host.
    pub audio_sink_mode: std::sync::Mutex<crate::audio::Sink>,
    /// The most recently opened audio output (for tests and the host).
    pub audio_out: std::sync::Mutex<Option<std::sync::Arc<crate::audio::AudioOut>>>,
    /// Every output opened while capturing (--capture-audio: a game may play
    /// through audout and the audio renderer both); see `keep_output`.
    pub audio_outs: std::sync::Mutex<Vec<std::sync::Arc<crate::audio::AudioOut>>>,
    /// Local wireless play (`ldn:u`, `bsd`): settings and the session.
    pub net: std::sync::Arc<crate::net::Net>,
    /// The clocks of `time:u` and the like (caught up after a sleep).
    pub clock: std::sync::OnceLock<std::sync::Arc<time::Clock>>,
}

impl System {
    pub fn new() -> Self {
        Self::with_net(crate::net::Net::new(crate::net::NetSettings::from_env(), None, Vec::new()))
    }

    pub fn with_net(net: std::sync::Arc<crate::net::Net>) -> Self {
        System {
            net,
            clock: Default::default(),
            nv: Default::default(),
            display: crate::display::Display::new(),
            applet_event: std::sync::Arc::new(crate::kernel::Event::default()),
            exit_requested: Default::default(),
            input: Default::default(),
            hid_shmem: Default::default(),
            hid_writer: Default::default(),
            audio_sink_mode: std::sync::Mutex::new(crate::audio::Sink::Device),
            audio_out: Default::default(),
            audio_outs: Default::default(),
        }
    }

    /// The captured samples of the output that played the most (the game's
    /// main output: Animal Crossing opens audout for two seconds and plays
    /// everything else through the audio renderer).
    pub fn captured_audio(&self) -> Vec<i16> {
        self.captured_outputs().into_iter().next().unwrap_or_default()
    }

    /// Every output's captured samples, the one that played the most first
    /// (Animal Crossing's movie sound plays through audout, beside the
    /// renderer's output).
    pub fn captured_outputs(&self) -> Vec<Vec<i16>> {
        let outs = self.audio_outs.lock().unwrap_or_else(|e| e.into_inner());
        let mut all: Vec<Vec<i16>> = outs.iter().map(|o| o.captured()).filter(|c| !c.is_empty()).collect();
        all.sort_by_key(|c| std::cmp::Reverse(c.len()));
        all
    }
    /// Remembers an output for `captured_outputs`, when capturing. Otherwise
    /// it isn't kept: kept, an output outlived the renderer or audout that
    /// opened it, and so did its thread (a 10 ms loop on a high-resolution
    /// timer, or a device stream). Pikmin 4 opens audio outputs again and
    /// again: three minutes in, some 3,000 such threads ran (headless, the
    /// null sink), one processor spent close to half its time in DPCs and
    /// interrupts, and longer sessions ended in a blue screen
    /// (DPC_WATCHDOG_VIOLATION, 0x133) three times.
    pub fn keep_output(&self, out: &std::sync::Arc<crate::audio::AudioOut>) {
        if self.audio_sink() == crate::audio::Sink::Capture {
            self.audio_outs.lock().unwrap_or_else(|e| e.into_inner()).push(out.clone());
        }
    }
    pub fn audio_sink(&self) -> crate::audio::Sink {
        *self.audio_sink_mode.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn set_audio_sink(&self, sink: crate::audio::Sink) {
        *self.audio_sink_mode.lock().unwrap_or_else(|e| e.into_inner()) = sink;
    }
    /// Where the hid shared memory is mapped in the guest, once it is.
    pub fn hid_shmem_base(&self) -> Option<u64> {
        match self.hid_shmem.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(shm) => shm.lock().unwrap_or_else(|e| e.into_inner()).mapped_at,
            None => None,
        }
    }
    /// Writes the current controller state into the guest's hid shared memory
    /// (after every system call; the clocks catch up here too).
    pub fn update_input(&self, mem: &mut crate::memory::GuestMemory) {
        if let Some(c) = self.clock.get() {
            c.catch_up(mem);
        }
        let addr = match self.hid_shmem.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(shm) => shm.lock().unwrap_or_else(|e| e.into_inner()).mapped_at,
            None => None,
        };
        if let Some(addr) = addr {
            self.hid_writer.lock().unwrap_or_else(|e| e.into_inner()).update(mem, addr, &self.input);
        }
    }
    /// Asks the guest to exit (as the HOME menu "close" would).
    pub fn request_exit(&self) {
        self.exit_requested.store(true, std::sync::atomic::Ordering::SeqCst);
        self.applet_event.signal();
    }
}

impl Default for System {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Registry {
    factories: BTreeMap<String, Factory>,
    pub system: std::sync::Arc<System>,
}

impl Registry {
    pub fn empty() -> Self {
        Registry {
            factories: BTreeMap::new(),
            system: std::sync::Arc::new(System::new()),
        }
    }
    pub fn with_defaults(cfg: &HostConfig) -> Self {
        applet::set_display_version(cfg.romfs.as_deref());
        let dlc = dlc_files(cfg.romfs.as_deref());
        let net = crate::net::Net::new(
            crate::net::NetSettings::from_env(),
            crate::net::title_version(cfg.romfs.as_deref()),
            dlc.iter().map(|(id, _)| *id).collect(),
        );
        let mut r = Registry {
            factories: BTreeMap::new(),
            system: std::sync::Arc::new(System::with_net(net)),
        };
        r.register("set:sys", || Box::new(set::SetSys));
        r.register("set", || Box::new(set::Set));
        let clock = std::sync::Arc::new(time::Clock::with_fonts(cfg.shared_fonts.as_deref()));
        clock.watch();
        let _ = r.system.clock.set(clock.clone());
        for name in ["time:u", "time:a", "time:s"] {
            let clock = clock.clone();
            r.register(name, move || Box::new(time::StaticService::new(name, clock.clone())));
        }
        let root = cfg.sdmc_root.clone();
        let overlays: fs::Overlays = std::sync::Arc::new(cfg.sd_overlays.clone());
        let (save_root, romfs) = (cfg.save_root.clone(), cfg.romfs.clone());
        let _ = SAVE_ROOT.set(save_root.clone());
        let system_data = cfg.shared_fonts.as_ref().map(|f| f.join("sysdata"));
        let mods = fs::Mods::new(cfg.mods.clone());
        r.register("fsp-srv", move || {
            Box::new(fs::FspSrv::new(
                root.clone(),
                overlays.clone(),
                save_root.clone(),
                romfs.clone(),
                system_data.clone(),
                mods.clone(),
            ))
        });
        let sys = r.system.clone();
        r.register("hid", move || Box::new(hid::Hid::new(sys.clone())));
        let sys = r.system.clone();
        r.register("appletOE", move || Box::new(applet::AppletOE::new(sys.clone())));
        let sys = r.system.clone();
        r.register("nvdrv", move || Box::new(nvdrv::NvDrv::new(sys.clone())));
        let sys = r.system.clone();
        let binder = std::sync::Arc::new(std::sync::Mutex::new(vi::BufferQueue::default()));
        // vi:u, vi:s and vi:m differ in permissions only; each opens the
        // display service with its own GetDisplayService command (0, 1, 2).
        for name in ["vi:u", "vi:s", "vi:m"] {
            let (sys, binder) = (sys.clone(), binder.clone());
            r.register(name, move || Box::new(vi::ViRoot::new(sys.clone(), binder.clone())));
        }
        r.register("apm", || Box::new(apm::Apm));
        let sys = r.system.clone();
        r.register("audout:u", move || Box::new(audout::AudOutU::new(sys.clone())));
        let sys = r.system.clone();
        r.register("audren:u", move || Box::new(audren::AudRenU { sys: sys.clone() }));
        r.register("hwopus", || Box::new(hwopus::HwOpus));
        r.register("mii:e", || Box::new(mii::MiiStatic("mii:e")));
        r.register("mii:u", || Box::new(mii::MiiStatic("mii:u")));
        r.register("ldr:ro", || Box::new(ro::Ro::new("ldr:ro")));
        r.register("ro:1", || Box::new(ro::Ro::new("ro:1")));
        sdk::register(&mut r, cfg.shared_fonts.clone(), dlc);
        r
    }
    pub fn register(&mut self, name: &str, f: impl Fn() -> Box<dyn Service> + Send + Sync + 'static) {
        self.factories.insert(name.to_string(), Box::new(f));
    }
    pub fn open(&self, name: &str) -> Option<Box<dyn Service>> {
        self.factories.get(name).map(|f| f())
    }
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.factories.keys().map(String::as_str)
    }
}

/// The game's DLC: `dlc/<content id, 16 hex digits>.bin` beside its RomFS
/// image (as `swrc extract --dlc` writes them), by content ID.
pub fn dlc_files(romfs: Option<&std::path::Path>) -> Vec<(u64, std::path::PathBuf)> {
    let Some(dir) = romfs.and_then(|r| r.parent()).map(|d| d.join("dlc")) else {
        return Vec::new();
    };
    let mut out: Vec<(u64, std::path::PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let stem = p.file_stem()?.to_str()?;
            let ext = p.extension()?.to_str()?;
            (ext == "bin" && stem.len() == 16)
                .then(|| u64::from_str_radix(stem, 16).ok())
                .flatten()
                .map(|id| (id, p))
        })
        .collect();
    out.sort();
    out
}

static SAVE_ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Where this run keeps the game's save (`--saves`), once services exist.
pub fn save_root() -> Option<&'static std::path::Path> {
    SAVE_ROOT.get().map(|p| p.as_path())
}

/// Decodes an 8-byte service name argument.
pub fn service_name(raw: u64) -> String {
    let b = raw.to_le_bytes();
    let end = b.iter().position(|&c| c == 0).unwrap_or(8);
    String::from_utf8_lossy(&b[..end]).into_owned()
}

/// Writes `data` to the i-th output buffer, truncated to the buffer size.
pub fn write_out(ctx: &mut Ctx, req: &Request, i: usize, data: &[u8]) -> Result<usize, u32> {
    let b = req.out_buffer(i).ok_or(result::INVALID_POINTER)?;
    let n = data.len().min(b.size as usize);
    ctx.mem.write(b.addr, &data[..n])?;
    Ok(n)
}

pub fn into_response(r: &Reply) -> Response {
    Response {
        result: r.result,
        data: r.data.clone(),
        ..Default::default()
    }
}
