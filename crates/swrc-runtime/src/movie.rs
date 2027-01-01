//! nn::movie's decoder (`movie::Decoder`) for VP8/VP9 video and Vorbis
//! audio, decoded on the CPU: VP8/VP9 with libvpx (vendored, swrc-vpx),
//! Vorbis with lewton. First needed by Animal Crossing: New Horizons' opening
//! movie (Movie/OpeningMovie.webm, VP9 1080p + Vorbis).
//!
//! Ported from Project Dodo's `runtime/src/hle_movie.cpp` (MIT,
//! https://github.com/Nycolazs/ProjectDodo). The SDK's decoder is Android's
//! stagefright on NVIDIA's NVDEC block; the title demuxes with
//! `movie::Extractor` (recompiled, it runs as on the console) and drives the
//! decoder like Android's MediaCodec: input and output buffer indexes and
//! four os::Events (input available, output available, format changed,
//! error). The title creates it with `new movie::Decoder(type, output
//! format, mode, priority)` and calls the rest through its vtable, so the
//! constructor is taken over (`hle_try`: other types, AVC and AAC, keep the
//! SDK's implementation) and the object gets a vtable of host functions in
//! movie::Decoder's slot order.
//!
//! Video output (format 4) is NV12, tightly packed, copied into the buffer
//! the title passes to GetOutputBuffer and paced by the wall clock; audio
//! output (format 1) is interleaved s16. Vorbis headers come as Android's
//! csd-0 (identification) and csd-1 (setup) buffers in the track format.
//! SWRC_MOVIE_TRACE=1 logs every call.
//!
//! H.264 (AVC: Super Mario Odyssey's play-guide clips) goes to the host's
//! own decoder (h264.rs: Media Foundation on Windows, the system's
//! libavcodec loaded at run time on Linux); without one the pictures are
//! black and the clip still runs its course. SWRC_MOVIE_AVC=0 leaves AVC
//! to the SDK's decoder as before (no pictures at all).

use crate::hle::{GuestCall, Hle};
use crate::kernel::{Event, Object};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Video clocks start at the second output taken, not the first picture
/// copied: for a title that drops frames without copying them until their
/// times move on (Mario Golf's Golf Adventure opening). A quirk.
static CLOCK_ON_ACQUIRE: AtomicBool = AtomicBool::new(false);

pub fn set_clock_on_acquire(on: bool) {
    CLOCK_ON_ACQUIRE.store(on, Ordering::Relaxed);
}

/// Video pictures handed out one by one, in order, each with its own time
/// (as audio is), not paced by the wall clock: for a title that keeps its
/// own clock and wants the picture whose time is exactly its next one,
/// dropping the others (Mario Kart 8 Deluxe's menu clips). A quirk.
static TITLE_PACED: AtomicBool = AtomicBool::new(false);

pub fn set_title_paced(on: bool) {
    TITLE_PACED.store(on, Ordering::Relaxed);
}

fn title_paced() -> bool {
    TITLE_PACED.load(Ordering::Relaxed)
}

static NOTED_32: AtomicBool = AtomicBool::new(false);

const CTORS: [&str; 6] = [
    "_ZN5movie7DecoderC1ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeEi",
    "_ZN5movie7DecoderC2ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeEi",
    // SDK 4 (Mario Tennis Aces): no priority.
    "_ZN5movie7DecoderC1ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeE",
    "_ZN5movie7DecoderC2ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeE",
    // SDK 1.3 (Ultra Street Fighter II, its recompile settings' `hle_try`):
    // no mode either. Its vtable has our first 17 slots in the same order.
    SDK13_CTORS[0],
    SDK13_CTORS[1],
];

/// SDK 1.3's constructors. Its output format 3 is a picture in memory
/// (NV12, rows the picture's width: the SDK's ConvertDecoderOutputFormat),
/// not a texture as in later SDKs.
const SDK13_CTORS: [&str; 2] = [
    "_ZN5movie7DecoderC1ENS_11DecoderTypeENS_19DecoderOutputFormatE",
    "_ZN5movie7DecoderC2ENS_11DecoderTypeENS_19DecoderOutputFormatE",
];

/// movie::Decoder's functions by name, for a title that derives its own
/// class from it (Mario Tennis Aces): that class's vtable replaces ours and
/// leads to the SDK's functions. Its recompile settings list them under
/// `hle_try`; an object we did not make declines.
const METHODS: [Slot; 21] = [
    ("_ZN5movie7DecoderD1Ev", destroy),
    ("_ZN5movie7DecoderD2Ev", destroy),
    ("_ZN5movie7Decoder9ConfigureEPNS_9MediaDataE", configure),
    ("_ZN5movie7Decoder20RegisterClientEventsEPNS_13DecoderEventsE", register_client_events),
    ("_ZN5movie7Decoder15GetOutputFormatEPNS_9MediaDataE", get_output_format),
    ("_ZN5movie7Decoder5StartEv", start),
    ("_ZN5movie7Decoder4StopEv", stop),
    ("_ZN5movie7Decoder5ResetEv", flush),
    ("_ZN5movie7Decoder5FlushEv", flush),
    ("_ZN5movie7Decoder23AcquireInputBufferIndexEPiS1_", acquire_input_buffer_index),
    ("_ZN5movie7Decoder14GetInputBufferEiPNS_6BufferE", get_input_buffer),
    ("_ZN5movie7Decoder24SendInputBufferForDecodeEiiilj", send_input_buffer_for_decode),
    ("_ZN5movie7Decoder24AcquireOutputBufferIndexEPiPlPjS1_", acquire_output_buffer_index),
    ("_ZN5movie7Decoder15GetOutputBufferEiPNS_6BufferE", get_output_buffer),
    ("_ZN5movie7Decoder19GetOutputBufferSizeEPiS1_", get_output_buffer_size),
    ("_ZN5movie7Decoder24ReleaseOutputBufferIndexEi", release_output_buffer_index),
    ("_ZN5movie7Decoder12GetLastErrorEv", get_last_error),
    ("_ZN5movie7Decoder15GetOutputBufferEiPNS_6BufferEPNS_9MediaDataE", get_output_buffer_with_format),
    ("_ZN5movie7Decoder21GetOutputBufferFormatEiPNS_9MediaDataE", get_output_buffer_format),
    // A 32-bit program's names (int64_t mangles as `x`).
    ("_ZN5movie7Decoder24SendInputBufferForDecodeEiiixj", send_input_buffer_for_decode),
    ("_ZN5movie7Decoder24AcquireOutputBufferIndexEPiPxPjS1_", acquire_output_buffer_index),
];

const OK: u64 = 0;
const INVALID: u64 = 0x100b;
const NO_BUFFER: u64 = 0x1011;
const NO_OUTPUT_BUFFER: u64 = 0x100e;
/// BufferFlag_EndOfStream.
const FLAG_EOS: u32 = 4;
/// Buffers in flight: the title's extractor queue holds 32 messages across
/// audio and video, and its video output ring 32 entries unchecked.
const INPUTS: usize = 8;
const VIDEO_OUTPUTS: usize = 4;
/// Video output buffers for a title that wants more pictures decoded ahead
/// than VIDEO_OUTPUTS before it starts showing any (a quirk; 0: the default).
static VIDEO_OUTPUTS_FOR_TITLE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn set_video_outputs(n: usize) {
    VIDEO_OUTPUTS_FOR_TITLE.store(n, Ordering::Relaxed);
}
const AUDIO_OUTPUTS: usize = 8;
const INPUT_CAPACITY: u64 = 4 << 20;

const AVC: u32 = 1;
const VP8: u32 = 2;
const VP9: u32 = 3;
const VORBIS: u32 = 5;

#[derive(Default)]
struct Frame {
    /// An NV12 picture or s16 PCM.
    data: Vec<u8>,
    pts: i64,
    flags: u32,
    /// Video: the picture as the title's texture rows, converted on the
    /// decode thread once the texture is known (see `Dec::blit`).
    rgba: Option<(Blit, Arc<Vec<u8>>)>,
}

/// The texture a movie is blitted into: width, height, BGRA order.
type Blit = (usize, usize, bool);

struct Vorbis {
    ident: lewton::header::IdentHeader,
    setup: lewton::header::SetupHeader,
    pwr: lewton::audio::PreviousWindowRight,
}

#[derive(Default)]
struct Dec {
    kind: u32,
    out_format: u32,
    width: i32,
    height: i32,
    channels: i32,
    rate: i32,
    /// movie::DecoderEvents*: four os::EventType pointers.
    events: u64,
    /// The kernel events behind DecoderEvents, for signals from the decode
    /// thread after a title-paced submission's bounded wait has expired.
    host_events: [Option<Arc<Event>>; 4],
    inputs: [u64; INPUTS],
    /// Guest memory for out-parameters of calls into the SDK.
    scratch: u64,
    free_inputs: VecDeque<i32>,
    /// Inputs decoded but not yet given back: a real decoder returns an
    /// input once it has consumed it, at playback pace. Returning them at
    /// once made Link's Awakening's feeder threads flood each other's
    /// message queues and deadlock (nn::os::SendMessageQueue blocks when
    /// the queue is full).
    held_inputs: VecDeque<i32>,
    free_outputs: VecDeque<i32>,
    decoded: VecDeque<Frame>,
    active: BTreeMap<i32, Frame>,
    /// Video: the picture on screen now.
    current: Frame,
    play_start: Option<Instant>,
    last_copy: Option<Instant>,
    first_pts: i64,
    started: bool,
    format_sent: bool,
    eos: bool,
    eos_sent: bool,
    frames: u64,
    sent: u64,
    acquired: u64,
    copied: u64,
    released: u64,
    /// Video: the thread that decodes. Decoding in SendInputBufferForDecode
    /// held the title's feeder thread, which also feeds the audio: on a
    /// Steam Deck a 1080p VP9 picture took 10-50 ms, the audio fell to half
    /// speed, and the movie (clocked by its audio) crawled.
    worker: Option<Arc<Worker>>,
    /// Inputs handed to the worker and not decoded yet.
    pending: usize,
    /// Bumped by Flush: the worker drops pictures of an older generation.
    generation: u64,
    /// Inputs still to log after a Flush (a movie that restarted and then
    /// stopped: Theatrhythm's opening).
    log_after_flush: u32,
    vorbis: Option<Vorbis>,
    /// Video, output format 3: the texture the pictures go into, once the
    /// title has asked for the first one. The decode thread then converts
    /// each picture to its rows: on a Steam Deck the conversion of a 1080p
    /// picture took 15 ms in the title's frame (Link's Awakening's intro
    /// ran at 37 fps, its sound in bursts).
    blit: Option<Blit>,
    /// Made by SDK 1.3's constructor: output format 3 is NV12 in the
    /// title's memory (copied like format 4), not a texture.
    sdk13: bool,
}

struct Worker {
    jobs: Mutex<Jobs>,
    wake: Condvar,
}

#[derive(Default)]
struct Jobs {
    queue: VecDeque<Job>,
    quit: bool,
}

/// What decodes a video track on its thread.
enum VideoDec {
    Vpx(swrc_vpx::Decoder),
    Avc(crate::h264::H264),
    /// No decoder: black pictures of the track's size.
    Black(i32, i32),
}

impl VideoDec {
    /// The pictures (width, height, NV12) in one compressed frame.
    fn decode(&mut self, data: &[u8], pts: i64) -> Vec<(i32, i32, Vec<u8>)> {
        match self {
            VideoDec::Vpx(v) => decode_video(v, data, pts),
            VideoDec::Avc(a) => a.decode(data, pts),
            VideoDec::Black(w, h) => {
                if data.is_empty() || *w <= 0 || *h <= 0 {
                    return Vec::new();
                }
                let (w, h) = (*w as usize, *h as usize);
                let mut nv12 = vec![16u8; w * h * 3 / 2];
                nv12[w * h..].fill(128);
                vec![(w as i32, h as i32, nv12)]
            }
        }
    }
    /// Pictures still inside the decoder (the end of the stream).
    fn drain(&mut self) -> Vec<(i32, i32, Vec<u8>)> {
        match self {
            VideoDec::Avc(a) => a.drain(),
            _ => Vec::new(),
        }
    }
    /// A Flush: pictures of the old position dropped.
    fn flush(&mut self) {
        if let VideoDec::Avc(a) = self {
            a.flush();
        }
    }
}

struct Job {
    data: Vec<u8>,
    pts: i64,
    flags: u32,
    generation: u64,
    completion: Option<Arc<JobCompletion>>,
}

struct JobCompletion {
    state: Mutex<JobCompletionState>,
    wake: Condvar,
}

struct JobCompletionState {
    done: bool,
    caller_waiting: bool,
}

impl JobCompletion {
    fn new() -> Self {
        Self {
            state: Mutex::new(JobCompletionState { done: false, caller_waiting: true }),
            wake: Condvar::new(),
        }
    }

    /// True when this job finished in time for its submitting call to signal.
    fn wait(&self, timeout: Duration) -> bool {
        let state = self.state.lock().unwrap();
        let (mut state, _) = self.wake.wait_timeout_while(state, timeout, |s| !s.done).unwrap();
        if !state.done {
            state.caller_waiting = false;
        }
        state.done
    }

    /// Finishes the job. True means the bounded caller wait already expired,
    /// so the worker owns any resulting event signals.
    fn finish(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        state.done = true;
        let worker_signals = !state.caller_waiting;
        self.wake.notify_all();
        worker_signals
    }
}

impl Dec {
    fn audio(&self) -> bool {
        self.kind == VORBIS
    }
    fn max_outputs(&self) -> usize {
        if self.audio() {
            AUDIO_OUTPUTS
        } else {
            match VIDEO_OUTPUTS_FOR_TITLE.load(Ordering::Relaxed) {
                0 => VIDEO_OUTPUTS,
                n => n,
            }
        }
    }
    /// Microseconds of playback by the wall clock, from the first picture.
    fn elapsed_us(&self) -> Option<i64> {
        self.play_start.map(|t| self.first_pts + t.elapsed().as_micros() as i64)
    }
    /// Gives back the inputs whose frames have been consumed: as many stay
    /// held as there are frames still waiting (decoded, or with the video
    /// thread). True when any were.
    fn return_inputs(&mut self) -> bool {
        let mut any = false;
        while self.held_inputs.len() > self.decoded.len() + self.pending
            && let Some(i) = self.held_inputs.pop_front()
        {
            self.free_inputs.push_back(i);
            any = true;
        }
        any
    }
    fn reset_outputs(&mut self) {
        self.held_inputs.clear();
        self.free_inputs = (0..INPUTS as i32).collect();
        self.free_outputs = (0..self.max_outputs() as i32).collect();
    }
    /// Queues a decoded frame; the first picture goes on screen.
    fn push(&mut self, f: Frame) {
        if !self.audio() && self.current.data.is_empty() && !f.data.is_empty() {
            self.current = Frame {
                data: f.data.clone(),
                pts: f.pts,
                flags: f.flags,
                rgba: f.rgba.clone(),
            };
        }
        self.decoded.push_back(f);
    }
    /// Queues the end of the stream, once.
    fn push_eos(&mut self, pts: i64) {
        if self.decoded.back().is_none_or(|f| f.flags & FLAG_EOS == 0) {
            self.push(Frame {
                data: Vec::new(),
                pts,
                flags: FLAG_EOS,
                rgba: None,
            });
            if !self.audio() {
                eprintln!("[movie] end of stream after {} frames", self.frames);
            }
        }
    }
    /// Drops everything with the video thread.
    fn drop_pending(&mut self) {
        if let Some(w) = &self.worker {
            for job in w.jobs.lock().unwrap().queue.drain(..) {
                if let Some(completion) = job.completion {
                    completion.finish();
                }
            }
        }
        self.generation += 1;
        self.pending = 0;
    }
    /// Stops the video thread.
    fn quit_worker(&mut self) {
        if let Some(w) = self.worker.take() {
            w.jobs.lock().unwrap().quit = true;
            w.wake.notify_all();
        }
    }
}

/// Starts the thread that decodes video for `d`, with the decoder `make`
/// builds there (a Media Foundation decoder lives on the thread that made it).
fn spawn_worker(d: &Shared, make: Box<dyn FnOnce() -> VideoDec + Send>) -> Option<Arc<Worker>> {
    let w = Arc::new(Worker {
        jobs: Mutex::new(Jobs::default()),
        wake: Condvar::new(),
    });
    let weak = Arc::downgrade(d);
    let worker = w.clone();
    let spawned = std::thread::Builder::new().name("movie-decode".into()).spawn(move || {
        // Linux: below the game's and the GPU threads. On a Steam Deck
        // libavcodec decoding Odyssey's guide clips (480x544, software)
        // took ~40% of a core beside the GPU thread, and the game fell to
        // 44-58 fps while one played; a clip frame late is the lesser harm.
        #[cfg(target_os = "linux")]
        unsafe {
            libc::setpriority(libc::PRIO_PROCESS, libc::gettid() as libc::id_t, 10);
        }
        let mut dec = make();
        let mut generation = 0;
        let mut times = std::collections::BTreeSet::<i64>::new();
        let mut after_flush = 0u32;
        loop {
            let job = {
                let mut j = worker.jobs.lock().unwrap();
                loop {
                    if j.quit {
                        return;
                    }
                    if let Some(job) = j.queue.pop_front() {
                        break job;
                    }
                    j = worker.wake.wait(j).unwrap();
                }
            };
            if job.generation != generation {
                generation = job.generation;
                let t0 = Instant::now();
                dec.flush();
                times.clear();
                if generation > 0 && trace() {
                    after_flush = 12;
                    eprintln!("[movie] decode thread: decoder flushed in {} ms", t0.elapsed().as_millis());
                }
            }
            // A title that keeps its own clock (title_paced) needs each
            // picture's own time: with B-frames, pictures come out in
            // display order, a few inputs late, so a picture takes the
            // earliest time not yet given out, not its input's.
            if title_paced() && !job.data.is_empty() {
                times.insert(job.pts);
            }
            let t0 = Instant::now();
            let mut pictures = dec.decode(&job.data, job.pts);
            if job.flags & FLAG_EOS != 0 {
                pictures.extend(dec.drain());
            }
            if after_flush > 0 {
                after_flush -= 1;
                eprintln!(
                    "[movie] decode thread after flush: input at {} us, {} bytes: {} pictures in {} ms",
                    job.pts,
                    job.data.len(),
                    pictures.len(),
                    t0.elapsed().as_millis()
                );
            }
            let Some(d) = weak.upgrade() else { return };
            // Converted here, off the title's thread, once the texture is known.
            let blit = d.lock().unwrap().blit;
            let pictures: Vec<_> = pictures
                .into_iter()
                .map(|(w, h, nv12)| {
                    let rgba = blit.map(|b| (b, Arc::new(nv12_to_rgba(&nv12, w as usize, h as usize, b.0, b.1, b.2))));
                    (w, h, nv12, rgba)
                })
                .collect();
            let mut g = d.lock().unwrap();
            if g.generation != job.generation {
                if let Some(completion) = &job.completion {
                    completion.finish();
                }
                continue;
            }
            g.pending = g.pending.saturating_sub(1);
            let decoded_before = g.decoded.len();
            for (w, h, nv12, rgba) in pictures {
                if g.width == 0 {
                    (g.width, g.height) = (w, h);
                }
                let pts = if title_paced() { times.pop_first().unwrap_or(job.pts) } else { job.pts };
                g.push(Frame {
                    data: nv12,
                    pts,
                    flags: 0,
                    rgba,
                });
                g.frames += 1;
            }
            if job.flags & FLAG_EOS != 0 {
                g.push_eos(job.pts);
            }
            let worker_signals = job.completion.as_ref().is_some_and(|completion| completion.finish());
            let (format_changed, output, input_back, host_events) = if worker_signals {
                let output = g.decoded.len() > decoded_before && !g.free_outputs.is_empty() && !g.eos_sent;
                let mut format_changed = false;
                if output && !g.format_sent && (g.width != 0 || g.channels != 0) {
                    g.format_sent = true;
                    format_changed = true;
                }
                let input_back = g.return_inputs() && g.started && !g.eos;
                (format_changed, output, input_back, g.host_events.clone())
            } else {
                (false, false, false, std::array::from_fn(|_| None))
            };
            drop(g);
            if format_changed {
                signal_host(&host_events[2], 2);
            }
            if output {
                signal_host(&host_events[1], 1);
            }
            if input_back {
                signal_host(&host_events[0], 0);
            }
        }
    });
    match spawned {
        Ok(_) => Some(w),
        Err(e) => {
            eprintln!("[movie] no decode thread: {e}");
            None
        }
    }
}

/// The pictures (width, height, NV12) in one compressed frame.
fn decode_video(vpx: &mut swrc_vpx::Decoder, data: &[u8], pts: i64) -> Vec<(i32, i32, Vec<u8>)> {
    let mut pictures = Vec::new();
    if data.is_empty() {
        return pictures;
    }
    dump_frame(data);
    if let Err(e) = vpx.decode(data) {
        static WARNED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if WARNED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 8 {
            eprintln!("[movie] frame at {pts} us: {e}");
        }
    }
    while let Some(f) = vpx.next_frame() {
        pictures.push((f.width as i32 & !1, f.height as i32 & !1, f.to_nv12()));
    }
    pictures
}

/// `SWRC_MOVIE_DUMP=<file>`: every compressed video frame handed to the
/// decoder, appended as a little-endian u32 size and its bytes, for timing
/// the decoder on a title's movie (swrc-vpx's decode_bench example reads it).
fn dump_frame(data: &[u8]) {
    static FILE: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    let Some(f) = FILE.get_or_init(|| std::env::var_os("SWRC_MOVIE_DUMP").and_then(|p| std::fs::File::create(p).ok()).map(Mutex::new))
    else {
        return;
    };
    use std::io::Write;
    let mut f = f.lock().unwrap();
    let _ = f.write_all(&(data.len() as u32).to_le_bytes()).and_then(|_| f.write_all(data));
}

type Shared = Arc<Mutex<Dec>>;

fn decoders() -> &'static Mutex<HashMap<u64, Shared>> {
    static D: OnceLock<Mutex<HashMap<u64, Shared>>> = OnceLock::new();
    D.get_or_init(Default::default)
}

/// Whether a video decoder is playing (started and not stopped or
/// destroyed): Dragon Quest Monsters' 60 fps holds 30 while one does
/// (quirks.rs).
pub fn video_playing() -> bool {
    let all: Vec<Shared> = decoders().lock().unwrap().values().cloned().collect();
    all.iter().any(|d| {
        let g = d.lock().unwrap();
        g.started && !g.audio()
    })
}

fn of(c: &GuestCall) -> Option<Shared> {
    decoders().lock().unwrap().get(&c.arg(0)).cloned()
}

/// Input buffer sets of destroyed decoders, for the next ones (guest memory
/// the runtime hands out is never freed).
static INPUT_POOL: Mutex<Vec<[u64; INPUTS]>> = Mutex::new(Vec::new());

fn trace() -> bool {
    crate::env_flag!("SWRC_MOVIE_TRACE")
}

/// The address of SDK function `name` (cached; 0 if the title lacks it).
fn sym(c: &GuestCall, name: &'static str) -> u64 {
    static CACHE: Mutex<BTreeMap<&'static str, u64>> = Mutex::new(BTreeMap::new());
    if let Some(a) = CACHE.lock().unwrap().get(name) {
        return *a;
    }
    let a = c.symbol(name);
    if a == 0 {
        eprintln!("[movie] {name} not found");
    }
    CACHE.lock().unwrap().insert(name, a);
    a
}

/// `name`, or (SDK 1.3, whose Buffer accessors aren't const: Ultra Street
/// Fighter II) `alt`, without logging the first as missing.
fn sym_or(c: &GuestCall, name: &'static str, alt: &'static str) -> u64 {
    static CACHE: Mutex<BTreeMap<&'static str, u64>> = Mutex::new(BTreeMap::new());
    if let Some(a) = CACHE.lock().unwrap().get(name) {
        return *a;
    }
    let a = match c.symbol(name) {
        0 => sym(c, alt),
        a => a,
    };
    CACHE.lock().unwrap().insert(name, a);
    a
}

/// A MediaData key in guest memory (the SDK's setters keep the pointer only
/// for the call, but the getters compare strings: one copy per key).
fn key(c: &mut GuestCall, k: &str) -> u64 {
    static KEYS: Mutex<(BTreeMap<String, u64>, u64, u64)> = Mutex::new((BTreeMap::new(), 0, 0));
    let mut g = KEYS.lock().unwrap();
    if let Some(a) = g.0.get(k) {
        return *a;
    }
    if g.1 == 0 || g.2 + k.len() as u64 + 1 > 0x1000 {
        g.1 = c.alloc(0x1000);
        g.2 = 0;
    }
    let a = g.1 + g.2;
    let mut bytes = k.as_bytes().to_vec();
    bytes.push(0);
    c.write(a, &bytes);
    g.2 += (k.len() as u64 + 16) & !15;
    g.0.insert(k.to_string(), a);
    a
}

/// Signals event `which` of the decoder's DecoderEvents (0 input available,
/// 1 output available, 2 format changed, 3 error).
fn signal(c: &mut GuestCall, events: u64, which: u64) {
    if events == 0 {
        return;
    }
    let ev = c.rptr(events + crate::abi32::ptr_size() * which);
    if trace() {
        eprintln!("[movie] signal {which} (event {ev:x})");
    }
    if ev != 0 {
        let f = sym(c, "_ZN2nn2os11SignalEventEPNS0_9EventTypeE");
        c.call(f, &[ev]);
    }
}

/// Finds the kernel event inside nn::os::EventType. SDK EventType keeps its
/// readable and writable handles at +4 and +8; prefer the writable handle.
fn host_event(c: &GuestCall, events: u64, which: usize) -> Option<Arc<Event>> {
    let event_type = c.r64(events + 8 * which as u64);
    if event_type == 0 {
        return None;
    }
    let handles = [c.r32(event_type + 8), c.r32(event_type + 4)];
    let mut found = None;
    c.env.with_kernel(&mut |k| {
        found = handles.iter().find_map(|h| match k.get(*h) {
            Some(Object::Event(event)) => Some(event.clone()),
            _ => None,
        });
    });
    found
}

fn signal_host(event: &Option<Arc<Event>>, which: usize) {
    let Some(event) = event else { return };
    if trace() {
        eprintln!("[movie] signal {which} from decode thread");
    }
    event.signal();
    crate::host::wake();
}

fn title_paced_output_ready(d: &Dec, completed: bool) -> bool {
    completed && !d.decoded.is_empty()
}

// ---- decoding ----

/// One compressed frame in, zero or more frames out (onto `d.decoded`).
/// Decodes audio, or video without a decoder, in the caller's thread.
fn decode(d: &mut Dec, data: &[u8], pts: i64, flags: u32) {
    let push = |d: &mut Dec, f: Frame| d.push(f);
    if d.audio() {
        if let Some(v) = d.vorbis.as_mut()
            && !data.is_empty()
            && let Ok(pcm) = lewton::audio::read_audio_packet(&v.ident, &v.setup, data, &mut v.pwr)
        {
            let n = pcm.first().map_or(0, Vec::len);
            if n > 0 {
                let mut out = Vec::with_capacity(n * pcm.len() * 2);
                for i in 0..n {
                    for ch in &pcm {
                        out.extend_from_slice(&ch.get(i).copied().unwrap_or(0).to_le_bytes());
                    }
                }
                push(d, Frame { data: out, pts, flags: 0, rgba: None });
                d.frames += 1;
            }
        }
    } else if !data.is_empty() && d.width > 0 {
        // No decoder: black pictures, so the movie still runs its course.
        let (w, h) = (d.width as usize, d.height as usize);
        let mut nv12 = vec![16u8; w * h * 3 / 2];
        nv12[w * h..].fill(128);
        push(d, Frame { data: nv12, pts, flags: 0, rgba: None });
        d.frames += 1;
    }
    if flags & FLAG_EOS != 0 {
        d.push_eos(pts);
    }
}

// ---- the vtable ----

fn destroy(c: &mut GuestCall) {
    let me = c.arg(0);
    if let Some(d) = decoders().lock().unwrap().remove(&me) {
        let mut g = d.lock().unwrap();
        g.quit_worker();
        let inputs = g.inputs;
        drop(g);
        if inputs[0] != 0 {
            INPUT_POOL.lock().unwrap().push(inputs);
        }
    }
    c.wptr(me, 0);
}

fn destroy_delete(c: &mut GuestCall) {
    let me = c.arg(0);
    destroy(c);
    let del = sym(c, "_ZdlPv");
    c.call(del, &[me]);
}

/// The bytes of MediaData buffer entry `k` ("csd-0", ...): empty if none.
fn find_buffer(c: &mut GuestCall, md: u64, scratch: u64, k: &str) -> Vec<u8> {
    let find = sym(c, "_ZNK5movie9MediaData10FindBufferEPKcPPNS_6BufferE");
    let data = sym_or(c, "_ZNK5movie6Buffer4DataEv", "_ZN5movie6Buffer4DataEv");
    let size = sym_or(c, "_ZNK5movie6Buffer4SizeEv", "_ZN5movie6Buffer4SizeEv");
    c.wptr(scratch, 0);
    let kk = key(c, k);
    if md == 0 || c.call(find, &[md, kk, scratch]) & 1 == 0 {
        return Vec::new();
    }
    let buf = c.rptr(scratch);
    if buf == 0 {
        return Vec::new();
    }
    let p = c.call(data, &[buf]);
    let n = c.call(size, &[buf]) as u32 as usize;
    if p == 0 || n > 1 << 20 {
        return Vec::new();
    }
    c.read(p, n)
}

/// DEBUG: logs every entry of a MediaData through its Visitor interface
/// (each virtual slot logged with its raw arguments).
fn dump_media_data(c: &mut GuestCall, md: u64) {
    static VT: Mutex<u64> = Mutex::new(0);
    let visit = sym(c, "_ZNK5movie9MediaData5VisitERKNS0_7VisitorE");
    if visit == 0 || crate::abi32::is_32bit() {
        return;
    }
    let vt = {
        let mut g = VT.lock().unwrap();
        if *g == 0 {
            let at = c.alloc(0x1000);
            let mut bytes = vec![0u8; 16];
            for i in 0..24usize {
                let mut a = 0;
                c.env.with_kernel(&mut |k| {
                    a = k.hle.guest_fn(&format!("movie-visitor-{i}"), move |c: &mut GuestCall| {
                        let key = c.read(c.arg(1), 64);
                        let key = key
                            .split(|b| *b == 0)
                            .next()
                            .map(|k| String::from_utf8_lossy(k).into_owned())
                            .unwrap_or_default();
                        eprintln!(
                            "[movie] visitor slot {i}: key {key:?} x2 {:x} x3 {:x} x4 {:x} x5 {:x}",
                            c.arg(2),
                            c.arg(3),
                            c.arg(4),
                            c.arg(5),
                        );
                        c.ret(0);
                    })
                });
                bytes.extend_from_slice(&a.to_le_bytes());
            }
            c.write(at, &bytes);
            *g = at + 16;
        }
        *g
    };
    let obj = c.alloc(0x100);
    c.write(obj, &vt.to_le_bytes());
    c.call(visit, &[md, obj]);
}

fn configure(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    let (audio, scratch) = {
        let g = d.lock().unwrap();
        (g.audio(), g.scratch)
    };
    let md = c.arg(1);
    if trace() && md != 0 {
        dump_media_data(c, md);
    }
    if audio {
        let ident = find_buffer(c, md, scratch, "csd-0");
        let setup = find_buffer(c, md, scratch, "csd-1");
        let mut g = d.lock().unwrap();
        let v = lewton::header::read_header_ident(&ident).ok().and_then(|i| {
            let s = lewton::header::read_header_setup(&setup, i.audio_channels, (i.blocksize_0, i.blocksize_1)).ok()?;
            Some(Vorbis {
                ident: i,
                setup: s,
                pwr: lewton::audio::PreviousWindowRight::new(),
            })
        });
        if let Some(v) = &v {
            g.channels = v.ident.audio_channels as i32;
            g.rate = v.ident.audio_sample_rate as i32;
        }
        eprintln!(
            "[movie] Vorbis decoder {} ({} channels, {} Hz; headers {} + {} bytes)",
            if v.is_some() { "ready" } else { "failed" },
            g.channels,
            g.rate,
            ident.len(),
            setup.len()
        );
        g.vorbis = v;
        return c.ret(OK);
    }
    let find = sym(c, "_ZNK5movie9MediaData9FindInt32EPKcPi");
    let int = |c: &mut GuestCall, k: &str| {
        c.w32(scratch, 0);
        let kk = key(c, k);
        if md != 0 && c.call(find, &[md, kk, scratch]) & 1 != 0 {
            c.r32(scratch) as i32
        } else {
            0
        }
    };
    let (w, h) = (int(c, "width"), int(c, "height"));
    if d.lock().unwrap().kind == AVC {
        // Android's csd-0/csd-1 (SPS, PPS), or (Super Mario Odyssey's
        // MP4 extractor) the whole avcC record under "avcc".
        let mut csd: Vec<Vec<u8>> = ["csd-0", "csd-1"].iter().map(|k| find_buffer(c, md, scratch, k)).collect();
        if csd.iter().all(Vec::is_empty) {
            csd = vec![find_buffer(c, md, scratch, "avcc")];
        }
        if trace() {
            for (k, b) in csd.iter().enumerate() {
                eprintln!("[movie] csd-{k}: {} bytes {:02x?}", b.len(), &b[..b.len().min(32)]);
            }
        }
        let mut g = d.lock().unwrap();
        (g.width, g.height) = (w & !1, h & !1);
        g.quit_worker();
        g.drop_pending();
        let (bw, bh) = (g.width, g.height);
        g.worker = spawn_worker(
            &d,
            Box::new(move || {
                let parts: Vec<&[u8]> = csd.iter().map(Vec::as_slice).collect();
                match crate::h264::H264::new(&parts) {
                    Some(a) => {
                        eprintln!("[movie] configure {w}x{h}: H.264 with {}", a.backend());
                        VideoDec::Avc(a)
                    }
                    None => {
                        eprintln!("[movie] configure {w}x{h}: no H.264 decoder on this system: black pictures");
                        VideoDec::Black(bw, bh)
                    }
                }
            }),
        );
        return c.ret(OK);
    }
    let mut g = d.lock().unwrap();
    (g.width, g.height) = (w & !1, h & !1);
    let codec = if g.kind == VP8 { swrc_vpx::Codec::Vp8 } else { swrc_vpx::Codec::Vp9 };
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 8)) as u32;
    g.quit_worker();
    g.drop_pending();
    g.worker = swrc_vpx::Decoder::new(codec, threads).and_then(|vpx| spawn_worker(&d, Box::new(move || VideoDec::Vpx(vpx))));
    eprintln!(
        "[movie] configure {w}x{h}, output format {}: {codec:?} decoder {} (libvpx {} {}, {threads} threads)",
        g.out_format,
        if g.worker.is_some() { "ready" } else { "failed" },
        swrc_vpx::version(),
        swrc_vpx::simd_level()
    );
    c.ret(OK);
}

fn register_client_events(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    if c.arg(1) == 0 {
        return c.ret(INVALID);
    }
    let events = c.arg(1);
    let host_events = std::array::from_fn(|which| host_event(c, events, which));
    let mut g = d.lock().unwrap();
    g.events = events;
    g.host_events = host_events;
    c.ret(OK);
}

/// Fills MediaData `md` with the output format.
fn output_format(c: &mut GuestCall, d: &Shared, md: u64) {
    let set32 = sym(c, "_ZN5movie9MediaData8SetInt32EPKci");
    let rect = sym(c, "_ZN5movie9MediaData7SetRectEPKciiii");
    let setstr = sym(c, "_ZN5movie9MediaData9SetStringEPKcS2_");
    let (audio, kind, w, h, ch, rate) = {
        let g = d.lock().unwrap();
        (g.audio(), g.kind, g.width, g.height, g.channels, g.rate)
    };
    let set = |c: &mut GuestCall, k: &str, v: i32| {
        let kk = key(c, k);
        c.call(set32, &[md, kk, v as u32 as u64]);
    };
    if audio {
        let (km, kv) = (key(c, "mime"), key(c, "audio/raw"));
        c.call(setstr, &[md, km, kv]);
        set(c, "channel-count", ch);
        set(c, "sample-rate", rate);
        return;
    }
    let (km, kv) = (key(c, "mime"), key(c, match kind {
        VP8 => "video/x-vnd.on2.vp8",
        AVC => "video/avc",
        _ => "video/x-vnd.on2.vp9",
    }));
    c.call(setstr, &[md, km, kv]);
    set(c, "width", w);
    set(c, "height", h);
    set(c, "stride", w);
    set(c, "slice-height", h);
    // The NV12 layout, as NnCodec describes its pictures: Link's Awakening
    // reads the plane offsets and strides (without them: a black movie);
    // Animal Crossing only the size.
    set(c, "nv12-width", w);
    set(c, "nv12-height", h);
    set(c, "nv12-y-offset", 0);
    set(c, "nv12-y-stride", w);
    set(c, "nv12-uv-offset", w * h);
    set(c, "nv12-uv-stride", w);
    set(c, "nv12-y-alignment", 1);
    set(c, "nv12-uv-alignment", 1);
    set(c, "nv12-y-stride-alignment", 1);
    set(c, "nv12-uv-stride-alignment", 1);
    set(c, "nv12-hw-bufSize", w * h * 3 / 2);
    set(c, "nv12-colorspace", 0);
    // Inclusive, as in Android.
    let kc = key(c, "crop");
    c.call(rect, &[md, kc, 0, 0, (w - 1) as u32 as u64, (h - 1) as u32 as u64]);
}

fn get_output_format(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    if c.arg(1) == 0 {
        return c.ret(INVALID);
    }
    output_format(c, &d, c.arg(1));
    c.ret(OK);
}

fn start(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    let (events, missing) = {
        let g = d.lock().unwrap();
        (g.events, g.inputs.contains(&0))
    };
    if missing {
        let inputs = INPUT_POOL
            .lock()
            .unwrap()
            .pop()
            .unwrap_or_else(|| std::array::from_fn(|_| c.alloc(INPUT_CAPACITY)));
        // An input the title cannot fill reads as the end of the stream (it
        // gets an empty buffer): fail Start instead, loudly.
        if inputs.contains(&0) {
            eprintln!("[movie] could not allocate the input buffers: {inputs:x?}");
            return c.ret(INVALID);
        }
        d.lock().unwrap().inputs = inputs;
    }
    {
        let mut g = d.lock().unwrap();
        g.started = true;
        g.eos = false;
        g.eos_sent = false;
        g.play_start = None;
        g.last_copy = None;
        g.first_pts = 0;
        (g.sent, g.frames, g.acquired, g.copied, g.released) = (0, 0, 0, 0, 0);
        g.reset_outputs();
    }
    signal(c, events, 0);
    c.ret(OK);
}

/// Flush, and Reset: everything in flight dropped.
fn flush(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    let mut g = d.lock().unwrap();
    // The first few video flushes are logged (a title seeks when its clock
    // gets ahead: Theatrhythm's opening after a 300 ms stall); with
    // SWRC_MOVIE_TRACE every flush, and the inputs and pictures after it.
    static FLUSHES_LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if (!g.audio() && FLUSHES_LOGGED.fetch_add(1, Ordering::Relaxed) < 16) || trace() {
        eprintln!(
            "[movie] {} flush after {} sent, {} decoded, {} queued, {} with the thread; inputs free {} held {}, outputs free {}",
            if g.audio() { "audio" } else { "video" },
            g.sent,
            g.frames,
            g.decoded.len(),
            g.pending,
            g.free_inputs.len(),
            g.held_inputs.len(),
            g.free_outputs.len()
        );
    }
    if trace() {
        g.log_after_flush = 12;
    }
    g.drop_pending();
    g.decoded.clear();
    g.active.clear();
    g.current = Frame::default();
    g.play_start = None;
    g.last_copy = None;
    g.first_pts = 0;
    (g.sent, g.frames, g.acquired, g.copied, g.released) = (0, 0, 0, 0, 0);
    g.eos = false;
    g.eos_sent = false;
    g.reset_outputs();
    drop(g);
    c.ret(OK);
}

fn stop(c: &mut GuestCall) {
    if let Some(d) = of(c) {
        d.lock().unwrap().started = false;
    }
    flush(c);
}

/// (int* index, int* remaining)
fn acquire_input_buffer_index(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    let (pi, pr) = (c.arg(1), c.arg(2));
    if pi == 0 || pr == 0 {
        return c.ret(INVALID);
    }
    c.w32(pi, u32::MAX);
    c.w32(pr, 0);
    let mut g = d.lock().unwrap();
    if !g.started || g.eos {
        return c.ret(NO_BUFFER);
    }
    let Some(i) = g.free_inputs.pop_front() else { return c.ret(NO_BUFFER) };
    let remaining = g.free_inputs.len() as u32;
    drop(g);
    c.w32(pi, i as u32);
    c.w32(pr, remaining);
    c.ret(OK);
}

/// (int index, Buffer*)
fn get_input_buffer(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    let (i, buf) = (c.arg(1) as i32, c.arg(2));
    let at = d.lock().unwrap().inputs.get(i as usize).copied().unwrap_or(0);
    if buf == 0 || i < 0 || at == 0 {
        eprintln!("[movie] GetInputBuffer({i}): no buffer (at {at:x})");
        return c.ret(INVALID);
    }
    // (void*, size_t): size_t mangles as `j` in a 32-bit program.
    let set_data = if crate::abi32::is_32bit() {
        sym(c, "_ZN5movie6Buffer18SetDataAndCapacityEPvj")
    } else {
        sym(c, "_ZN5movie6Buffer18SetDataAndCapacityEPvm")
    };
    let set_range = sym(c, "_ZN5movie6Buffer8SetRangeEii");
    c.call(set_data, &[buf, at, INPUT_CAPACITY]);
    c.call(set_range, &[buf, 0, 0]);
    c.ret(OK);
}

/// (int index, int offset, int size, int64 presentation time (us), u32 flags)
fn send_input_buffer_for_decode(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    let (i, offset, size) = (c.arg(1) as i32, c.arg(2) as i32, c.arg(3) as i32);
    let (pts, mut flags) = (c.arg(4) as i64, c.arg(5) as u32);
    // SWRC_MOVIE_END_US=<microseconds>: every movie ends there (the input at
    // that time is marked end of stream). Testing only: a long opening that
    // can't be skipped otherwise eats most of a test run.
    static END_US: std::sync::OnceLock<Option<i64>> = std::sync::OnceLock::new();
    if let Some(end) = *END_US.get_or_init(|| std::env::var("SWRC_MOVIE_END_US").ok().and_then(|v| v.parse().ok()))
        && pts >= end
    {
        flags |= FLAG_EOS;
    }
    if i < 0 || i as usize >= INPUTS || offset < 0 || size < 0 || offset as u64 + size as u64 > INPUT_CAPACITY {
        return c.ret(INVALID);
    }
    // Gentle backpressure on the audio demuxer while playing: the decoded
    // queue stays bounded, and Skip never blocks. (Video is bounded by its
    // inputs: one comes back per picture consumed.)
    for _ in 0..16 {
        {
            let g = d.lock().unwrap();
            if !g.started || g.eos || !g.audio() || g.released == 0 || g.decoded.len() < 24 {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let at = d.lock().unwrap().inputs[i as usize];
    let data = c.read(at + offset as u64, size as usize);
    if trace() {
        let n = data.len().min(24);
        eprintln!("[movie] input {i}: {size} bytes at {pts} us, flags {flags:#x}: {:02x?}", &data[..n]);
    }
    let (format_changed, output, input_back, events) = {
        let mut g = d.lock().unwrap();
        if !g.started {
            return c.ret(OK);
        }
        let before = g.decoded.len();
        let worker = if g.audio() { None } else { g.worker.clone() };
        let completion = if title_paced() && worker.is_some() { Some(Arc::new(JobCompletion::new())) } else { None };
        match &worker {
            // Video goes to its thread: the title's feeder carries on.
            Some(w) => {
                g.pending += 1;
                let generation = g.generation;
                w.jobs.lock().unwrap().queue.push_back(Job { data, pts, flags, generation, completion: completion.clone() });
                w.wake.notify_one();
            }
            None => decode(&mut g, &data, pts, flags),
        }
        if g.log_after_flush > 0 && !g.sent.is_multiple_of(300) {
            g.log_after_flush -= 1;
            eprintln!(
                "[movie] after flush: input {} (index {i}): {size} bytes at {pts} us, flags {flags:#x}; {} decoded, {} queued, {} with the thread, inputs free {}",
                g.sent,
                g.frames,
                g.decoded.len(),
                g.pending,
                g.free_inputs.len()
            );
        }
        if g.sent.is_multiple_of(300) {
            eprintln!(
                "[movie] {} input {}: {size} bytes at {pts} us, flags {flags:#x}; {} frames decoded, {} waiting",
                if g.audio() { "audio" } else { "video" },
                g.sent,
                g.frames,
                g.decoded.len() + g.pending
            );
        }
        g.sent += 1;
        let mut completed = completion.is_none();
        if let Some(completion) = &completion {
            drop(g);
            completed = completion.wait(Duration::from_millis(100));
            if !completed {
                eprintln!("[movie] title-paced decode at {pts} us did not finish within 100 ms; continuing asynchronously");
            }
            g = d.lock().unwrap();
            if !g.started {
                return c.ret(OK);
            }
        // The first picture is waited for: the title takes none before it.
        } else if worker.is_some() && g.current.data.is_empty() {
            drop(g);
            for _ in 0..200 {
                std::thread::sleep(Duration::from_millis(2));
                let w = d.lock().unwrap();
                if !w.started || !w.current.data.is_empty() || w.pending == 0 {
                    break;
                }
            }
            g = d.lock().unwrap();
            if !g.started {
                return c.ret(OK);
            }
        }
        let grew = if title_paced() {
            title_paced_output_ready(&g, completed)
        } else {
            g.decoded.len() > before || (worker.is_some() && !g.current.data.is_empty())
        };
        let output = grew && !g.free_outputs.is_empty() && !g.eos_sent;
        let mut format_changed = false;
        if grew && !g.format_sent && (g.width != 0 || g.channels != 0) {
            g.format_sent = true;
            format_changed = true;
        }
        if flags & FLAG_EOS != 0 {
            g.eos = true;
            if trace() {
                eprintln!(
                    "[movie] {} input {}: end of stream at {pts} us",
                    if g.audio() { "audio" } else { "video" },
                    g.sent
                );
            }
        }
        g.held_inputs.push_back(i);
        let input_back = g.return_inputs() && g.started && !g.eos;
        (format_changed, output, input_back, g.events)
    };
    if format_changed {
        signal(c, events, 2);
    }
    if output {
        signal(c, events, 1);
    }
    if input_back {
        signal(c, events, 0);
    }
    c.ret(OK);
}

/// (int* index, int64* presentation time, u32* flags, int* remaining)
fn acquire_output_buffer_index(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    let (pi, pp, pf, pr) = (c.arg(1), c.arg(2), c.arg(3), c.arg(4));
    if pi == 0 || pp == 0 || pf == 0 || pr == 0 {
        return c.ret(INVALID);
    }
    c.w32(pi, u32::MAX);
    c.w64(pp, 0);
    c.w32(pf, 0);
    c.w32(pr, 0);
    // SWRC_MOVIE_HITCH=<outputs taken>:<ms>[,...] (debugging): the video's
    // thread stops that long once, as on a busy PC.
    if let Some(v) = crate::envs::var("SWRC_MOVIE_HITCH") {
        let (audio, acquired) = {
            let g = d.lock().unwrap();
            (g.audio(), g.acquired)
        };
        if !audio {
            for one in v.split(',') {
                if let Some((at, ms)) = one.split_once(':')
                    && at.parse::<u64>().ok() == Some(acquired)
                    && let Ok(ms) = ms.parse::<u64>()
                {
                    static DONE: Mutex<Vec<String>> = Mutex::new(Vec::new());
                    if DONE.lock().unwrap().iter().any(|o| o == one) {
                        continue;
                    }
                    DONE.lock().unwrap().push(one.to_string());
                    eprintln!("[movie] test hitch of {ms} ms at output {acquired}");
                    std::thread::sleep(Duration::from_millis(ms));
                }
            }
        }
    }
    let mut g = d.lock().unwrap();
    if !g.started || g.free_outputs.is_empty() || g.eos_sent {
        return c.ret(NO_OUTPUT_BUFFER);
    }
    let (idx, pts, flags, remaining);
    let mut input_back = false;
    if g.audio() || title_paced() {
        let Some(front) = g.decoded.front() else { return c.ret(NO_OUTPUT_BUFFER) };
        if front.flags & FLAG_EOS != 0 {
            // The end only once every earlier buffer is back.
            if g.free_outputs.len() < g.max_outputs() {
                return c.ret(NO_OUTPUT_BUFFER);
            }
            g.eos_sent = true;
        }
        let f = g.decoded.pop_front().unwrap();
        idx = g.free_outputs.pop_front().unwrap();
        (pts, flags) = (f.pts, f.flags);
        let mut r = g.free_outputs.len().min(g.decoded.len()) as u32;
        if g.decoded.front().is_some_and(|f| f.flags & FLAG_EOS != 0) && g.free_outputs.len() < g.max_outputs() {
            r = 0;
        }
        remaining = if flags & FLAG_EOS != 0 { 0 } else { r };
        g.active.insert(idx, f);
        input_back = g.return_inputs() && !g.eos;
    } else {
        if g.decoded.is_empty() && g.current.data.is_empty() {
            return c.ret(NO_OUTPUT_BUFFER);
        }
        // The end once the last picture has had its time on screen.
        if g.decoded.front().is_some_and(|f| f.flags & FLAG_EOS != 0)
            && let Some(now) = g.elapsed_us()
            && now >= g.current.pts + 16_000
        {
            let f = g.decoded.pop_front().unwrap();
            let i = g.free_outputs.pop_front().unwrap();
            g.eos_sent = true;
            g.acquired += 1;
            let p = f.pts;
            g.active.insert(i, f);
            drop(g);
            if trace() {
                eprintln!("[movie] video output {i}: pts {p} end of stream");
            }
            c.w32(pi, i as u32);
            c.w64(pp, p as u64);
            c.w32(pf, FLAG_EOS);
            c.w32(pr, 0);
            return c.ret(OK);
        }
        // A title that takes frames without copying them (Mario Golf's
        // Golf Adventure opening movie: it starts at 131.7 s into its file
        // and drops what it is handed until the times move on) starts the
        // clock here (a quirk, set_clock_on_acquire); others start it at
        // their first copy.
        if CLOCK_ON_ACQUIRE.load(Ordering::Relaxed)
            && g.play_start.is_none()
            && g.last_copy.is_none()
            && g.acquired >= 2
        {
            g.play_start = Some(Instant::now());
            if g.decoded.front().is_some_and(|f| f.flags & FLAG_EOS == 0) {
                let f = g.decoded.pop_front().unwrap();
                g.first_pts = f.pts;
                g.current = f;
            } else {
                g.first_pts = g.current.pts;
            }
        }
        if g.play_start.is_some() && g.last_copy.is_none() {
            let at = g.elapsed_us().unwrap_or(0);
            while g.decoded.front().is_some_and(|f| f.flags & FLAG_EOS == 0 && f.pts <= at) {
                g.current = g.decoded.pop_front().unwrap();
            }
            input_back = g.return_inputs() && g.started && !g.eos;
        }
        idx = g.free_outputs.pop_front().unwrap();
        pts = g.current.pts.max(g.elapsed_us().unwrap_or(i64::MIN));
        flags = 0;
        remaining = g.free_outputs.len() as u32;
        g.active.insert(
            idx,
            Frame {
                data: Vec::new(),
                pts,
                flags: 0,
                rgba: None,
            },
        );
    }
    g.acquired += 1;
    let audio = g.audio();
    let events = g.events;
    drop(g);
    if trace() {
        eprintln!(
            "[movie] {} output {idx}: pts {pts} flags {flags:#x} remaining {remaining}",
            if audio { "audio" } else { "video" }
        );
    }
    if input_back {
        signal(c, events, 0);
    }
    c.w32(pi, idx as u32);
    c.w64(pp, pts as u64);
    c.w32(pf, flags);
    c.w32(pr, remaining);
    c.ret(OK);
}

/// (int index, Buffer* out): the frame copied into the title's buffer.
/// Logs `msg` once per `key`.
fn report_once(c: &mut GuestCall, key: &str, msg: impl FnOnce() -> String) {
    let mut first = false;
    c.env.with_kernel(&mut |k| first = k.hle.first_report(key));
    if first {
        eprintln!("{}", msg());
    }
}

/// An NV12 picture of `pw` x `ph` (luma plane, then interleaved chroma at
/// half resolution) as `tw` x `th` rows of RGBA8 (or BGRA8), BT.601 limited
/// range; the picture is placed at the top left, the rest black.
fn nv12_to_rgba(nv12: &[u8], pw: usize, ph: usize, tw: usize, th: usize, bgra: bool) -> Vec<u8> {
    let mut out = vec![0u8; tw * th * 4];
    let uv0 = pw * ph;
    if nv12.len() < uv0 + (pw / 2) * (ph / 2) * 2 {
        return out;
    }
    let (rows, cols) = (ph.min(th), pw.min(tw));
    let convert = |y0: usize, band: &mut [u8]| {
        for (dy, row) in band.chunks_exact_mut(tw * 4).enumerate() {
            let y = y0 + dy;
            if y >= rows {
                break;
            }
            let luma = &nv12[y * pw..y * pw + cols];
            let chroma = &nv12[uv0 + (y / 2) * pw..uv0 + (y / 2) * pw + cols];
            if bgra {
                convert_row::<true>(luma, chroma, &mut row[..cols * 4]);
            } else {
                convert_row::<false>(luma, chroma, &mut row[..cols * 4]);
            }
            for px in row[cols * 4..].as_chunks_mut::<4>().0 {
                px[3] = 255;
            }
        }
    };
    // A big picture in row bands, a thread each: a 1080p picture took 15 ms
    // on one Steam Deck core.
    let threads = if rows * cols >= 1 << 19 { std::thread::available_parallelism().map_or(1, |n| n.get().min(4)) } else { 1 };
    let band = (rows.div_ceil(threads) + 1) & !1;
    if threads == 1 || band >= rows {
        convert(0, &mut out[..rows * tw * 4]);
    } else {
        let convert = &convert;
        std::thread::scope(|s| {
            for (i, b) in out[..rows * tw * 4].chunks_mut(band * tw * 4).enumerate() {
                s.spawn(move || convert(i * band, b));
            }
        });
    }
    out
}

/// One row of NV12 to RGBA8 (or BGRA8), BT.601 limited range; the two
/// pixels of a chroma sample share its terms.
fn convert_row<const BGRA: bool>(luma: &[u8], chroma: &[u8], out: &mut [u8]) {
    for ((l, c), o) in luma.chunks(2).zip(chroma.chunks(2)).zip(out.chunks_mut(8)) {
        let (u, v) = (c[0] as i32 - 128, c.get(1).map_or(0, |&v| v as i32 - 128));
        let (ru, gu, bu) = (409 * v + 128, -100 * u - 208 * v + 128, 516 * u + 128);
        for (&y, px) in l.iter().zip(o.chunks_exact_mut(4)) {
            let yy = 298 * (y as i32 - 16);
            let r = ((yy + ru) >> 8).clamp(0, 255) as u8;
            let g = ((yy + gu) >> 8).clamp(0, 255) as u8;
            let b = ((yy + bu) >> 8).clamp(0, 255) as u8;
            px.copy_from_slice(&if BGRA { [b, g, r, 255] } else { [r, g, b, 255] });
        }
    }
}

fn get_output_buffer(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    let (i, buf) = (c.arg(1) as i32, c.arg(2));
    if buf == 0 {
        return c.ret(INVALID);
    }
    let base = sym_or(c, "_ZNK5movie6Buffer4BaseEv", "_ZN5movie6Buffer4BaseEv");
    let capacity = sym_or(c, "_ZNK5movie6Buffer8CapacityEv", "_ZN5movie6Buffer8CapacityEv");
    let set_range = sym(c, "_ZN5movie6Buffer8SetRangeEii");
    let dst = c.call(base, &[buf]);
    let cap = c.call(capacity, &[buf]) as usize;
    let mut input_back = None;
    let mut rgba = None;
    let bytes = {
        let mut g = d.lock().unwrap();
        if !g.active.contains_key(&i) {
            return c.ret(INVALID);
        }
        // Copied, not moved: the title may ask for the same buffer again.
        let data = if g.audio() {
            g.active[&i].data.clone()
        } else {
            let now = Instant::now();
            g.last_copy = Some(now);
            if title_paced() {
                // The picture handed out with this buffer.
                if let Some(f) = g.active.get(&i) {
                    let f = Frame {
                        data: f.data.clone(),
                        pts: f.pts,
                        flags: f.flags,
                        rgba: f.rgba.clone(),
                    };
                    if !f.data.is_empty() {
                        g.current = f;
                    }
                }
            } else if g.play_start.is_none() {
                g.play_start = Some(now);
                if g.decoded.front().is_some_and(|f| f.flags & FLAG_EOS == 0) {
                    let f = g.decoded.pop_front().unwrap();
                    g.first_pts = f.pts;
                    g.current = f;
                } else {
                    g.first_pts = g.current.pts;
                }
            } else {
                let at = g.elapsed_us().unwrap_or(0);
                while g.decoded.front().is_some_and(|f| f.flags & FLAG_EOS == 0 && f.pts <= at) {
                    g.current = g.decoded.pop_front().unwrap();
                }
            }
            if g.return_inputs() && g.started && !g.eos {
                input_back = Some(g.events);
            }
            // The converted picture (texture rows) when the decode thread
            // made one; the NV12 picture is not copied then.
            if (cap == 8 || (g.out_format == 3 && !g.sdk13)) && g.current.rgba.is_some() {
                rgba = g.current.rgba.clone();
                Vec::new()
            } else {
                g.current.data.clone()
            }
        };
        // Output format 3 (Link's Awakening): the title's Buffer wraps an
        // NVNtexture (8 bytes: its address); the decoder blits the picture
        // into that texture. Format 4 (Animal Crossing): the picture is
        // copied into the title's buffer. Skyward Sword HD's texture Buffer
        // says its capacity is the texture's size (1920x1080x4): copied
        // there, the NV12 picture overwrote the extractor thread's
        // ThreadType, and its next allocation crashed.
        let len = if g.audio() { data.len() } else { g.current.data.len() };
        let to_texture = !g.audio() && (cap as u64 == crate::abi32::ptr_size() || (g.out_format == 3 && !g.sdk13)) && len > 8;
        let (pw, ph) = (g.width.max(0) as usize, g.height.max(0) as usize);
        let n = if to_texture || cap == 0 { len } else { len.min(cap) };
        if g.copied.is_multiple_of(300) {
            eprintln!(
                "[movie] {} frame {} -> buffer {dst:x} (capacity {cap}, {n} of {} bytes); {} sent, {} decoded, {} acquired, {} released",
                if g.audio() { "audio" } else { "video" },
                g.copied,
                len,
                g.sent,
                g.frames,
                g.acquired,
                g.released
            );
        }
        g.copied += 1;
        let mut data = data;
        data.truncate(n);
        (data, to_texture, pw, ph)
    };
    let (bytes, to_texture, pw, ph) = bytes;
    if let Some(events) = input_back {
        signal(c, events, 0);
    }
    if to_texture {
        let mut info = None;
        c.env.with_kernel(&mut |k| info = crate::nvn::texture_info(k, dst));
        let Some((tw, th, format)) = info else {
            report_once(c, "movie:no-texture", || {
                format!("[movie] output buffer at {dst:x} is not a texture; the movie stays black")
            });
            c.call(set_range, &[buf, 0, 0]);
            return c.ret(OK);
        };
        let bgra = matches!(format, 0x99..=0x9C);
        let blit: Blit = (tw as usize, th as usize, bgra);
        let rows = match rgba {
            Some((b, rows)) if b == blit => rows,
            _ => {
                // The first picture (or a new texture): converted here, the
                // next ones on the decode thread.
                let nv12 = if bytes.is_empty() { d.lock().unwrap().current.data.clone() } else { bytes };
                Arc::new(nv12_to_rgba(&nv12, pw, ph, blit.0, blit.1, blit.2))
            }
        };
        {
            let mut g = d.lock().unwrap();
            if g.blit != Some(blit) {
                g.blit = Some(blit);
            }
        }
        let mut r = Ok(());
        c.env.with_kernel(&mut |k| r = crate::nvn::write_texture_rows(k, dst, &rows));
        if let Err(e) = r {
            report_once(c, &format!("movie:blit:{e}"), || {
                format!("[movie] picture blit into texture {dst:x} ({tw}x{th} format 0x{format:x}): {e}")
            });
        }
        // The title waits on the Buffer's NVNsync for the blit: fenced to
        // the work queued so far, as nvnQueueFenceSync does.
        let get_sync = sym(c, "_ZNK5movie6Buffer10GetNvnSyncEv");
        if get_sync != 0 {
            let sync = c.call(get_sync, &[buf]);
            if sync != 0 {
                c.w32(sync + 4, 1);
                c.w64(sync + 8, crate::nvn::last_job());
            }
        }
        c.call(set_range, &[buf, 0, 0]);
        return c.ret(OK);
    }
    if !bytes.is_empty() && dst != 0 {
        c.write(dst, &bytes);
    }
    c.call(set_range, &[buf, 0, bytes.len() as u64]);
    c.ret(OK);
}

/// (int index)
fn release_output_buffer_index(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    let i = c.arg(1) as i32;
    let (avail, events) = {
        let mut g = d.lock().unwrap();
        if g.active.remove(&i).is_some() {
            g.free_outputs.push_back(i);
            g.released += 1;
        }
        if !g.started {
            return c.ret(OK);
        }
        let avail = if g.audio() || title_paced() {
            !g.eos_sent
                && !g.free_outputs.is_empty()
                && g.decoded
                    .front()
                    .is_some_and(|f| f.flags & FLAG_EOS == 0 || g.free_outputs.len() >= g.max_outputs())
        } else {
            !g.eos_sent && (!g.decoded.is_empty() || !g.current.data.is_empty()) && !g.free_outputs.is_empty()
        };
        (avail, g.events)
    };
    if avail {
        signal(c, events, 1);
    }
    c.ret(OK);
}

/// (int* size, int* count)
fn get_output_buffer_size(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    let (ps, pn) = (c.arg(1), c.arg(2));
    if ps == 0 || pn == 0 {
        return c.ret(INVALID);
    }
    let (size, count) = {
        let g = d.lock().unwrap();
        let (w, h) = (if g.width > 0 { g.width } else { 1920 }, if g.height > 0 { g.height } else { 1080 });
        (if g.audio() { 0x2000 * g.channels.max(1) } else { w * h * 3 / 2 }, g.max_outputs())
    };
    c.w32(ps, size as u32);
    c.w32(pn, count as u32);
    c.ret(OK);
}

fn get_last_error(c: &mut GuestCall) {
    c.ret(OK);
}

/// (int index, Buffer*, MediaData*)
fn get_output_buffer_with_format(c: &mut GuestCall) {
    let (d, md) = (of(c), c.arg(3));
    get_output_buffer(c);
    if c.cpu.x[0] == OK
        && md != 0
        && let Some(d) = d
    {
        output_format(c, &d, md);
        c.ret(OK);
    }
}

/// (int index, MediaData*)
fn get_output_buffer_format(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    if c.arg(2) == 0 {
        return c.ret(INVALID);
    }
    output_format(c, &d, c.arg(2));
    c.ret(OK);
}

type Slot = (&'static str, fn(&mut GuestCall));

/// movie::Decoder's virtual functions after the address point, in order.
const SLOTS: [Slot; 19] = [
    ("movie::Decoder::~Decoder", destroy),
    ("movie::Decoder::~Decoder(deleting)", destroy_delete),
    ("movie::Decoder::Configure", configure),
    ("movie::Decoder::RegisterClientEvents", register_client_events),
    ("movie::Decoder::GetOutputFormat", get_output_format),
    ("movie::Decoder::Start", start),
    ("movie::Decoder::Stop", stop),
    ("movie::Decoder::Reset", flush),
    ("movie::Decoder::Flush", flush),
    ("movie::Decoder::AcquireInputBufferIndex", acquire_input_buffer_index),
    ("movie::Decoder::GetInputBuffer", get_input_buffer),
    ("movie::Decoder::SendInputBufferForDecode", send_input_buffer_for_decode),
    ("movie::Decoder::AcquireOutputBufferIndex", acquire_output_buffer_index),
    ("movie::Decoder::GetOutputBuffer", get_output_buffer),
    ("movie::Decoder::GetOutputBufferSize", get_output_buffer_size),
    ("movie::Decoder::ReleaseOutputBufferIndex", release_output_buffer_index),
    ("movie::Decoder::GetLastError", get_last_error),
    ("movie::Decoder::GetOutputBuffer(format)", get_output_buffer_with_format),
    ("movie::Decoder::GetOutputBufferFormat", get_output_buffer_format),
];

/// Our vtable in guest memory (its address point), made once.
fn vtable(c: &mut GuestCall) -> u64 {
    static VT: Mutex<u64> = Mutex::new(0);
    let mut g = VT.lock().unwrap();
    if *g != 0 {
        return *g;
    }
    let at = c.alloc(0x1000);
    let mut addrs = Vec::new();
    for (name, f) in SLOTS {
        let mut a = 0;
        c.env.with_kernel(&mut |k| {
            a = k.hle.guest_fn(name, move |c: &mut GuestCall| {
                if trace() {
                    eprintln!("[movie] {}({:x}, {:x}, {:x}) from {:x}", c.name, c.arg(0), c.arg(1), c.arg(2), c.cpu.x[30]);
                }
                f(c);
                if trace() {
                    eprintln!("[movie]   -> {:x}", c.cpu.x[0]);
                }
            })
        });
        addrs.push(a);
    }
    // Offset to top and typeinfo (none: the title uses no RTTI on it),
    // then the slots: pointer-sized.
    let w = crate::abi32::ptr_size() as usize;
    let mut bytes = vec![0u8; 2 * w];
    for a in addrs {
        bytes.extend_from_slice(&a.to_le_bytes()[..w]);
    }
    c.write(at, &bytes);
    *g = at + 2 * w as u64;
    *g
}

/// Decoder(DecoderType, DecoderOutputFormat, DecoderMode, int priority).
fn construct(c: &mut GuestCall) {
    let (me, kind, format) = (c.arg(0), c.arg(1) as u32, c.arg(2) as u32);
    // A 32-bit program (pointers 4 bytes: the object, vtable and DecoderEvents
    // slots below follow `ptr_size`) gets this decoder too, untested so far;
    // SWRC_MOVIE32=0 leaves it the SDK's.
    if crate::abi32::is_32bit() && crate::envs::var("SWRC_MOVIE32").is_some_and(|v| v == "0") {
        if !NOTED_32.swap(true, Ordering::Relaxed) {
            eprintln!("[movie] 32-bit program: decoder type {kind} left to the SDK (SWRC_MOVIE32=0)");
        }
        return c.decline();
    }
    let avc = kind == AVC && !crate::envs::var("SWRC_MOVIE_AVC").is_some_and(|v| v == "0");
    if !matches!(kind, VP8 | VP9 | VORBIS) && !avc {
        eprintln!("[movie] decoder type {kind}: the SDK's own");
        return c.decline();
    }
    let sdk13 = SDK13_CTORS.contains(&c.name);
    if kind != VORBIS && format != 4 && !(sdk13 && format == 3) {
        eprintln!("[movie] video output format {format} asked; NV12 (4) given");
    }
    if kind == VORBIS && format != 1 {
        eprintln!("[movie] audio output format {format} asked; PCM16 (1) given");
    }
    let vt = vtable(c);
    let scratch = c.alloc(0x1000);
    let d = Dec {
        kind,
        out_format: format,
        scratch,
        sdk13,
        ..Default::default()
    };
    c.wptr(me, vt);
    c.wptr(me + crate::abi32::ptr_size(), 0);
    decoders().lock().unwrap().insert(me, Arc::new(Mutex::new(d)));
}

/// SWRC_OBSERVE=name,name,...: logs each call of those `hle_try` functions
/// with its arguments and result (the original runs: a call from inside
/// the handler is declined). For finding why a library gives up.
fn observe(c: &mut GuestCall) {
    thread_local! {
        /// The function this thread is about to run the original of: its
        /// own `hle_try` check declines once (nested observed calls log).
        static PENDING: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }
    let me = c.symbol(c.name);
    if PENDING.with(|p| p.get()) == me {
        PENDING.with(|p| p.set(0));
        return c.decline();
    }
    let args: [u64; 4] = std::array::from_fn(|i| c.arg(i));
    PENDING.with(|p| p.set(me));
    let r = c.call(me, &args);
    PENDING.with(|p| p.set(0));
    // Out-parameters of DataSourceReader::Length(total*, available*).
    let outs = if c.name.contains("Length") {
        format!(" [{:x}, {:x}]", c.r64(args[1]), c.r64(args[2]))
    } else if c.name.contains("TrackIndex") || c.name.contains("approxDataRemaining") || c.name.contains("CurrentSampleIndex") {
        format!(" [{:x}]", c.r64(args[1]))
    } else {
        String::new()
    };
    eprintln!(
        "[observe] {}({:x}, {:x}, {:x}, {:x}) = {:x}{outs}",
        c.name, args[0], args[1], args[2], args[3], r
    );
    c.ret(r);
}

pub fn install(h: &mut Hle) {
    for name in CTORS {
        h.register_guest(name, construct);
    }
    for (name, f) in METHODS {
        h.register_guest(name, move |c: &mut GuestCall| {
            if of(c).is_none() {
                return c.decline();
            }
            if trace() {
                eprintln!("[movie] {}({:x}, {:x}, {:x}) from {:x}", c.name, c.arg(0), c.arg(1), c.arg(2), c.cpu.x[30]);
            }
            f(c);
            if trace() {
                eprintln!("[movie]   -> {:x}", c.cpu.x[0]);
            }
        });
    }
    if let Some(list) = crate::envs::var("SWRC_OBSERVE") {
        for name in list.split(',').map(str::trim).filter(|n| !n.is_empty()) {
            h.register_guest(name, observe);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_title_paced_job_signals_after_picture_exists() {
        let decoder = Arc::new(Mutex::new(Dec::default()));
        {
            let mut d = decoder.lock().unwrap();
            // This is the picture that made the old submission path claim a
            // new output existed even though its decoded queue was empty.
            d.current.data = vec![1];
            d.free_outputs.push_back(0);
        }
        let completion = Arc::new(JobCompletion::new());
        let worker_decoder = decoder.clone();
        let worker_completion = completion.clone();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            worker_decoder.lock().unwrap().push(Frame {
                data: vec![2],
                pts: 1_000,
                flags: 0,
                rgba: None,
            });
            assert!(!worker_completion.finish(), "the waiting caller owns the signal");
        });

        let output_event = Arc::new(Event::default());
        let old_would_signal = {
            let d = decoder.lock().unwrap();
            d.decoded.is_empty() && !d.current.data.is_empty()
        };
        assert!(old_would_signal);
        signal_host(&Some(output_event.clone()), 1);
        assert!(decoder.lock().unwrap().decoded.pop_front().is_none(), "the premature signal has no buffer");
        output_event.clear();

        let completed = completion.wait(Duration::from_millis(100));
        let output = title_paced_output_ready(&decoder.lock().unwrap(), completed);
        if output {
            signal_host(&Some(output_event.clone()), 1);
        }
        assert!(output_event.is_signaled(), "decode completion must produce a later signal");
        assert_eq!(decoder.lock().unwrap().decoded.pop_front().unwrap().data, vec![2]);
        worker.join().unwrap();
    }
}
