//! Audio output: buffers queued by the guest (audout) are played at 48 kHz
//! stereo through the host's default output device (cpal), or through a
//! real-time null sink that can record what was played (tests, `--mute`).

use crate::kernel::Event;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;

struct Pending {
    tag: u64,
    /// Interleaved stereo i16 samples.
    samples: Vec<i16>,
    pos: usize,
    /// Doesn't follow on from the buffer before it (the source dropped
    /// sound in between): crossfaded in.
    seam: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sink {
    /// The default output device (falls back to `Null` if unavailable).
    Device,
    /// Consume in real time without playing.
    Null,
    /// Like `Null`, and keep every played sample.
    Capture,
}

pub struct AudioOut {
    queue: Mutex<VecDeque<Pending>>,
    released: Mutex<VecDeque<u64>>,
    /// Signalled whenever a buffer has finished playing.
    pub event: Arc<Event>,
    pub started: AtomicBool,
    played_frames: AtomicU64,
    volume_bits: AtomicU64,
    captured: Mutex<Vec<i16>>,
    sink: Sink,
    stop: Arc<AtomicBool>,
    /// Frames to have queued before playing (again, after running dry), so
    /// a source that produces in real time (the audio renderer) has a
    /// cushion against jitter; 0 plays at once.
    prime: AtomicU64,
    primed: AtomicBool,
    prime_waits: AtomicU64,
    /// Which output this is (1, 2... in the order opened; logs and dumps).
    id: u64,
    /// Renders that ran short since the last report, the frames missing, and
    /// whether the previous render ran short (a gap is counted once).
    short: AtomicU64,
    short_frames: AtomicU64,
    was_short: AtomicBool,
    renders: AtomicU64,
    /// Where this output's next period goes in the SWRC_SOUND_DUMP mix
    /// (frames since the dump began; MAX: not yet placed).
    dump_at: AtomicU64,
    /// Smooths the edges where the queue runs dry and fills again.
    edges: Mutex<Edges>,
    /// The next buffer appended is a seam (`mark_seam`).
    next_seam: AtomicBool,
}

/// Frames over which a gap's edges are smoothed (5 ms at 48 kHz).
const EDGE_FRAMES: usize = 240;
/// Per-frame decay of the last sound into a gap: ~1/120 after `EDGE_FRAMES`.
const EDGE_DECAY: f32 = 0.98;

/// The queue running dry used to cut the sound to silence mid-wave and
/// start it again mid-wave when it refilled: two steps of up to full scale,
/// heard as a crack each time (Skyward Sword HD, the ~0.5 s stall when the
/// title menu opens the file select: the renderer's queue ran out). Now the
/// last frame played decays into the gap, and the sound that comes back is
/// faded in over 5 ms, crossfaded with what is left of that tail.
/// SWRC_AUDIO_HARD_GAPS=1: as before.
#[derive(Default)]
struct Edges {
    /// What is still sounding of the sound before a gap (decaying).
    tail: [f32; 2],
    /// The last frame put out.
    last: [f32; 2],
    /// How far the fade-in has come, in frames (EDGE_FRAMES: done).
    fade: usize,
    /// The last render ran short.
    dry: bool,
    /// Off: hard edges (SWRC_AUDIO_HARD_GAPS, tests of the queue itself).
    off: bool,
}

impl Edges {
    /// `out[..written]` came from the queue, the rest is a gap; at frame
    /// `seam` a buffer starts that doesn't follow on from the one before.
    fn smooth(&mut self, out: &mut [i16], written: usize, seam: Option<usize>) {
        if self.off {
            return;
        }
        let frames = out.len() / CHANNELS as usize;
        let full = written / CHANNELS as usize;
        if self.dry && full > 0 {
            self.fade = 0;
        }
        for f in 0..frames {
            let (l, r) = (f * 2, f * 2 + 1);
            if seam == Some(f) && !self.dry && f < full {
                // What was playing decays under the new buffer's fade-in.
                self.tail = self.last;
                self.fade = 0;
            }
            if f < full {
                if self.fade < EDGE_FRAMES {
                    // Crossfade: the gap's tail goes on decaying underneath.
                    let g = (self.fade + 1) as f32 / (EDGE_FRAMES + 1) as f32;
                    for (c, i) in [l, r].into_iter().enumerate() {
                        self.tail[c] *= EDGE_DECAY;
                        out[i] = (out[i] as f32 * g + self.tail[c] * (1.0 - g)).round().clamp(-32768.0, 32767.0) as i16;
                    }
                    self.fade += 1;
                }
                self.last = [out[l] as f32, out[r] as f32];
            } else {
                if !self.dry {
                    // The gap starts: the last frame played decays from here.
                    self.tail = self.last;
                    self.dry = true;
                }
                for (c, i) in [l, r].into_iter().enumerate() {
                    self.tail[c] *= EDGE_DECAY;
                    out[i] = self.tail[c].round() as i16;
                }
                self.last = self.tail;
            }
            if f < full {
                self.dry = false;
            }
        }
    }
}

/// SWRC_SOUND_DUMP_EACH=<prefix>: per output, what the title appended
/// (<prefix>.<n>.in.raw) and what was played (<prefix>.<n>.out.raw, silence
/// where the queue ran short), raw 48 kHz stereo 16-bit: tells a gap in the
/// title's own sound from one of ours, with two outputs at once.
fn dump_each(id: u64, kind: &str, samples: &[i16]) {
    use std::io::Write;
    static FILES: Mutex<Vec<((u64, &'static str), std::fs::File)>> = Mutex::new(Vec::new());
    let Some(prefix) = crate::envs::var("SWRC_SOUND_DUMP_EACH") else { return };
    let kind: &'static str = if kind == "in" { "in" } else { "out" };
    let mut files = FILES.lock().unwrap_or_else(|e| e.into_inner());
    if !files.iter().any(|(k, _)| *k == (id, kind)) {
        let Ok(f) = std::fs::File::create(format!("{prefix}.{id}.{kind}.raw")) else { return };
        files.push(((id, kind), f));
    }
    if let Some((_, f)) = files.iter_mut().find(|(k, _)| *k == (id, kind)) {
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let _ = f.write_all(&bytes);
    }
}

/// SWRC_SOUND_DUMP=<file>: what the speakers get, as raw 48 kHz stereo
/// 16-bit samples (checking a title's sound without listening): every
/// output's played periods, silence where its queue ran short, added
/// together at their place in time. (It used to be the buffers as the title
/// appended them, one after another: with two outputs at once, a menu's
/// sound effects and its music in Bayonetta 2, their buffers alternated in
/// the file, and it looked like ~20 gaps a second that nobody heard.) The
/// last second is still being mixed when the program ends and is left out.
struct MixDump {
    file: std::fs::File,
    t0: Instant,
    /// Frame index (since `t0`) of `buf`'s first frame.
    base: u64,
    /// Interleaved stereo, summed.
    buf: VecDeque<i32>,
}

static MIX_DUMP: std::sync::LazyLock<Option<Mutex<MixDump>>> = std::sync::LazyLock::new(|| {
    let f = crate::envs::var("SWRC_SOUND_DUMP").and_then(|p| std::fs::File::create(p).ok())?;
    Some(Mutex::new(MixDump {
        file: f,
        t0: Instant::now(),
        base: 0,
        buf: VecDeque::new(),
    }))
});

impl AudioOut {
    /// Adds a played period to the SWRC_SOUND_DUMP mix: an output's periods
    /// follow each other from where it first played (its sink's clock).
    fn mix_dump(&self, samples: &[i16]) {
        use std::io::Write;
        let Some(m) = &*MIX_DUMP else { return };
        let mut m = m.lock().unwrap_or_else(|e| e.into_inner());
        let frames = (samples.len() / CHANNELS as usize) as u64;
        let mut at = self.dump_at.load(Ordering::Relaxed);
        if at == u64::MAX {
            at = (m.t0.elapsed().as_secs_f64() * SAMPLE_RATE as f64) as u64;
        }
        self.dump_at.store(at + frames, Ordering::Relaxed);
        if at < m.base {
            return;
        }
        let start = ((at - m.base) * CHANNELS as u64) as usize;
        let end = start + samples.len();
        if m.buf.len() < end {
            m.buf.resize(end, 0);
        }
        for (i, s) in samples.iter().enumerate() {
            m.buf[start + i] += *s as i32;
        }
        // Frames more than a second behind the newest are complete.
        let keep = (SAMPLE_RATE * CHANNELS) as usize;
        if m.buf.len() > 2 * keep {
            let n = m.buf.len() - keep;
            let bytes: Vec<u8> = m.buf.drain(..n).flat_map(|v| (v.clamp(-32768, 32767) as i16).to_le_bytes()).collect();
            m.base += (n / CHANNELS as usize) as u64;
            let _ = m.file.write_all(&bytes);
        }
    }
}

impl AudioOut {
    /// Creates the output and starts its consumer thread.
    pub fn open(sink: Sink) -> Arc<AudioOut> {
        let out = Self::unclocked(sink);
        if sink == Sink::Device {
            start_device(out.clone());
        } else {
            start_null(out.clone());
        }
        out
    }

    /// The output without a consumer thread: nothing plays it but `render`
    /// (tests, where the null sink's thread raced the test's own renders).
    pub(crate) fn unclocked(sink: Sink) -> Arc<AudioOut> {
        Arc::new(AudioOut {
            queue: Mutex::new(VecDeque::new()),
            released: Mutex::new(VecDeque::new()),
            event: Arc::new(Event::default()),
            started: AtomicBool::new(false),
            played_frames: AtomicU64::new(0),
            volume_bits: AtomicU64::new(1.0f64.to_bits()),
            captured: Mutex::new(Vec::new()),
            sink,
            stop: Arc::new(AtomicBool::new(false)),
            prime: AtomicU64::new(0),
            primed: AtomicBool::new(false),
            prime_waits: AtomicU64::new(0),
            id: {
                static NEXT: AtomicU64 = AtomicU64::new(1);
                NEXT.fetch_add(1, Ordering::Relaxed)
            },
            short: AtomicU64::new(0),
            short_frames: AtomicU64::new(0),
            was_short: AtomicBool::new(false),
            renders: AtomicU64::new(0),
            dump_at: AtomicU64::new(u64::MAX),
            edges: Mutex::new(Edges { fade: EDGE_FRAMES, off: crate::env_flag!("SWRC_AUDIO_HARD_GAPS"), ..Edges::default() }),
            next_seam: AtomicBool::new(false),
        })
    }

    /// Ends the output's thread (and device stream); what it captured stays.
    /// For an output the title has closed while something still holds it
    /// (System::audio_out, or audio_outs while capturing).
    pub fn close(&self) {
        self.started.store(false, Ordering::Relaxed);
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn append(&self, tag: u64, samples: Vec<i16>) {
        dump_each(self.id, "in", &samples);
        let seam = self.next_seam.swap(false, Ordering::Relaxed);
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).push_back(Pending { tag, samples, pos: 0, seam });
    }
    /// The next buffer appended doesn't follow on from the last one (the
    /// audio renderer dropped a mixed frame, its output being full): it is
    /// crossfaded in instead of jumping, which clicked.
    pub fn mark_seam(&self) {
        self.next_seam.store(true, Ordering::Relaxed);
    }
    pub fn take_released(&self, max: usize) -> Vec<u64> {
        let mut r = self.released.lock().unwrap_or_else(|e| e.into_inner());
        let n = max.min(r.len());
        r.drain(..n).collect()
    }
    /// Buffers released and not yet taken.
    pub fn released_count(&self) -> usize {
        self.released.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
    /// Whether buffer `tag` is still the output's: queued, or released and
    /// not yet taken back (as the console's ContainsAudioOutBuffer).
    pub fn contains(&self, tag: u64) -> bool {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|p| p.tag == tag)
            || self.released.lock().unwrap_or_else(|e| e.into_inner()).contains(&tag)
    }
    /// Stops playing: every queued buffer is released (the title takes them
    /// back after StopAudioOut, as on the console) and the event signalled.
    pub fn stop(&self) {
        self.started.store(false, Ordering::Relaxed);
        self.flush();
    }
    pub fn queued(&self) -> usize {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
    /// Releases every queued buffer without playing it.
    pub fn flush(&self) -> bool {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let any = !q.is_empty();
        let mut r = self.released.lock().unwrap_or_else(|e| e.into_inner());
        r.extend(q.drain(..).map(|p| p.tag));
        if any {
            self.event.signal();
        }
        any
    }
    /// Which output this is (1, 2... in the order opened).
    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn played_frames(&self) -> u64 {
        self.played_frames.load(Ordering::Relaxed)
    }
    pub fn set_volume(&self, v: f32) {
        self.volume_bits.store((v.clamp(0.0, 1.0) as f64).to_bits(), Ordering::Relaxed);
    }
    pub fn volume(&self) -> f32 {
        f64::from_bits(self.volume_bits.load(Ordering::Relaxed)) as f32
    }
    /// Waits for `frames` queued frames before playing, and again after
    /// running dry.
    pub fn set_prime(&self, frames: u64) {
        self.prime.store(frames, Ordering::Relaxed);
    }
    pub fn captured(&self) -> Vec<i16> {
        self.captured.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Fills `out` (interleaved stereo at 48 kHz) from the queue; silence when
    /// stopped or empty. Finished buffers are released.
    pub fn render(&self, out: &mut [i16]) {
        self.render_queue(out);
        self.mix_dump(out);
    }

    fn render_queue(&self, out: &mut [i16]) {
        out.fill(0);
        if crate::env_flag!("SWRC_AUDIOLOG") {
            static N: AtomicU64 = AtomicU64::new(0);
            if N.fetch_add(1, Ordering::Relaxed).is_multiple_of(200) {
                let q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                eprintln!(
                    "audio: render {} frames, started {}, {} queued (front {:?}), {} released waiting",
                    out.len() / 2,
                    self.started.load(Ordering::Relaxed),
                    q.len(),
                    q.front().map(|p| (p.pos, p.samples.len())),
                    self.released.lock().unwrap_or_else(|e| e.into_inner()).len()
                );
            }
        }
        if !self.started.load(Ordering::Relaxed) {
            return;
        }
        // SWRC_VOLUME=0..1: everything quieter (0: silence through the real
        // device, for tests of the device's timing on someone's speakers).
        static MASTER: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        let master = *MASTER.get_or_init(|| crate::envs::var("SWRC_VOLUME").and_then(|v| v.parse::<f32>().ok()).map_or(1.0, |v| v.clamp(0.0, 1.0)));
        let vol = self.volume() * master;
        let mut written = 0;
        let mut seam = None;
        let mut finished = Vec::new();
        {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            let prime = self.prime.load(Ordering::Relaxed);
            if prime > 0 && !self.primed.load(Ordering::Relaxed) {
                let queued: usize = q.iter().map(|p| p.samples.len() - p.pos).sum();
                // At most ~100 ms of waiting: a source that stops short of
                // the cushion still gets played.
                if (queued / CHANNELS as usize) < prime as usize && self.prime_waits.fetch_add(1, Ordering::Relaxed) < 10 {
                    drop(q);
                    self.edges.lock().unwrap_or_else(|e| e.into_inner()).smooth(out, 0, None);
                    return;
                }
                self.primed.store(true, Ordering::Relaxed);
                self.prime_waits.store(0, Ordering::Relaxed);
            }
            while written < out.len() {
                let Some(front) = q.front_mut() else { break };
                if front.pos == 0 && front.seam && seam.is_none() {
                    seam = Some(written / CHANNELS as usize);
                }
                let n = (out.len() - written).min(front.samples.len() - front.pos);
                for (d, s) in out[written..written + n].iter_mut().zip(&front.samples[front.pos..front.pos + n]) {
                    *d = (*s as f32 * vol) as i16;
                }
                front.pos += n;
                written += n;
                if front.pos >= front.samples.len() {
                    finished.push(q.pop_front().map(|p| p.tag).unwrap_or(0));
                }
            }
            if written < out.len() && prime > 0 {
                self.primed.store(false, Ordering::Relaxed);
                // Logged at the 1st, 10th, 100th... time (the sound skips
                // each time: a late renderer thread or a starved host).
                static DRY: AtomicU64 = AtomicU64::new(0);
                let n = DRY.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_power_of_two() && n.trailing_zeros() % 3 == 0 || crate::env_flag!("SWRC_AUDIOLOG") {
                    eprintln!("audio: ran dry ({} of {} frames), {n} times", written / 2, out.len() / 2);
                }
            }
        }
        self.edges.lock().unwrap_or_else(|e| e.into_inner()).smooth(out, written, seam);
        self.played_frames.fetch_add((written / CHANNELS as usize) as u64, Ordering::Relaxed);
        self.count_short(written, out.len());
        if self.played_frames.load(Ordering::Relaxed) > 0 {
            dump_each(self.id, "out", out);
        }
        if self.sink == Sink::Capture {
            // SWRC_CAPTURE_GAPS: the whole period, silence where the queue ran
            // out (to find dropouts), once something has played.
            let mut c = self.captured.lock().unwrap_or_else(|e| e.into_inner());
            if crate::env_flag!("SWRC_CAPTURE_GAPS") && !c.is_empty() {
                c.extend_from_slice(out);
            } else {
                c.extend_from_slice(&out[..written]);
            }
            // SWRC_LATENCY: where the capture stands now, about once a
            // second (`aplay <output> <t> captured <frames>`), to line the
            // recorded sound up with the trail's presents (A/V offset).
            static APLAY: AtomicU64 = AtomicU64::new(0);
            if crate::latency::on() && APLAY.fetch_add(1, Ordering::Relaxed).is_multiple_of(100) {
                crate::latency::mark("aplay", self.id, format_args!("captured {}", c.len() / CHANNELS as usize));
            }
        }
        if !finished.is_empty() {
            self.released.lock().unwrap_or_else(|e| e.into_inner()).extend(finished);
            self.event.signal();
        }
    }
}

impl AudioOut {
    /// Counts renders that ran short (once per gap) and logs them every
    /// ~10 s of renders with any: "audio: output N ran short".
    fn count_short(&self, written: usize, wanted: usize) {
        let short = written < wanted && self.played_frames.load(Ordering::Relaxed) > 0;
        if short {
            self.short_frames.fetch_add(((wanted - written) / CHANNELS as usize) as u64, Ordering::Relaxed);
            if !self.was_short.swap(true, Ordering::Relaxed) {
                self.short.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            self.was_short.store(false, Ordering::Relaxed);
        }
        let n = self.renders.fetch_add(wanted as u64 / CHANNELS as u64, Ordering::Relaxed);
        let period = SAMPLE_RATE as u64 * 10;
        if n / period != (n + wanted as u64 / CHANNELS as u64) / period {
            let (gaps, frames) = (self.short.swap(0, Ordering::Relaxed), self.short_frames.swap(0, Ordering::Relaxed));
            if gaps > 0 && crate::env_flag!("SWRC_AUDIOGAPS") {
                eprintln!("audio: output {} ran short {gaps} times ({} ms missing) in 10 s", self.id, frames * 1000 / SAMPLE_RATE as u64);
            }
        }
    }
}

impl Drop for AudioOut {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Consumes audio in real time (10 ms periods) without a device.
fn start_null(out: Arc<AudioOut>) {
    let stop = out.stop.clone();
    let weak = Arc::downgrade(&out);
    drop(out);
    std::thread::spawn(move || run_null(&weak, &stop, None));
}

/// The null sink's loop: until `stop`, the output is dropped, or `until`.
fn run_null(weak: &std::sync::Weak<AudioOut>, stop: &AtomicBool, until: Option<Instant>) {
    let period = Duration::from_millis(10);
    let frames = (SAMPLE_RATE / 100) as usize;
    let mut buf = vec![0i16; frames * CHANNELS as usize];
    let mut next = Instant::now();
    while !stop.load(Ordering::Relaxed) && until.is_none_or(|t| next < t) {
        let Some(out) = weak.upgrade() else { break };
        out.render(&mut buf);
        drop(out);
        next += period;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }
}

/// 48 kHz to the device's rate. At another rate (a PC set to 44.1 kHz) the
/// sound is interpolated linearly between source frames, one frame late; it
/// used to take the nearest frame, whose jagged steps add a gritty, "robotic"
/// edge to bright sounds (menu clicks). At 48 kHz frames pass unchanged.
struct Resampler {
    /// Position of the next device frame in source frames, relative to the
    /// first frame not yet taken (-1..0: `prev`, the last one taken).
    frac: f64,
    prev: [i16; 2],
    /// The frame before `prev`.
    prev2: [i16; 2],
    step: f64,
}

impl Resampler {
    fn new(rate: u32) -> Self {
        Self {
            frac: 0.0,
            prev: [0; 2],
            prev2: [0; 2],
            step: SAMPLE_RATE as f64 / rate as f64,
        }
    }

    /// Source frames needed to fill `frames` device frames, through the frame
    /// under the last device frame and no further.
    fn need(&self, frames: usize) -> usize {
        if frames == 0 {
            return 0;
        }
        let last = self.frac + (frames - 1) as f64 * self.step;
        (last.floor() as i64 + 1).max(0) as usize
    }

    fn fill(&mut self, src: &[i16], data: &mut [f32], channels: usize) {
        let frames = data.len() / channels;
        let need = self.need(frames);
        debug_assert_eq!(src.len(), need * CHANNELS as usize);
        let at = |i: i64| -> [i16; 2] {
            if i >= 0 && (i as usize) < need {
                [src[i as usize * 2], src[i as usize * 2 + 1]]
            } else if i == -2 {
                self.prev2
            } else {
                self.prev
            }
        };
        let exact = self.step == 1.0;
        let mut pos = self.frac;
        for frame in data.chunks_exact_mut(channels) {
            let i = pos.floor() as i64;
            let stereo = if exact {
                let s = at(i);
                [s[0] as f32, s[1] as f32]
            } else {
                // Between frame i-1 and frame i, as far as pos is past i.
                let (a, b, t) = (at(i - 1), at(i), (pos - i as f64) as f32);
                [a[0] as f32 + (b[0] as f32 - a[0] as f32) * t, a[1] as f32 + (b[1] as f32 - a[1] as f32) * t]
            };
            for (channel, sample) in frame.iter_mut().enumerate() {
                *sample = stereo[channel % 2] / 32768.0;
            }
            pos += self.step;
        }
        if need >= 2 {
            self.prev2 = [src[need * 2 - 4], src[need * 2 - 3]];
        } else if need == 1 {
            self.prev2 = self.prev;
        }
        if need > 0 {
            self.prev = [src[need * 2 - 2], src[need * 2 - 1]];
        }
        self.frac = pos - need as f64;
    }
}

/// Plays through the default output device. A device that cannot be opened
/// (a Steam Deck just woken from sleep, say) or is lost while playing (an
/// error from the stream, or no callback for two seconds) is tried again every
/// two seconds; meanwhile the null sink keeps the guest's buffers moving, so
/// the game runs on silently instead of for good.
fn start_device(out: Arc<AudioOut>) {
    let stop = out.stop.clone();
    let weak = Arc::downgrade(&out);
    drop(out);
    std::thread::spawn(move || {
        let mut failures = 0u32;
        while !stop.load(Ordering::Relaxed) && weak.strong_count() > 0 {
            match play_device(&weak, &stop) {
                // Straight on to the new default device.
                Ok(End::Moved) => {
                    failures = 0;
                    continue;
                }
                Ok(End::Lost) => failures = 0,
                Err(e) => {
                    failures += 1;
                    if failures <= 3 || failures.is_multiple_of(30) {
                        eprintln!("swrc: audio output unavailable ({e}); silent, trying again in 2 s");
                    }
                }
            }
            run_null(&weak, &stop, Some(Instant::now() + Duration::from_secs(2)));
        }
    });
}

/// Why a device's stream ended.
#[derive(Debug, PartialEq)]
enum End {
    /// It failed, or the output is done.
    Lost,
    /// The system's default output is another device now.
    Moved,
}

/// Tells when the default device has become another one: the same other one
/// at two looks (while something is plugged in it may change back and forth,
/// or be none for a moment).
struct Follow<D> {
    playing: D,
    other: Option<D>,
}

impl<D: PartialEq> Follow<D> {
    fn moved(&mut self, now: Option<D>) -> bool {
        let now = now.filter(|d| *d != self.playing);
        let again = now.is_some() && now == self.other;
        self.other = now;
        again
    }
}

/// The device as `Follow` compares it (cpal tells Windows' devices apart by
/// their ids; two may have the same name).
#[cfg(windows)]
fn followed(d: cpal::Device) -> Option<cpal::platform::WasapiDevice> {
    let cpal::platform::DeviceInner::Wasapi(d) = d.into_inner();
    Some(d)
}
#[cfg(not(windows))]
fn followed(_: cpal::Device) -> Option<()> {
    None
}

/// The device buffer on Linux (ALSA, through PipeWire on a Steam Deck), in
/// ms: four 10 ms periods.
#[cfg(target_os = "linux")]
const LINUX_BUFFER_MS: u32 = 40;

/// Device callbacks later than the buffer lasts (sound cut out), the time
/// missing, and the longest wait, since the last report.
static LATE: AtomicU64 = AtomicU64::new(0);
static LATE_US: AtomicU64 = AtomicU64::new(0);
static LATE_MAX_US: AtomicU64 = AtomicU64::new(0);

/// Every 10 s with any: "[audio] device ran out N times". (Gaps the device
/// makes don't show in the audio renderer's "[audren] gaps": our queue
/// still has sound when the device comes back for it.)
fn report_late() {
    let n = LATE.swap(0, Ordering::Relaxed);
    let (us, max) = (LATE_US.swap(0, Ordering::Relaxed), LATE_MAX_US.swap(0, Ordering::Relaxed));
    if n > 0 {
        eprintln!(
            "[audio] device ran out {n} times in 10 s (about {} ms of silence, longest wait {} ms), frame {}",
            us / 1000,
            max / 1000,
            crate::nvn::presents()
        );
    }
}

/// The audio callback thread a little ahead of the game's threads where the
/// system lets a user do that without asking: a nicer value down to what the
/// hard RLIMIT_NICE allows (SteamOS: -8), never below -10. SWRC_NO_AUDIO_BOOST=1: off.
fn boost_audio_thread() {
    #[cfg(target_os = "linux")]
    {
        if crate::env_flag!("SWRC_NO_AUDIO_BOOST") {
            return;
        }
        unsafe {
            let mut lim = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            if libc::getrlimit(libc::RLIMIT_NICE, &mut lim) != 0 {
                return;
            }
            // RLIMIT_NICE n allows nice down to 20 - n.
            let max = if lim.rlim_max == libc::RLIM_INFINITY { 40 } else { lim.rlim_max.min(40) };
            let want = 30u64.min(max);
            if want <= 20 {
                return;
            }
            if lim.rlim_cur < want {
                lim.rlim_cur = want;
                let _ = libc::setrlimit(libc::RLIMIT_NICE, &lim);
            }
            let nice = 20 - want as i32;
            let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
            let ok = libc::setpriority(libc::PRIO_PROCESS, tid, nice) == 0;
            eprintln!("swrc: audio thread nice {nice}: {}", if ok { "set" } else { "not allowed" });
        }
    }
}

/// How often the default device is looked up.
const FOLLOW_EVERY: Duration = Duration::from_millis(500);

/// Opens the default device and plays until `stop`, the stream is lost or
/// the system's default device changes (Windows: a stream stays on the
/// device it was opened on; on Linux the default is the sound server, which
/// moves it itself). SWRC_NO_AUDIO_FOLLOW=1: stays on the device.
/// cpal streams are not Send on every platform: this runs on its own thread.
fn play_device(weak: &std::sync::Weak<AudioOut>, stop: &AtomicBool) -> Result<End, String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or("no default output device")?;
    let default = device.default_output_config().map_err(|e| e.to_string())?;
    if default.sample_format() != cpal::SampleFormat::F32 {
        return Err(format!("the device wants {:?} samples", default.sample_format()));
    }
    // The device's own settings, after the ones asked for first: on Linux
    // (PipeWire's ALSA plug-in) the default was 44.1 kHz in periods of 43 ms,
    // which took two of a title's 20 ms buffers at once; Link's Awakening's
    // movie sound, fed one buffer per release, ran dry between periods on a
    // Steam Deck. 48 kHz (the console's rate: nothing to resample) in 10 ms
    // periods, as on Windows.
    //
    // cpal's ALSA backend takes a fixed size as the WHOLE buffer and makes
    // periods of a quarter of it: Fixed(480) was 10 ms of sound in all, in
    // 2.5 ms periods. Any 10 ms the callback thread (normal priority) waited
    // for a core was a gap, and on a Steam Deck's four cores that happened
    // under load: Mario Tennis Aces' sound cut out in matches while our own
    // queue never ran dry. Four periods of 10 ms: 40 ms of buffer.
    // SWRC_AUDIO_BUFFER_MS=<ms> sets the whole buffer (10: as before).
    #[allow(unused_mut)]
    let mut configs = vec![default.config()];
    #[cfg(target_os = "linux")]
    {
        let fits = |c: &cpal::SupportedStreamConfigRange| {
            c.channels() == default.channels() && c.sample_format() == cpal::SampleFormat::F32 && (c.min_sample_rate().0..=c.max_sample_rate().0).contains(&SAMPLE_RATE)
        };
        let rate = device
            .supported_output_configs()
            .ok()
            .and_then(|mut it| it.any(|c| fits(&c)).then_some(SAMPLE_RATE))
            .unwrap_or(default.sample_rate().0);
        let ms = crate::envs::var("SWRC_AUDIO_BUFFER_MS").and_then(|v| v.parse::<u32>().ok()).unwrap_or(LINUX_BUFFER_MS).clamp(5, 500);
        configs.insert(
            0,
            cpal::StreamConfig {
                channels: default.channels(),
                sample_rate: cpal::SampleRate(rate),
                buffer_size: cpal::BufferSize::Fixed(rate * ms / 1000),
            },
        );
    }
    let lost = Arc::new(AtomicBool::new(false));
    let started = Instant::now();
    // Milliseconds since `started` of the last callback.
    let last = Arc::new(AtomicU64::new(0));
    let mut opened = None;
    let mut error = String::new();
    for config in &configs {
        let rate = config.sample_rate.0;
        let channels = config.channels as usize;
        let mut scratch: Vec<i16> = Vec::new();
        let mut resampler = Resampler::new(rate);
        let cb_weak = weak.clone();
        let cb_last = last.clone();
        let err_lost = lost.clone();
        // A callback later than the whole buffer lasts: the device had
        // nothing to play (the sound cut out), whatever our queue held.
        let buffer_us = match config.buffer_size {
            cpal::BufferSize::Fixed(n) => Some(n as u64 * 1_000_000 / rate.max(1) as u64),
            cpal::BufferSize::Default => None,
        };
        let mut prev: Option<Instant> = None;
        let mut boosted = false;
        let stream = device.build_output_stream(
            config,
            move |data: &mut [f32], _| {
                let now = Instant::now();
                if !boosted {
                    boosted = true;
                    boost_audio_thread();
                }
                if let (Some(p), Some(b)) = (prev, buffer_us)
                    && now.duration_since(started) > Duration::from_secs(1)
                {
                    let gap = now.duration_since(p).as_micros() as u64;
                    if gap > b + 1_000 {
                        LATE.fetch_add(1, Ordering::Relaxed);
                        LATE_US.fetch_add(gap - b, Ordering::Relaxed);
                        LATE_MAX_US.fetch_max(gap, Ordering::Relaxed);
                    }
                }
                prev = Some(now);
                cb_last.store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
                let frames = data.len() / channels;
                let need = resampler.need(frames);
                scratch.resize(need * 2, 0);
                match cb_weak.upgrade() {
                    Some(out) => out.render(&mut scratch),
                    None => scratch.fill(0),
                }
                resampler.fill(&scratch, data, channels);
            },
            move |e| {
                eprintln!("swrc: audio output error: {e}");
                err_lost.store(true, Ordering::Relaxed);
            },
            None,
        );
        match stream.map_err(|e| e.to_string()).and_then(|s| s.play().map(|_| s).map_err(|e| e.to_string())) {
            Ok(s) => {
                opened = Some((s, rate, channels, config.buffer_size));
                break;
            }
            Err(e) => error = e,
        }
    }
    let Some((_stream, rate, channels, buffer)) = opened else { return Err(error) };
    let name = device.name().unwrap_or_default();
    let period = match buffer {
        cpal::BufferSize::Fixed(n) => format!(", {n}-frame periods"),
        cpal::BufferSize::Default => String::new(),
    };
    eprintln!("swrc: audio output: {name} ({rate} Hz, {channels} channels{period})");
    let mut follow = followed(device).map(|playing| Follow { playing, other: None });
    if crate::env_flag!("SWRC_NO_AUDIO_FOLLOW") {
        follow = None;
    }
    let mut looked = Instant::now();
    let mut reported = Instant::now();
    while !stop.load(Ordering::Relaxed) && weak.strong_count() > 0 {
        std::thread::sleep(Duration::from_millis(50));
        if reported.elapsed() >= Duration::from_secs(10) {
            reported = Instant::now();
            report_late();
        }
        if let Some(f) = follow.as_mut()
            && looked.elapsed() >= FOLLOW_EVERY
        {
            looked = Instant::now();
            if f.moved(host.default_output_device().and_then(followed)) {
                eprintln!("swrc: the default audio output is another device now");
                return Ok(End::Moved);
            }
        }
        let now = started.elapsed().as_millis() as u64;
        let quiet = now.saturating_sub(last.load(Ordering::Relaxed));
        if lost.load(Ordering::Relaxed) || quiet > 2000 {
            eprintln!("swrc: audio output lost (no callback for {quiet} ms or an error); reopening");
            return Ok(End::Lost);
        }
    }
    Ok(End::Lost)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_value(frame: usize) -> i16 {
        frame.min(i16::MAX as usize) as i16
    }

    fn run_resampler(rate: u32, callback_sizes: &[usize], total_frames: usize) -> (usize, Vec<f32>) {
        let mut resampler = Resampler::new(rate);
        let mut taken = 0;
        let mut output = Vec::with_capacity(total_frames);
        let mut callback = 0;
        while output.len() < total_frames {
            let frames = callback_sizes[callback % callback_sizes.len()].min(total_frames - output.len());
            callback += 1;
            let need = resampler.need(frames);
            let src: Vec<i16> = (taken..taken + need).flat_map(|frame| [sample_value(frame); 2]).collect();
            taken += need;
            let start = output.len();
            output.resize(start + frames, f32::NAN);
            resampler.fill(&src, &mut output[start..], 1);
        }
        (taken, output)
    }

    fn test_out() -> AudioOut {
        AudioOut {
            queue: Mutex::new(VecDeque::new()),
            released: Mutex::new(VecDeque::new()),
            event: Arc::new(Event::default()),
            started: AtomicBool::new(true),
            played_frames: AtomicU64::new(0),
            volume_bits: AtomicU64::new(1.0f64.to_bits()),
            captured: Mutex::new(Vec::new()),
            sink: Sink::Capture,
            stop: Arc::new(AtomicBool::new(true)),
            prime: AtomicU64::new(0),
            primed: AtomicBool::new(false),
            prime_waits: AtomicU64::new(0),
            id: 0,
            short: AtomicU64::new(0),
            short_frames: AtomicU64::new(0),
            was_short: AtomicBool::new(false),
            renders: AtomicU64::new(0),
            dump_at: AtomicU64::new(u64::MAX),
            edges: Mutex::new(Edges { fade: EDGE_FRAMES, off: true, ..Edges::default() }),
            next_seam: AtomicBool::new(false),
        }
    }

    #[test]
    fn gaps_fade_out_and_the_sound_fades_back_in() {
        let mut e = Edges { fade: EDGE_FRAMES, ..Edges::default() };
        // Full scale, then the queue runs dry after 2 frames.
        let mut a = vec![20000i16; 2 * 4];
        a[4..].fill(0);
        e.smooth(&mut a, 4, None);
        assert_eq!(&a[..4], &[20000; 4]);
        assert!(a[4] > 19000 && a[6] < a[4], "decays into the gap, no step: {a:?}");
        // A long gap: the tail reaches silence.
        let mut gap = vec![0i16; 2 * 1000];
        e.smooth(&mut gap, 0, None);
        assert!(gap.windows(4).all(|w| (w[0] as i32 - w[2] as i32).abs() < 500));
        assert_eq!(gap[gap.len() - 1], 0);
        // Sound comes back at full scale: it rises over EDGE_FRAMES.
        let mut b = vec![-20000i16; 2 * 300];
        let n = b.len();
        e.smooth(&mut b, n, None);
        assert!(b[0] > -200, "starts near silence: {}", b[0]);
        let worst = b.chunks(2).collect::<Vec<_>>().windows(2).map(|w| (w[0][0] as i32 - w[1][0] as i32).abs()).max().unwrap();
        assert!(worst <= 100, "steps of at most 100: {worst}");
        assert_eq!(b[2 * 280], -20000, "full level after the fade");
        // A seam: the sound jumps from -20000 to +20000 at frame 10.
        let mut c = vec![-20000i16; 2 * 300];
        c[20..].fill(20000);
        let n = c.len();
        e.smooth(&mut c, n, Some(10));
        let worst = c.chunks(2).collect::<Vec<_>>().windows(2).map(|w| (w[0][0] as i32 - w[1][0] as i32).abs()).max().unwrap();
        assert!(worst <= 1000, "crossfaded, no jump: {worst}");
        assert_eq!(c[2 * 290], 20000);
    }

    #[test]
    fn primed_output_waits_for_its_cushion_and_again_after_running_dry() {
        let out = test_out();
        out.set_prime(2);
        let mut buf = [9i16; 2];
        out.append(1, vec![1, 1]);
        out.render(&mut buf);
        assert_eq!(buf, [0, 0], "one frame queued, two wanted: silence");
        out.append(2, vec![2, 2]);
        out.render(&mut buf);
        assert_eq!(buf, [1, 1]);
        out.render(&mut buf);
        assert_eq!(buf, [2, 2]);
        out.render(&mut buf);
        assert_eq!(buf, [0, 0], "dry");
        out.append(3, vec![3, 3]);
        out.render(&mut buf);
        assert_eq!(buf, [0, 0], "waits for the cushion again");
        for _ in 0..10 {
            out.render(&mut buf);
        }
        assert_eq!(buf, [3, 3], "plays a short tail after waiting long enough");
    }

    #[test]
    fn render_plays_buffers_in_order_and_releases_them() {
        let out = test_out();
        out.append(1, vec![1, 2, 3, 4]);
        out.append(2, vec![5, 6]);
        let mut buf = [0i16; 4];
        out.render(&mut buf);
        assert_eq!(buf, [1, 2, 3, 4]);
        assert_eq!(out.take_released(8), [1]);
        assert!(out.event.is_signaled());
        out.render(&mut buf);
        assert_eq!(buf, [5, 6, 0, 0]);
        assert_eq!(out.take_released(8), [2]);
        assert_eq!(out.played_frames(), 3);
        assert_eq!(out.captured(), [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn stop_hands_queued_buffers_back() {
        let out = test_out();
        out.append(7, vec![1, 2]);
        out.append(8, vec![3, 4]);
        out.stop();
        assert!(!out.started.load(Ordering::Relaxed));
        assert!(out.event.is_signaled());
        // Released and not yet taken: still "contained", then given back.
        assert!(out.contains(7) && out.contains(8));
        assert_eq!(out.take_released(8), [7, 8]);
        assert!(!out.contains(7));
    }

    #[test]
    fn follows_the_default_device_once_it_has_settled() {
        let mut f = Follow { playing: "speakers", other: None };
        let looks = [
            (Some("speakers"), false),
            (Some("headset"), false),
            (Some("speakers"), false), // changed back
            (Some("tv"), false),
            (Some("headset"), false),
            (None, false), // none for a moment
            (Some("headset"), false),
            (Some("headset"), true),
        ];
        for (i, (now, moved)) in looks.into_iter().enumerate() {
            assert_eq!(f.moved(now), moved, "look {i}");
        }
    }

    #[test]
    fn resampler_at_48k_takes_exactly_what_it_plays_and_is_continuous() {
        let sizes = [441, 480, 512, 1];
        let device_frames = sizes.iter().sum::<usize>() * 20;
        let (taken, output) = run_resampler(48_000, &sizes, device_frames);
        assert_eq!(taken, device_frames);
        let actual: Vec<i16> = output.iter().map(|sample| (sample * 32768.0) as i16).collect();
        let expected: Vec<i16> = (0..device_frames).map(sample_value).collect();
        assert_eq!(actual, expected, "ramp must have no skipped or repeated frames");
    }

    #[test]
    fn resampler_rate_conversion_consumes_one_second_without_going_backwards() {
        let sizes = [441, 480, 512, 1];
        for rate in [44_100, 96_000] {
            let (taken, output) = run_resampler(rate, &sizes, rate as usize);
            assert!(taken.abs_diff(SAMPLE_RATE as usize) <= 1, "{rate} Hz device took {taken} source frames");
            assert!(output.windows(2).all(|pair| pair[0] <= pair[1]), "{rate} Hz output ramp went backwards");
        }
    }

    #[test]
    fn resampler_fills_mono_and_surround_device_channels() {
        for channels in [1, 6] {
            let mut resampler = Resampler::new(48_000);
            let src = [123, -456];
            let mut data = vec![f32::NAN; channels];
            assert_eq!(resampler.need(1), 1);
            resampler.fill(&src, &mut data, channels);
            let expected: Vec<f32> = (0..channels).map(|channel| src[channel % 2] as f32 / 32768.0).collect();
            assert_eq!(data, expected);
        }
    }
}
