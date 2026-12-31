//! `audren:u`: the audio renderer, which the Nintendo SDK's nn::audio (and so
//! nearly every retail title) drives.
//!
//! The title describes its voices, effects, mixes and sinks in an update
//! buffer and calls RequestUpdate; the renderer answers with each object's
//! status. This renderer keeps the protocol exact (section sizes, memory
//! pool attach/detach, error info, frame count) and plays silence: voices
//! report no samples played yet. The renderer's system event fires every
//! 5 ms, the console's audio frame, so the title's audio thread runs at its
//! normal pace.
//!
//! Layouts follow switchbrew "Audio services" and Ryujinx's Audio.Renderer
//! (MIT).

use super::audren_engine::{self as engine, Engine};
use super::{Ctx, Reply, Service, unknown, write_out};
use crate::ipc::Request;
use crate::kernel::{Event, Object};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};

/// AudioRendererParameter (0x34 bytes).
#[derive(Clone, Copy, Debug, Default)]
pub struct Params {
    pub sample_rate: u32,
    pub sample_count: u32,
    pub mix_buffers: u32,
    pub sub_mixes: u32,
    pub voices: u32,
    pub sinks: u32,
    pub effects: u32,
    pub perf_frames: u32,
    pub splitters: u32,
    pub splitter_destinations: u32,
    pub revision: u32,
}

impl Params {
    pub fn parse(a: &[u8]) -> Params {
        let w = |o: usize| a.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0);
        Params {
            sample_rate: w(0x00),
            sample_count: w(0x04),
            mix_buffers: w(0x08),
            sub_mixes: w(0x0C),
            voices: w(0x10),
            sinks: w(0x14),
            effects: w(0x18),
            perf_frames: w(0x1C),
            splitters: w(0x24),
            splitter_destinations: w(0x28),
            revision: w(0x30),
        }
    }

    /// The revision number in "REVn".
    pub fn version(&self) -> u32 {
        revision_number(self.revision)
    }

    /// Memory pools: one per effect, four (wave buffers) per voice.
    pub fn memory_pools(&self) -> u32 {
        self.effects + self.voices * 4
    }

    /// A work buffer comfortably larger than the console's for these
    /// parameters (the title allocates it; nothing here uses it).
    pub fn work_buffer_size(&self) -> u64 {
        let mixes = (self.sub_mixes + 1) as u64;
        let frame = self.sample_count.max(240) as u64 * 4;
        let size = 0x4000
            + self.mix_buffers as u64 * frame * 2
            + self.voices as u64 * (0x400 + frame)
            + mixes * (0x100 + self.mix_buffers as u64 * 4 * 24)
            + self.effects as u64 * 0x800
            + self.sinks as u64 * 0x200
            + self.memory_pools() as u64 * 0x40
            + (self.splitters as u64 + self.splitter_destinations as u64) * 0x100
            + (self.perf_frames as u64 + 1) * 0x1000;
        size.next_multiple_of(0x1000)
    }
}

pub fn revision_number(rev: u32) -> u32 {
    ((rev >> 24) as u8).wrapping_sub(b'0') as u32
}

pub struct AudRenU {
    pub sys: Arc<super::System>,
}

impl Service for AudRenU {
    fn name(&self) -> &str {
        "audren:u"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // OpenAudioRenderer / OpenAudioRendererForManualExecution(params, work size, aruid)
            0 | 3 => {
                let p = Params::parse(&req.args);
                ctx.log.push(format!(
                    "[swrc] audren: renderer REV{} at {} Hz, {} voices, {} effects, {} sinks",
                    p.version(),
                    p.sample_rate,
                    p.voices,
                    p.effects,
                    p.sinks
                ));
                Reply::ok().move_service(Box::new(Renderer::new(p, self.sys.clone())))
            }
            // GetWorkBufferSize(params) -> size
            1 => Reply::ok().u64(Params::parse(&req.args).work_buffer_size()),
            // GetAudioDeviceService(aruid) / GetAudioDeviceServiceWithRevisionInfo(revision, aruid)
            2 | 4 => Reply::ok().move_service(Box::new(Device::new())),
            c => unknown(ctx, "audren:u", c),
        }
    }
}

// ---------------------------------------------------------------- IAudioRenderer

const HEADER: usize = 0x40;
// Output status sizes.
const POOL_OUT: usize = 0x10;
const VOICE_OUT: usize = 0x10;
const EFFECT_OUT: usize = 0x10;
const EFFECT_OUT_V2: usize = 0x90;
const SINK_OUT: usize = 0x20;
const PERF_OUT: usize = 0x10;
const ERROR_INFO_OUT: usize = 0xB0;
const RENDER_INFO_OUT: usize = 0x10;
// Input sizes.
const POOL_IN: usize = 0x20;

// MemoryPool states.
const POOL_REQUEST_DETACH: u32 = 2;
const POOL_DETACHED: u32 = 3;
const POOL_REQUEST_ATTACH: u32 = 4;
const POOL_ATTACHED: u32 = 5;

/// Builds the RequestUpdate output for `input` (voices go through `eng`).
pub fn update(p: &Params, input: &[u8], frames: u64, eng: &mut Engine) -> Result<Vec<u8>, u32> {
    let w = |o: usize| input.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let (behaviour, pools_size) = (w(0x04).ok_or(INVALID_UPDATE)? as usize, w(0x08).ok_or(INVALID_UPDATE)? as usize);
    // Revision of the update data; the title's SDK sets it.
    let revision = w(0x00).unwrap_or(p.revision);
    let pools = p.memory_pools() as usize;
    if pools_size != pools * POOL_IN {
        return Err(INVALID_UPDATE);
    }
    let effect_out = if revision_number(revision) >= 10 { EFFECT_OUT_V2 } else { EFFECT_OUT };
    // The elapsed frame count (the render info) came with REV5; an older
    // SDK's reader aborts on output it doesn't know (Super Mario Odyssey
    // 1.0.0, REV3).
    let render_info = if revision_number(revision) >= 5 { RENDER_INFO_OUT } else { 0 };
    let sizes = [
        pools * POOL_OUT,
        p.voices as usize * VOICE_OUT,
        p.effects as usize * effect_out,
        p.sinks as usize * SINK_OUT,
        PERF_OUT,
        ERROR_INFO_OUT,
        render_info,
    ];
    let total = HEADER + sizes.iter().sum::<usize>();
    let mut out = vec![0u8; total];
    let put = |out: &mut [u8], o: usize, v: u32| out[o..o + 4].copy_from_slice(&v.to_le_bytes());
    put(&mut out, 0x00, revision);
    put(&mut out, 0x04, ERROR_INFO_OUT as u32);
    put(&mut out, 0x08, sizes[0] as u32);
    put(&mut out, 0x0C, sizes[1] as u32);
    put(&mut out, 0x14, sizes[2] as u32);
    put(&mut out, 0x1C, sizes[3] as u32);
    put(&mut out, 0x20, PERF_OUT as u32);
    put(&mut out, 0x28, render_info as u32);
    put(&mut out, 0x3C, total as u32);
    // Memory pools: requested attaches and detaches complete at once.
    let pools_in = HEADER + behaviour;
    for i in 0..pools {
        let state = w(pools_in + i * POOL_IN + 0x10).unwrap_or(0);
        let out_state = match state {
            POOL_REQUEST_ATTACH => POOL_ATTACHED,
            POOL_REQUEST_DETACH => POOL_DETACHED,
            s => s,
        };
        put(&mut out, HEADER + i * POOL_OUT, out_state);
    }
    // Voices: the engine takes their parameters and reports their progress.
    // Input order: behaviour, memory pools, voice channel resources, voices,
    // effects (sizes in the header: voices 0x0C, resources 0x10, effects 0x14).
    let voices_size = w(0x0C).unwrap_or(0) as usize;
    let resources_size = w(0x10).unwrap_or(0) as usize;
    let effects_size = w(0x14).unwrap_or(0) as usize;
    let voices_in = pools_in + pools_size + resources_size;
    if let Some(section) = input.get(pools_in + pools_size..voices_in) {
        eng.update_resources(section);
    }
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            eprintln!(
                "[audren] update: {} bytes; behaviour {behaviour}, pools {pools_size}, voice resources {resources_size}, voices {voices_size} ({} x {}), effects {effects_size}, header {:x?}",
                input.len(),
                p.voices,
                voices_size / (p.voices as usize).max(1),
                (0..16).map(|i| w(i * 4).unwrap_or(0)).collect::<Vec<_>>()
            )
        });
    }
    let voice_in = [engine::VOICE_IN, engine::VOICE_IN_FLOAT_BIQUAD]
        .into_iter()
        .find(|n| p.voices > 0 && voices_size == p.voices as usize * n);
    if let Some(size) = voice_in
        && let Some(section) = input.get(voices_in..voices_in + voices_size)
    {
        eng.update_voices_sized(section, size);
        let at = HEADER + sizes[0];
        eng.voice_status(&mut out[at..at + sizes[1]]);
    }
    // Effects: each reports its state as the console's renderer does once it
    // has taken it: 3 "used" while enabled, 4 "removable" once disabled.
    // nn::audio::IsAuxRemovable (and the other Is*Removable) wait for 4; FMOD
    // in Animal Crossing disables an Aux effect at start and waits for it to
    // become removable (reporting 3 for disabled stalled the boot).
    let effects_in = voices_in + voices_size;
    if p.effects > 0 && effects_size.is_multiple_of(p.effects as usize) {
        let each = effects_size / p.effects as usize;
        if each >= 0xC0
            && let Some(section) = input.get(effects_in..effects_in + effects_size)
        {
            eng.revision = revision_number(revision);
            eng.update_effects(section, each);
        }
        let at = HEADER + sizes[0] + sizes[1];
        for i in 0..p.effects as usize {
            let enabled = input.get(effects_in + i * each + 2).copied().unwrap_or(0) != 0;
            let used = input.get(effects_in + i * each).copied().unwrap_or(0) != 0;
            if used {
                out[at + i * effect_out] = if enabled { 3 } else { 4 };
            }
        }
    }
    // Splitters, then mixes (sizes at 0x24 and 0x18 of the header).
    let splitters_in = effects_in + effects_size;
    let splitters_size = w(0x24).unwrap_or(0) as usize;
    if let Some(section) = input.get(splitters_in..splitters_in + splitters_size) {
        eng.update_splitters(section);
    }
    let mixes_in = splitters_in + splitters_size;
    let mixes_size = w(0x18).unwrap_or(0) as usize;
    if let Some(section) = input.get(mixes_in..mixes_in + mixes_size) {
        eng.update_mixes(section, p.sub_mixes as usize + 1);
    }
    // Sinks (0x140 each): a device sink's input count at +0x120 and its
    // final-mix buffer per output channel at +0x124 (Ryujinx DeviceParameter).
    let sinks_in = mixes_in + mixes_size;
    let sinks_size = w(0x1C).unwrap_or(0) as usize;
    if let Some(section) = input.get(sinks_in..sinks_in + sinks_size) {
        eng.update_sinks(section);
    }
    // Sinks, performance and error info stay zero (no errors). Render info:
    // frames rendered so far.
    if render_info != 0 {
        let at = total - render_info;
        out[at..at + 8].copy_from_slice(&frames.to_le_bytes());
    }
    Ok(out)
}

/// ResultInvalidUpdateInfo (module 153).
const INVALID_UPDATE: u32 = 153 | (41 << 9);

/// Whether the renderer waits for the title's sound thread when that is
/// late, and from how many audio frames after its last update (0: never).
/// Per game (quirks.rs). A console's renderer and the title's sound thread
/// never part by more than a frame or two; here the title can be held up
/// for a second (a busy processor, a slow disk, a freeze while the driver
/// builds shaders). The renderer playing on alone then runs the voices
/// the title feeds piece by piece (streams) out of queued sound. Skyward
/// Sword HD takes such a voice as one that ended and never feeds it again:
/// after one long freeze its music and cutscene sound stayed off until the
/// next stream started. With this the renderer skips its frame instead of
/// playing a fed voice's last queued piece to its end while the title is
/// that late, and goes on from there when the title's next update comes
/// (`Engine::fed_voice_ends`).
static WAITS_FOR_UPDATES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub fn set_waits_for_updates(frames: u32) {
    WAITS_FOR_UPDATES.store(frames, Ordering::Relaxed);
}

/// SWRC_AUDIO_WAIT_FRAMES=n: that many for any game (0: never; testing).
fn waits_for_updates() -> u32 {
    static SET: std::sync::LazyLock<Option<u32>> = std::sync::LazyLock::new(|| crate::envs::var("SWRC_AUDIO_WAIT_FRAMES").and_then(|v| v.parse().ok()));
    SET.unwrap_or_else(|| WAITS_FOR_UPDATES.load(Ordering::Relaxed))
}

struct Renderer {
    p: Params,
    engine: engine::Shared,
    event: Arc<Event>,
    started: Arc<AtomicBool>,
    frames: Arc<AtomicU64>,
    /// Clock ticks since the title's last update (see WAITS_FOR_UPDATES).
    since_update: Arc<std::sync::atomic::AtomicU32>,
    limit: u32,
    alive: Arc<()>,
}

impl Renderer {
    fn new(p: Params, sys: Arc<super::System>) -> Renderer {
        let sink = sys.audio_sink();
        let shared = sys.clone();
        let mut engine = Engine::new(p.voices as usize);
        engine.open_output = Some(Box::new(move || {
            let out = crate::audio::AudioOut::open(sink);
            if crate::env_flag!("SWRC_AUDIOLOG") {
                eprintln!("audren: renderer output {} opened", out.id());
            }
            // 30 ms queued before playing: the renderer's frames arrive in
            // real time, a few at once when its thread is late.
            out.set_prime(crate::audio::SAMPLE_RATE as u64 * 30 / 1000);
            out.started.store(true, Ordering::Relaxed);
            let mut slot = shared.audio_out.lock().unwrap_or_else(|e| e.into_inner());
            if slot.is_none() {
                *slot = Some(out.clone());
            }
            shared.keep_output(&out);
            out
        }));
        let r = Renderer {
            p,
            engine: Arc::new(std::sync::Mutex::new(engine)),
            event: Arc::new(Event::default()),
            started: Arc::new(AtomicBool::new(false)),
            frames: Arc::new(AtomicU64::new(0)),
            since_update: Arc::new(std::sync::atomic::AtomicU32::new(0)),
            limit: 100,
            alive: Arc::new(()),
        };
        // The audio frame clock: one frame (5 ms) per tick while the renderer
        // exists, against deadlines (a plain sleep overshoots, so the output
        // would fall behind and crackle); after a stall of more than a few
        // frames it starts over rather than rushing.
        let (event, started, frames, alive): (Arc<Event>, _, _, Weak<()>) = (r.event.clone(), r.started.clone(), r.frames.clone(), Arc::downgrade(&r.alive));
        let eng = r.engine.clone();
        let since_update = r.since_update.clone();
        let (samples, rate) = (p.sample_count.max(1), p.sample_rate.max(1));
        let period = std::time::Duration::from_secs_f64(samples as f64 / rate as f64);
        let _ = std::thread::Builder::new().name("audren-clock".into()).spawn(move || {
            let mut next = std::time::Instant::now();
            while alive.upgrade().is_some() {
                next += period;
                let now = std::time::Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                } else if now - next > period * 4 {
                    // Logged at the 1st, 8th, 64th... stall (each one skips
                    // that much sound).
                    static LATE: AtomicU64 = AtomicU64::new(0);
                    let n = LATE.fetch_add(1, Ordering::Relaxed) + 1;
                    engine::gap_event("clock late");
                    if n.is_power_of_two() && n.trailing_zeros() % 3 == 0 {
                        eprintln!("[audren] clock {:.0} ms late, starting over ({n} times)", (now - next).as_secs_f64() * 1e3);
                    }
                    next = now;
                }
                // The title is late with its update and a voice it feeds
                // is about to run out: nothing is played until it comes.
                let wait = waits_for_updates();
                let behind = since_update.fetch_add(1, Ordering::Relaxed);
                if wait > 0 && behind >= wait && started.load(Ordering::Relaxed) && eng.lock().unwrap().fed_voice_ends(samples, rate) {
                    engine::note_waited();
                    event.signal();
                    continue;
                }
                if started.load(Ordering::Relaxed) {
                    // The title's audio thread processes each frame's Aux
                    // data after the frame's signal. A tick that comes
                    // before it has (this clock catching up after a late
                    // wake-up: two ticks at once; or that thread held up)
                    // mixed silence for the effect: clicks in Animal
                    // Crossing's speech and music, more of them the busier
                    // the PC. It gets up to 2 ms; the output's queue
                    // (some 60 ms) takes that up.
                    // SWRC_AUDIO_NO_AUX_WAIT=1: as before (comparing).
                    if !crate::env_flag!("SWRC_AUDIO_NO_AUX_WAIT") && eng.lock().unwrap().aux_behind() {
                        let until = std::time::Instant::now() + std::time::Duration::from_millis(2);
                        let mut behind = true;
                        while behind && std::time::Instant::now() < until {
                            std::thread::sleep(std::time::Duration::from_micros(250));
                            behind = eng.lock().unwrap().aux_behind();
                        }
                        super::audren_engine::note_aux_wait(behind);
                    }
                    let n = frames.fetch_add(1, Ordering::Relaxed);
                    let mut e = eng.lock().unwrap();
                    e.tick(samples, rate);
                    if n % 200 == 0 && crate::env_flag!("SWRC_VOICELOG") {
                        e.log_voices();
                    }
                }
                event.signal();
            }
        });
        r
    }
}

impl Service for Renderer {
    fn name(&self) -> &str {
        "IAudioRenderer"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            0 => Reply::ok().u32(self.p.sample_rate),
            1 => Reply::ok().u32(self.p.sample_count),
            2 => Reply::ok().u32(self.p.mix_buffers),
            // GetState: 0 started, 1 stopped
            3 => Reply::ok().u32(if self.started.load(Ordering::Relaxed) { 0 } else { 1 }),
            // RequestUpdate / RequestUpdateAuto(input; output, performance)
            4 | 10 => {
                let Some(b) = req.in_buffer(0) else {
                    return Reply::err(crate::result::INVALID_POINTER);
                };
                let input = match ctx.mem.read_vec(b.addr, b.size as usize) {
                    Ok(v) => v,
                    Err(e) => return Reply::err(e),
                };
                let mut eng = self.engine.lock().unwrap();
                eng.mem = Some(ctx.mem.view());
                let behind = self.since_update.swap(0, Ordering::Relaxed);
                if crate::env_flag!("SWRC_AUDIO_LEVELS") {
                    // How many clock ticks passed between the title's updates.
                    static SEEN: std::sync::Mutex<(u32, [u32; 12])> = std::sync::Mutex::new((0, [0; 12]));
                    let mut h = SEEN.lock().unwrap();
                    h.1[(behind as usize).min(11)] += 1;
                    h.0 += 1;
                    if h.0 % 2000 == 0 {
                        eprintln!("[audren] ticks between updates (0, 1, ... 11+): {:?}", h.1);
                        h.1 = [0; 12];
                    }
                }
                match update(&self.p, &input, self.frames.load(Ordering::Relaxed), &mut eng) {
                    Ok(out) => match write_out(ctx, req, 0, &out) {
                        Ok(_) => Reply::ok(),
                        Err(e) => Reply::err(e),
                    },
                    Err(e) => {
                        ctx.log.push(format!("[swrc] audren: update rejected ({} bytes in)", input.len()));
                        Reply::err(e)
                    }
                }
            }
            5 => {
                self.started.store(true, Ordering::Relaxed);
                Reply::ok()
            }
            6 => {
                self.started.store(false, Ordering::Relaxed);
                Reply::ok()
            }
            // QuerySystemEvent
            7 => {
                let mut r = Reply::ok();
                r.copy.push(Object::Event(self.event.clone()));
                r
            }
            // SetRenderingTimeLimit / GetRenderingTimeLimit
            8 => {
                self.limit = req.arg_u32(0);
                Reply::ok()
            }
            9 => Reply::ok().u32(self.limit),
            // ExecuteAudioRendererRendering (manual mode)
            11 => Reply::ok(),
            c => unknown(ctx, "IAudioRenderer", c),
        }
    }
}

// ---------------------------------------------------------------- IAudioDevice

const DEVICE_NAMES: [&[u8]; 3] = [b"AudioTvOutput", b"AudioStereoJackOutput", b"AudioBuiltInSpeakerOutput"];
const ACTIVE_DEVICE: &[u8] = b"AudioTvOutput";

fn name_entry(name: &[u8]) -> [u8; 0x100] {
    let mut e = [0u8; 0x100];
    e[..name.len()].copy_from_slice(name);
    e
}

struct Device {
    volume: f32,
    event: Arc<Event>,
}

impl Device {
    fn new() -> Device {
        Device {
            volume: 1.0,
            event: Arc::new(Event::default()),
        }
    }
}

impl Service for Device {
    fn name(&self) -> &str {
        "IAudioDevice"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // ListAudioDeviceName(Auto) / ListAudioOutputDeviceName -> count
            0 | 6 | 14 => {
                let cap = req.out_buffer(0).map(|b| b.size as usize / 0x100).unwrap_or(0);
                let n = cap.min(DEVICE_NAMES.len());
                let data: Vec<u8> = DEVICE_NAMES[..n].iter().flat_map(|d| name_entry(d)).collect();
                if n > 0
                    && let Err(e) = write_out(ctx, req, 0, &data)
                {
                    return Reply::err(e);
                }
                Reply::ok().u32(n as u32)
            }
            // SetAudioDeviceOutputVolume(Auto)(volume; name)
            1 | 7 => {
                self.volume = f32::from_bits(req.arg_u32(0));
                Reply::ok()
            }
            2 | 8 => Reply::ok().u32(self.volume.to_bits()),
            // GetActiveAudioDeviceName(Auto) / GetActiveAudioOutputDeviceName
            3 | 10 | 13 => match write_out(ctx, req, 0, &name_entry(ACTIVE_DEVICE)) {
                Ok(_) => Reply::ok(),
                Err(e) => Reply::err(e),
            },
            // QueryAudioDeviceSystemEvent / InputEvent / OutputEvent
            4 | 11 | 12 => {
                let mut r = Reply::ok();
                r.copy.push(Object::Event(self.event.clone()));
                r
            }
            // GetActiveChannelCount
            5 => Reply::ok().u32(2),
            c => unknown(ctx, "IAudioDevice", c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_an_update() {
        let p = Params {
            voices: 2,
            effects: 1,
            sinks: 1,
            revision: u32::from_le_bytes(*b"REV8"),
            ..Default::default()
        };
        assert_eq!(p.version(), 8);
        let pools = p.memory_pools() as usize;
        let behaviour = 0x10;
        let mut input = vec![0u8; HEADER + behaviour + pools * POOL_IN];
        input[0..4].copy_from_slice(b"REV8");
        input[4..8].copy_from_slice(&(behaviour as u32).to_le_bytes());
        input[8..12].copy_from_slice(&((pools * POOL_IN) as u32).to_le_bytes());
        let pool1 = HEADER + behaviour + POOL_IN + 0x10;
        input[pool1..pool1 + 4].copy_from_slice(&POOL_REQUEST_ATTACH.to_le_bytes());
        let out = update(&p, &input, 7, &mut Engine::new(p.voices as usize)).unwrap();
        let r = |o: usize| u32::from_le_bytes(out[o..o + 4].try_into().unwrap());
        assert_eq!(r(0x3C) as usize, out.len());
        assert_eq!(r(0x08) as usize, pools * POOL_OUT);
        assert_eq!(r(0x0C) as usize, 2 * VOICE_OUT);
        assert_eq!(r(HEADER + POOL_OUT), POOL_ATTACHED);
        assert_eq!(out[out.len() - RENDER_INFO_OUT], 7);
        // A pool section of the wrong size is rejected.
        input[8] = 0;
        assert!(update(&p, &input, 0, &mut Engine::new(p.voices as usize)).is_err());
    }
}
