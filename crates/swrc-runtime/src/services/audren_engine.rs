//! The audio renderer's voice engine: what `audren:u`'s RequestUpdate sends
//! about each voice (state, format, rate, pitch, wave buffers) is kept here,
//! and every audio frame (5 ms) each playing voice moves through its wave
//! buffers as the console's renderer would, so the title sees samples played
//! and buffers consumed. Sound itself is produced by `mix` (decoding and
//! mixing into the host output) when an output is attached.
//!
//! Layouts follow Ryujinx's Audio.Renderer (MIT): VoiceInParameter (0x170),
//! WaveBufferInternal (0x38), VoiceOutStatus (0x10).

use crate::audio::AudioOut;
use crate::memory::GuestMemory;
use std::sync::{Arc, Mutex};

pub const VOICE_IN: usize = 0x170;
/// VoiceInParameter with float biquad filters (newer renderer revisions; ACNH
/// 3.0's REV15): each of the two filters grows from 0xC to 0x18 bytes, so
/// every field from 0x3C on moves 0x18 further.
pub const VOICE_IN_FLOAT_BIQUAD: usize = 0x188;
pub const VOICE_OUT: usize = 0x10;
const WAVE_BUFFER: usize = 0x38;
const WAVE_BUFFERS_AT: usize = 0x60;

/// PlayState.
const STARTED: u8 = 0;
const STOPPED: u8 = 1;

/// SampleFormat.
pub const PCM16: u8 = 2;
pub const ADPCM: u8 = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WaveBuffer {
    pub addr: u64,
    pub size: u64,
    pub start: u32,
    pub end: u32,
    pub looping: bool,
    pub end_of_stream: bool,
    pub loop_count: i32,
    pub context: u64,
    pub loop_first: u32,
    pub loop_last: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Voice {
    pub in_use: bool,
    pub play_state: u8,
    pub format: u8,
    pub sample_rate: u32,
    pub channels: u32,
    pub pitch: f32,
    pub volume: f32,
    pub mix_id: u32,
    pub splitter_id: u32,
    /// The voice's per-channel resources (mix volumes), by id.
    pub channel_resources: [u32; 6],
    /// ADPCM coefficients etc. (DataSourceStateAddress / size).
    pub data_source: (u64, u64),
    pub buffers: [WaveBuffer; 4],
    pub valid: [bool; 4],
    /// Index of the buffer playing now.
    pub current: usize,
    /// Position in it, in samples from its start offset, as a fraction for
    /// pitch/rate conversion.
    pub offset: f64,
    /// Loops done of the current buffer.
    pub loops_done: i32,
    pub played_samples: u64,
    /// DecodingBehaviourFlags: 1 = the played sample count starts again at
    /// a buffer's loop, 2 = skip pitch and sample-rate conversion (one
    /// source sample per output sample).
    pub decoding: u32,
    pub consumed: u32,
    pub dropped: bool,
    /// When the voice's last buffer ran out before the title queued the
    /// next (us, gaps::now_us); cleared when one comes. A voice that is
    /// stopped or freed instead simply ended (not a gap).
    pub dry_since: Option<u64>,
    /// ADPCM decoder history (two previous samples) per voice.
    pub history: [i16; 2],
    /// The sequential decoder: the buffer and sample (from the buffer's
    /// start) decoded next, and the last sample decoded.
    pub dec: Option<(usize, u32)>,
    pub last: f32,
    /// The ADPCM coefficient table and the address it was read from.
    pub coefs: (u64, [i16; 16]),
    /// Per channel, for pitch and rate conversion: the source sample at
    /// the voice's position and the one before it, and which sample that
    /// is (buffer slot << 40 | sample + 1; 0: none yet).
    pub near: [(u64, f32, f32); 6],
    /// Where each channel went at the end of the last frame mixed
    /// ((mix buffer, gain) pairs; empty: not playing then). The next frame
    /// ramps from these to its own, as the console's renderer ramps a
    /// voice's volume and mix volumes over each frame from the previous
    /// ones (Ryujinx VolumeRamp / MixRamp): a volume set anew each frame (an
    /// envelope, a fade) otherwise steps every 5 ms, a crackle.
    pub ramp_from: Vec<Vec<(usize, f32)>>,
    /// What each mix buffer got from the voice at its last sample (for the
    /// tail that takes the edge off a voice cut off mid-wave).
    pub last_out: Vec<(usize, f32)>,
    /// Band-limited pitch conversion (`set_band_limited`), chosen when the
    /// voice first plays faster than one source sample per output sample.
    pub bl: Option<Box<BandLimit>>,
    /// Mixed at least once since it was (re)started (latches `bl`).
    pub mixed: bool,
}

/// A voice's recent source samples for band-limited pitch conversion: a
/// voice played above its rate (pitch > 1 or a rate above the renderer's)
/// skips source samples, and straight lines between the two nearest fold
/// everything above the output's Nyquist frequency back down as inharmonic
/// tones: Skyward Sword HD keeps every voice at 32 kHz and plays its menu
/// chimes and jingles as notes pitched up to 1.3-3.6 times (and some
/// sounds up to 9 times), which came out harsh and "distorted". The
/// console's renderer filters such voices too (its 4-tap curves get
/// smoother above a ratio of 1 and of 4/3); here a windowed sinc low-passed
/// at the output's Nyquist frequency in the voice's own samples, `BL_DELAY`
/// source samples late.
#[derive(Clone, Debug)]
pub struct BandLimit {
    /// Per channel, the last `BL_RING` source samples (by count % BL_RING).
    ring: [[f32; BL_RING]; 6],
    /// Source samples pushed so far (the newest is the voice's position).
    count: u64,
    /// The buffer slot and sample (from its start offset) pushed next.
    fed: (usize, u32),
}

const BL_RING: usize = 256;
/// Source samples the band-limited output is late (and the widest filter
/// half-width; full width up to a step of 8).
const BL_DELAY: usize = 64;
/// Zero crossings each side of the filter, and its cut-off as a share of
/// the lower Nyquist frequency.
const BL_LOBES: f64 = 8.0;
const BL_CUT: f64 = 0.9;
const BL_TABLE: usize = 2048;

/// The filter shape over half its width (0 = centre, BL_TABLE = edge):
/// sinc with BL_LOBES * BL_CUT crossings, Blackman window.
fn bl_kernel() -> &'static [f32] {
    static K: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    K.get_or_init(|| {
        (0..=BL_TABLE + 1)
            .map(|i| {
                let t = (i as f64 / BL_TABLE as f64).min(1.0);
                let a = std::f64::consts::PI * t * BL_LOBES * BL_CUT;
                let s = if a.abs() < 1e-9 { 1.0 } else { a.sin() / a };
                let p = std::f64::consts::PI * t;
                (s * (0.42 + 0.5 * p.cos() + 0.08 * (2.0 * p).cos())) as f32
            })
            .collect()
    })
}

/// Band-limited voice pitch conversion for every title (quirks.rs turns it
/// on per title; SWRC_AUDIO_BANDLIMIT=1 / 0 forces it on / off).
static BAND_LIMITED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn set_band_limited(on: bool) {
    BAND_LIMITED.store(on, std::sync::atomic::Ordering::Relaxed);
}
fn band_limited() -> bool {
    match crate::envs::var("SWRC_AUDIO_BANDLIMIT") {
        Some("1") => true,
        Some("0") => false,
        _ => BAND_LIMITED.load(std::sync::atomic::Ordering::Relaxed),
    }
}

/// Nintendo DSP-ADPCM: 8-byte frames of a header (predictor << 4 | scale)
/// and 14 4-bit samples.
const ADPCM_FRAME_SAMPLES: u32 = 14;

impl Voice {
    /// Decodes up to sample `k` of buffer `i` (from the buffer's start, not
    /// its start offset) and returns it, in [-1, 1].
    fn sample(&mut self, mem: &GuestMemory, i: usize, k: u32, channel: usize) -> f32 {
        let b = self.buffers[i];
        match self.format {
            PCM16 => {
                let ch = self.channels.max(1) as u64;
                let at = b.addr + (k as u64 * ch + channel as u64) * 2;
                let mut v = [0u8; 2];
                if mem.read(at, &mut v).is_err() {
                    return 0.0;
                }
                i16::from_le_bytes(v) as f32 / 32768.0
            }
            ADPCM => {
                // Sequential: restart at the buffer's start (with its context)
                // when going backwards or to another buffer.
                let (di, mut dk) = self.dec.unwrap_or((usize::MAX, 0));
                // The sample decoded last, asked again (a voice slower than
                // the output asks each sample more than once): no restart.
                // Restarting decoded from the buffer's start every time,
                // O(position) per output sample: deep into a long music
                // buffer the audio clock held its lock for 100+ ms, and the
                // game's update request (holding the kernel lock) waited.
                if di == i && dk > 0 && k + 1 == dk {
                    return self.last;
                }
                if di != i || k < dk {
                    dk = 0;
                    if b.context != 0 {
                        let mut c = [0u8; 6];
                        if mem.read(b.context, &mut c).is_ok() {
                            self.history = [i16::from_le_bytes([c[2], c[3]]), i16::from_le_bytes([c[4], c[5]])];
                        }
                    }
                }
                // Coefficients: read once per voice (the data source's table).
                if self.coefs.0 != self.data_source.0 {
                    let mut raw = [0u8; 32];
                    let mut c = [0i16; 16];
                    if mem.read(self.data_source.0, &mut raw).is_ok() {
                        for (j, x) in c.iter_mut().enumerate() {
                            *x = i16::from_le_bytes([raw[2 * j], raw[2 * j + 1]]);
                        }
                    }
                    self.coefs = (self.data_source.0, c);
                }
                let coefs = self.coefs.1;
                let mut frame = [0u8; 8];
                let mut frame_at = u32::MAX;
                while dk <= k {
                    let f = dk / ADPCM_FRAME_SAMPLES;
                    if f != frame_at {
                        if mem.read(b.addr + f as u64 * 8, &mut frame).is_err() {
                            return 0.0;
                        }
                        frame_at = f;
                    }
                    let n = dk % ADPCM_FRAME_SAMPLES;
                    let byte = frame[1 + (n / 2) as usize];
                    let nib = if n.is_multiple_of(2) { byte >> 4 } else { byte & 0xF } as i32;
                    let nib = if nib >= 8 { nib - 16 } else { nib };
                    let (pred, scale) = ((frame[0] >> 4) as usize & 7, 1i32 << (frame[0] & 0xF));
                    let (c1, c2) = (coefs[pred * 2] as i32, coefs[pred * 2 + 1] as i32);
                    let s = ((nib * scale) << 11) + c1 * self.history[0] as i32 + c2 * self.history[1] as i32 + 1024;
                    let s = (s >> 11).clamp(-32768, 32767) as i16;
                    self.history = [s, self.history[0]];
                    self.last = s as f32 / 32768.0;
                    dk += 1;
                }
                self.dec = Some((i, dk));
                self.last
            }
            _ => 0.0,
        }
    }

    /// The voice's signal at its position, between source samples (pitch
    /// or another rate than the output's): linear between sample `k` of
    /// the current buffer and the one played before it, so a sample late.
    /// The nearest sample instead, as this was, repeats and drops samples:
    /// a harsh, scratchy edge on every pitched voice (Animal Crossing's
    /// speech is short samples played at many pitches).
    /// SWRC_AUDIO_NEAREST=1: as before (comparing).
    fn between(&mut self, mem: &GuestMemory, k: u32, first: u32, c: usize) -> f32 {
        let key = ((self.current as u64) << 40) | (k as u64 + 1);
        let (was, cur, prev) = self.near[c.min(5)];
        let (cur, prev) = if was == key {
            (cur, prev)
        } else if was == key - 1 && k > first {
            (self.sample(mem, self.current, k, c), cur)
        } else if k > first {
            // Further on (a pitch above 1): the sample before, then this.
            let p = self.sample(mem, self.current, k - 1, c);
            (self.sample(mem, self.current, k, c), p)
        } else {
            // A buffer's first sample: after the last one played (none: itself).
            let s = self.sample(mem, self.current, k, c);
            (s, if was == 0 { s } else { cur })
        };
        self.near[c.min(5)] = (key, cur, prev);
        prev + (cur - prev) * self.offset.fract() as f32
    }

    /// As `advance`, also adding the voice's samples (each channel times its
    /// gain, one per output sample, between source samples when the voice's
    /// rate or pitch isn't the output's) into `out` (interleaved L R).
    /// Adds `samples` output samples to the mix buffers: `out` holds the
    /// buffers one after another (`samples` each), and `taps[c]` lists the
    /// (buffer, volume) pairs channel `c` goes to.
    pub fn render(&mut self, mem: &GuestMemory, out: &mut [f32], samples: usize, out_rate: u32, taps: &[Vec<(usize, f32)>]) {
        let flat: Vec<Vec<(usize, f32, f32)>> = taps.iter().map(|t| t.iter().map(|&(b, g)| (b, g, g)).collect()).collect();
        self.render_ramped(mem, out, samples, out_rate, &flat);
    }

    /// The taps of this frame, each ramping from its gain at the end of the
    /// last frame (`ramp_from`; 0 for a voice that wasn't playing: it
    /// fades in over its first frame) to its gain in `taps`; buffers it no
    /// longer goes to ramp down to 0. Remembers `taps` for the next frame.
    pub fn ramp_taps(&mut self, taps: Vec<Vec<(usize, f32)>>) -> Vec<Vec<(usize, f32, f32)>> {
        let none = Vec::new();
        let ramped: Vec<Vec<(usize, f32, f32)>> = taps
            .iter()
            .enumerate()
            .map(|(c, t)| {
                let from = self.ramp_from.get(c).unwrap_or(&none);
                let mut r: Vec<(usize, f32, f32)> = t.iter().map(|&(b, g)| (b, from.iter().find(|x| x.0 == b).map_or(0.0, |x| x.1), g)).collect();
                r.extend(from.iter().filter(|x| !t.iter().any(|y| y.0 == x.0)).map(|&(b, g)| (b, g, 0.0)));
                r
            })
            .collect();
        self.ramp_from = taps;
        if crate::env_flag!("SWRC_AUDIO_RAMPLOG") {
            // (debugging) how many taps change gain from one frame to the
            // next while playing, and the biggest step, per 200 frames.
            use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
            static N: AtomicU64 = AtomicU64::new(0);
            static CHANGED: AtomicU64 = AtomicU64::new(0);
            static STEP: AtomicU64 = AtomicU64::new(0);
            for t in &ramped {
                for &(_, g0, g1) in t.iter() {
                    N.fetch_add(1, Relaxed);
                    if g0 != 0.0 && g1 != 0.0 && (g1 - g0).abs() > 1e-4 {
                        CHANGED.fetch_add(1, Relaxed);
                        STEP.fetch_max(((g1 - g0).abs() / g0.abs().max(g1.abs()) * 1000.0) as u64, Relaxed);
                    }
                }
            }
            if N.load(Relaxed) > 4000 {
                eprintln!("[ramp] {} ms: {} of {} voice taps changed gain between frames, biggest step {:.1}% ", gaps::now_us() / 1000, CHANGED.swap(0, Relaxed), N.swap(0, Relaxed), STEP.swap(0, Relaxed) as f32 / 10.0);
            }
        }
        ramped
    }

    /// As `render`, each tap's gain going linearly from its first value to
    /// its second over the frame. Returns how many output samples the voice
    /// played (fewer than `samples`: it ran out or isn't playing), and keeps
    /// what it added to each buffer at its last sample in `last_out`.
    pub fn render_ramped(&mut self, mem: &GuestMemory, out: &mut [f32], samples: usize, out_rate: u32, taps: &[Vec<(usize, f32, f32)>]) -> usize {
        if !self.in_use || self.play_state != STARTED || self.sample_rate == 0 {
            return 0;
        }
        let mut played = 0;
        let mut last = [0f32; 6];
        let step = self.step(out_rate);
        let nearest = crate::env_flag!("SWRC_AUDIO_NEAREST");
        if !self.mixed && self.bl.is_none() && step > 1.0001 && !nearest && band_limited() {
            self.bl = Some(Box::new(BandLimit { ring: [[0.0; BL_RING]; 6], count: 0, fed: (self.current, self.offset as u32) }));
        }
        self.mixed = true;
        // The filter's half-width in source samples: BL_LOBES crossings of
        // a sinc cut at the output's Nyquist frequency (the source's when slower).
        let bl_h = (BL_LOBES * step.max(1.0)).min(BL_DELAY as f64);
        let mut weights: Vec<(i64, f32)> = Vec::new();
        for i in 0..samples {
            // Past the end of the current buffer: loop or move on.
            let mut guard = 0;
            while self.valid[self.current] && self.offset >= self.length(self.current) as f64 && guard < 8 {
                guard += 1;
                if self.bl.is_some() {
                    // The rest of this buffer's samples go into the filter first.
                    let len = self.length(self.current);
                    self.bl_feed(mem, len);
                }
                let b = self.buffers[self.current];
                if b.looping && (b.loop_count < 0 || self.loops_done < b.loop_count) {
                    // On into the loop by what the step went past its end
                    // (dropped, each pass slipped by up to a step).
                    let over = self.offset - self.length(self.current) as f64;
                    self.loops_done += 1;
                    self.offset = over.clamp(0.0, 1.0e9);
                    self.dec = None;
                    if let Some(bl) = self.bl.as_mut() {
                        bl.fed = (self.current, 0);
                    }
                    if self.decoding & DECODE_RESET_PLAYED_AT_LOOP != 0 {
                        self.played_samples = 0;
                    }
                } else {
                    // The last queued buffer ran out and wasn't the
                    // stream's end: the title was late with the next one.
                    if !b.end_of_stream && !self.valid[(self.current + 1) % 4] && self.dry_since.is_none() {
                        self.dry_since = Some(gaps::now_us());
                    }
                    self.finish_current();
                    if let Some(bl) = self.bl.as_mut() {
                        bl.fed = (self.current, 0);
                    }
                }
            }
            if !self.valid[self.current] {
                break;
            }
            played = i + 1;
            let b = self.buffers[self.current];
            if self.offset == 0.0 && (self.channels == 2 || crate::envs::var("SWRC_BUFLOG") == Some("all")) && crate::env_flag!("SWRC_BUFLOG") {
                let n = self.length(self.current);
                let peak = (0..n).step_by(16).map(|j| self.sample(mem, self.current, b.start + j, 0).abs()).fold(0.0f32, f32::max);
                eprintln!("[buflog] {:.3} s: voice {:p} slot {} starts, {n} samples, peak {peak:.3}, queued {:?}, at {:x} from {} to {} loop {} count {} region {}..{} loops done {} eos {} played {} fmt {} pitch {:.2}", gaps::now_us() as f64 / 1e6, self as *const _, self.current, self.valid, b.addr, b.start, b.end, b.looping, b.loop_count, b.loop_first, b.loop_last, self.loops_done, b.end_of_stream, self.played_samples, self.format, self.pitch);
            }
            let start = self.bounds(self.current).0;
            let k = start + self.offset as u32;
            // One source sample per output sample, on the sample: as it is.
            let exact = nearest || (step == 1.0 && self.offset.fract() == 0.0);
            // ADPCM is one channel per voice; PCM16 interleaves them.
            let channels = if self.format == PCM16 { taps.len() } else { 1 };
            if self.bl.is_some() {
                self.bl_feed(mem, self.offset as u32 + 1);
                self.bl_weights(bl_h, &mut weights);
            }
            for (c, t) in taps.iter().enumerate().take(channels) {
                if t.is_empty() {
                    continue;
                }
                let s = if let Some(bl) = self.bl.as_ref() {
                    let r = &bl.ring[c.min(5)];
                    weights.iter().map(|&(j, w)| r[j as usize & (BL_RING - 1)] * w).sum()
                } else if exact {
                    self.sample(mem, self.current, k, c)
                } else {
                    self.between(mem, k, start, c)
                };
                last[c.min(5)] = s;
                let at = (i + 1) as f32 / samples as f32;
                for &(b, g0, g1) in t {
                    if let Some(o) = out.get_mut(b * samples + i) {
                        *o += s * (g0 + (g1 - g0) * at);
                    }
                }
            }
            self.play_on(step);
        }
        if played > 0 {
            self.last_out.clear();
            let at = played as f32 / samples as f32;
            for (c, t) in taps.iter().enumerate() {
                for &(b, g0, g1) in t {
                    let v = last[c.min(5)] * (g0 + (g1 - g0) * at);
                    if v != 0.0 {
                        self.last_out.push((b, v));
                    }
                }
            }
        }
        played
    }

    /// Pushes the current buffer's samples up to (not including) `upto`
    /// (from its start offset, at most its length) into the band-limit ring.
    fn bl_feed(&mut self, mem: &GuestMemory, upto: u32) {
        let Some(mut bl) = self.bl.take() else { return };
        let len = self.length(self.current);
        let upto = upto.min(len);
        if bl.fed.0 != self.current {
            bl.fed = (self.current, 0);
        }
        // Far behind (moved on without mixing): only the last ring's worth.
        let from = bl.fed.1.max(upto.saturating_sub(BL_RING as u32));
        let start = self.bounds(self.current).0;
        let channels = if self.format == PCM16 { (self.channels as usize).clamp(1, 6) } else { 1 };
        for j in from..upto {
            let at = (bl.count as usize) & (BL_RING - 1);
            for c in 0..channels {
                bl.ring[c][at] = self.sample(mem, self.current, start + j, c);
            }
            bl.count += 1;
        }
        bl.fed.1 = bl.fed.1.max(upto);
        self.bl = Some(bl);
    }

    /// The ring positions and weights of the output sample now: the
    /// voice's position BL_DELAY source samples back, `h` samples each side.
    fn bl_weights(&self, h: f64, out: &mut Vec<(i64, f32)>) {
        out.clear();
        let Some(bl) = self.bl.as_ref() else { return };
        let k = bl_kernel();
        let p = bl.count as f64 - 1.0 + self.offset.fract() - BL_DELAY as f64;
        let base = p.floor();
        let f = p - base;
        let n = h.ceil() as i64;
        let mut sum = 0f32;
        for j in (1 - n)..=n {
            let idx = base as i64 + j;
            let x = (f - j as f64).abs() / h;
            if x >= 1.0 {
                continue;
            }
            let w = k[(x * BL_TABLE as f64) as usize];
            sum += w;
            if idx >= 0 {
                out.push((idx, w));
            }
        }
        if sum.abs() > 1e-6 {
            for o in out.iter_mut() {
                o.1 /= sum;
            }
        }
    }
}

/// Buffers a voice has played to their ends before it counts as one the
/// title feeds piece by piece (`Engine::fed_voice_ends`).
const FED_PIECES: u32 = 2;

/// DecodingBehaviourFlags (VoiceInParameter +0x15C, 16 bits; as Ryujinx's
/// DecodingBehaviour). These were swapped: Skyward Sword HD sets 1 (reset
/// at loop) on its voices, which then played at pitch 1 and the renderer's
/// rate whatever their own pitch (Link's voice too high).
const DECODE_RESET_PLAYED_AT_LOOP: u32 = 1;
const DECODE_SKIP_PITCH_AND_RATE: u32 = 2;

impl Voice {
    /// Source samples per output sample.
    fn step(&self, out_rate: u32) -> f64 {
        if self.decoding & DECODE_SKIP_PITCH_AND_RATE != 0 {
            return 1.0;
        }
        self.sample_rate as f64 * self.pitch.max(0.0) as f64 / out_rate as f64
    }

    /// Moves on by `by` source samples in the current buffer, at most to its
    /// end. What the title reads as played counts source samples: at 48 kHz
    /// out, a 32 kHz voice's second is 32000 (counting the output's samples
    /// told a title reading its position from it one and a half times that).
    fn play_on(&mut self, by: f64) {
        let len = self.length(self.current) as f64;
        let to = self.offset + by;
        self.played_samples += (to.min(len) as u64).saturating_sub(self.offset as u64);
        self.offset = to;
    }

    /// The sample count of buffer `i` (end - start; of its loop region
    /// once the current buffer has looped).
    fn length(&self, i: usize) -> u32 {
        let (start, end) = self.bounds(i);
        end.saturating_sub(start)
    }

    /// Where buffer `i` plays from and to (samples from its address). A
    /// looping buffer plays from its start the first time and then its loop
    /// region (WaveBuffer LoopStartSampleOffset / LoopEndSampleOffset, as
    /// the console's renderer and Ryujinx's DataSourceHelper). Looping the
    /// whole buffer instead played each loop's attack again every pass:
    /// Skyward Sword HD gives every looping sound such a region (its menu
    /// sparkle, the rupee and item jingles' sustains), which came out
    /// restarting and harsh ("distorted"). SWRC_AUDIO_WHOLE_LOOPS=1: as before.
    fn bounds(&self, i: usize) -> (u32, u32) {
        let b = &self.buffers[i];
        if i == self.current
            && self.loops_done > 0
            && b.looping
            && b.loop_first != 0
            && b.loop_last != 0
            && b.loop_first < b.loop_last
            && !crate::env_flag!("SWRC_AUDIO_WHOLE_LOOPS")
        {
            return (b.loop_first, b.loop_last);
        }
        (b.start, b.end)
    }

    /// Retires the current buffer and moves to the next (the ADPCM decoder
    /// carries its history on into the next buffer).
    fn finish_current(&mut self) {
        if let Some((i, _)) = self.dec
            && i == self.current
        {
            self.dec = Some((usize::MAX, 0));
        }
        // A stream's end: the played sample count starts again (as the
        // console's renderer; Skyward Sword HD marks every buffer so and
        // reads the count as the position in the current one).
        if self.buffers[self.current].end_of_stream {
            self.played_samples = 0;
        }
        self.valid[self.current] = false;
        self.consumed = self.consumed.wrapping_add(1);
        self.current = (self.current + 1) % 4;
        self.offset = 0.0;
        self.loops_done = 0;
    }

    /// Advances by `out_samples` output samples at `out_rate`; calls
    /// `sample(voice, buffer, index)` for each source sample position used
    /// (the mixer reads them). Returns false when nothing is queued.
    pub fn advance(&mut self, out_samples: u32, out_rate: u32, mut on_buffer_start: impl FnMut(&mut Voice)) {
        if !self.in_use || self.play_state != STARTED || self.sample_rate == 0 {
            return;
        }
        let step = self.step(out_rate);
        let mut left = out_samples as f64 * step;
        // At most a few buffers per frame (a buffer of 0 samples finishes at once).
        for _ in 0..16 {
            if left <= 0.0 || !self.valid[self.current] {
                break;
            }
            if self.offset == 0.0 && self.loops_done == 0 {
                on_buffer_start(self);
            }
            let len = self.length(self.current) as f64;
            let room = (len - self.offset).max(0.0);
            if left < room {
                self.play_on(left);
                left = 0.0;
            } else {
                self.play_on(room);
                left -= room;
                let b = self.buffers[self.current];
                if b.looping && (b.loop_count < 0 || self.loops_done < b.loop_count) {
                    self.loops_done += 1;
                    self.offset = 0.0;
                    if self.decoding & DECODE_RESET_PLAYED_AT_LOOP != 0 {
                        self.played_samples = 0;
                    }
                } else {
                    self.finish_current();
                }
            }
        }
    }

    /// Stop: every queued buffer counts as consumed and playback restarts
    /// from the first sample of the next one queued. The title goes on
    /// filling the slots in turn, so the current one moves past those dropped
    /// (as the console's renderer): staying, a voice stopped with buffers
    /// queued and started again waited at a slot already dropped, silent
    /// until the title came round to it.
    fn flush_all(&mut self) {
        for i in 0..4 {
            if self.valid[i] {
                self.valid[i] = false;
                self.consumed = self.consumed.wrapping_add(1);
                self.current = (self.current + 1) % 4;
            }
        }
        self.dec = None;
        self.near = Default::default();
        self.bl = None;
        self.mixed = false;
        self.offset = 0.0;
        self.loops_done = 0;
        self.played_samples = 0;
    }
}

/// Aux parameters may be in the older layout (quirks.rs): without it such
/// effects had no capacity and every frame returned silence, muting the
/// buffers they replace. Off for the others until each is checked (Breath
/// of the Wild has such effects too).
static OLD_AUX_LAYOUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn set_old_aux_layout(on: bool) {
    OLD_AUX_LAYOUT.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Frames of return data an Aux effect waits for before playing them, and
/// again after it runs out (0: none, the default; SWRC_AUX_PRIME in
/// quirks.rs, testing). Tears of the Kingdom misses a return about one
/// frame in five; this did not help there (it keeps 2-3 frames ahead).
static AUX_PRIME: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub fn set_aux_prime(frames: u32) {
    AUX_PRIME.store(frames, std::sync::atomic::Ordering::Relaxed);
}

/// The return buffers (by their info address) playing now (primed).
static AUX_PLAYING: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());

/// SWRC_OLD_AUX_LAYOUT=1: the older layout for any title (testing).
fn old_aux_layout() -> bool {
    OLD_AUX_LAYOUT.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_OLD_AUX_LAYOUT")
}

/// An Aux effect: each audio frame the renderer writes its input mix into a
/// circular "send" buffer the title reads, and plays what the title wrote
/// into a "return" buffer. FMOD (Animal Crossing) mixes the whole game this
/// way, timed by the send buffer. The buffers start with a header the SDK
/// keeps (nn::audio::ReadAuxBuffer / WriteAuxBuffer): the title's position
/// at +0x00 (send: read) / +0x04 (return: write), the renderer's at +0x40
/// (return: read) / +0x44 (send: write); samples are s32, one block of a
/// frame's samples per channel.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Aux {
    pub enabled: bool,
    pub channels: u32,
    /// The mix the effect is in (EffectInParameter +4), and the buffer of
    /// that mix each return channel replaces (Output, parameter +0x18): the
    /// returns go on to the final mix from there, like a voice's samples.
    pub mix_id: u32,
    pub input: [u8; 6],
    pub output: [u8; 6],
    pub send_info: u64,
    pub send_storage: u64,
    pub return_info: u64,
    pub return_storage: u64,
    /// Capacity of each buffer, in samples.
    pub total: u32,
    /// Samples per channel per audio frame.
    pub frame: u32,
}

impl Aux {
    /// From an Aux EffectInParameter (version 1; parameters from +0x20).
    pub fn parse(e: &[u8]) -> Aux {
        Aux::parse_layout(e, old_aux_layout())
    }

    /// As `parse`, `old`: the older renderers' layout.
    fn parse_layout(e: &[u8], old: bool) -> Aux {
        let a = Aux {
            enabled: r8(e, 0x02) != 0,
            channels: r32(e, 0x50).min(6),
            mix_id: r32(e, 0x04),
            input: std::array::from_fn(|i| r8(e, 0x20 + i)),
            output: std::array::from_fn(|i| r8(e, 0x38 + i)),
            send_info: r64(e, 0x60),
            send_storage: r64(e, 0x68),
            return_info: r64(e, 0x70),
            return_storage: r64(e, 0x78),
            total: r32(e, 0x84),
            frame: r32(e, 0x88),
        };
        // Older renderers (REV4: Mario Kart 8 Deluxe) leave +0x80..+0x8C
        // empty: the capacity is the buffer storage size at +0x58, and a
        // frame is the renderer's sample count (filled in when mixing).
        if a.total == 0 && old {
            return Aux { total: r32(e, 0x58), ..a };
        }
        a
    }

    /// One audio frame (Ryujinx's AuxiliaryBufferCommand): `send` (planar,
    /// `channels` x `frame` samples) into the send buffer for the title, and
    /// the title's return samples out if a whole frame is there (else None:
    /// the outputs are silent this frame).
    pub fn process(&self, mem: &mut GuestMemory, send: &[i32]) -> Option<Vec<i32>> {
        let r = self.process_inner(mem, send);
        // SWRC_AUXLOG=1 (debug): each effect whose frame came back empty,
        // the first times, with its parameters and the return positions.
        if r.is_none() && crate::env_flag!("SWRC_AUXLOG") {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let k = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if k < 20 || k % 2000 == 0 {
                let at = |a: u64, o: u64| if a == 0 { u32::MAX } else { mem.read_u32(a + o).unwrap_or(u32::MAX) };
                eprintln!(
                    "[aux] no return: {:?} return read {} write {} send read {} write {}",
                    self,
                    at(self.return_info, 0x40),
                    at(self.return_info, 0x04),
                    at(self.send_info, 0x00),
                    at(self.send_info, 0x44)
                );
            }
        }
        r
    }

    fn process_inner(&self, mem: &mut GuestMemory, send: &[i32]) -> Option<Vec<i32>> {
        if !self.enabled || self.channels == 0 || self.frame == 0 || self.total == 0 || self.send_info == 0 {
            return None;
        }
        let n = self.frame * self.channels;
        if n > self.total {
            return None;
        }
        // Send: n samples at the renderer's write position.
        let w = mem.read_u32(self.send_info + 0x44).ok()? % self.total;
        let mut bytes = vec![0u8; (n as usize) * 4];
        for (o, v) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(send) {
            *o = v.to_le_bytes();
        }
        let first = (self.total - w).min(n);
        mem.write(self.send_storage + w as u64 * 4, &bytes[..first as usize * 4]).ok()?;
        if first < n {
            mem.write(self.send_storage, &bytes[first as usize * 4..]).ok()?;
        }
        mem.write_u32(self.send_info + 0x44, (w + n) % self.total).ok()?;
        // Return: a frame, if the title has written one.
        if self.return_info == 0 || self.return_storage == 0 {
            return None;
        }
        let r = mem.read_u32(self.return_info + 0x40).ok()? % self.total;
        let cw = mem.read_u32(self.return_info + 0x04).ok()? % self.total;
        let avail = if cw >= r { cw - r } else { cw + self.total - r };
        if crate::env_flag!("SWRC_AUDIO_FRAMELOG") {
            // (debugging) return frames ready and send frames the title
            // hasn't read, when they change.
            let sr = mem.read_u32(self.send_info).unwrap_or(0) % self.total;
            let sw = (w + n) % self.total;
            let backlog = if sw >= sr { sw - sr } else { sw + self.total - sr };
            static LAST: std::sync::Mutex<Vec<(u64, u32, u32)>> = std::sync::Mutex::new(Vec::new());
            let mut l = LAST.lock().unwrap();
            let now = (self.return_info, avail / n, backlog / n);
            match l.iter_mut().find(|x| x.0 == self.return_info) {
                Some(x) if *x == now => {}
                Some(x) => {
                    *x = now;
                    gaps::note(&format!("aux {:x} return ready {} send unread {} (of {})", self.return_info & 0xFFFF, now.1, now.2, self.total / n));
                }
                None => l.push(now),
            }
        }
        let prime = AUX_PRIME.load(std::sync::atomic::Ordering::Relaxed);
        if prime > 0 {
            let mut playing = AUX_PLAYING.lock().unwrap();
            let at = playing.iter().position(|&a| a == self.return_info);
            if avail < n {
                // Ran out: wait for `prime` frames again.
                if let Some(i) = at {
                    playing.swap_remove(i);
                }
                return None;
            }
            if at.is_none() {
                if avail < (prime * n).min(self.total - n) {
                    return None;
                }
                playing.push(self.return_info);
            }
        } else if avail < n {
            return None;
        }
        let first = (self.total - r).min(n);
        mem.read(self.return_storage + r as u64 * 4, &mut bytes[..first as usize * 4]).ok()?;
        if first < n {
            mem.read(self.return_storage, &mut bytes[first as usize * 4..]).ok()?;
        }
        mem.write_u32(self.return_info + 0x40, (r + n) % self.total).ok()?;
        Some(bytes.as_chunks::<4>().0.iter().map(|b| i32::from_le_bytes(*b)).collect())
    }
}

/// A mix (MixInParameter, 0x930 bytes): its volume (+0), buffer count (+8),
/// the volume from each of its buffers to each destination buffer (24x24
/// floats at +0x24) and where it goes (mix +0x924, splitter +0x928).
#[derive(Clone)]
pub struct Mix {
    pub volume: f32,
    pub buffers: u32,
    pub destination: u32,
    pub destination_splitter: u32,
    pub matrix: Box<[[f32; 24]; 24]>,
}

/// A splitter destination (0x70 bytes): a mix and volumes into its buffers.
#[derive(Clone, Copy)]
pub struct SplitterDestination {
    pub mix: u32,
    pub volumes: [f32; 24],
}

/// The final mix's id (MixId 0).
const FINAL_MIX: u32 = 0;
/// "No mix" / "no splitter": 0x7FFFFFFF in mixes (the final mix's
/// destination), 0xFFFFFFFF in voices.
fn unused(id: u32) -> bool {
    id == 0x7FFF_FFFF || id == 0xFFFF_FFFF
}

/// Every voice of one renderer, its Aux effects, and where sound goes.
#[derive(Default)]
pub struct Engine {
    pub voices: Vec<Voice>,
    /// The device sink's final-mix buffer per output channel (empty: unknown).
    pub sink_map: Vec<u8>,
    /// Mixes by id.
    pub mixes: std::collections::HashMap<u32, Mix>,
    /// Splitters: id -> destination ids; destinations by id.
    pub splitters: std::collections::HashMap<u32, Vec<u32>>,
    pub destinations: std::collections::HashMap<u32, SplitterDestination>,
    /// Voice channel resources: id -> volume into each of 24 mix buffers.
    pub resources: std::collections::HashMap<u32, [f32; 24]>,
    pub aux: Vec<Aux>,
    /// Each Aux effect's (processing order, effect slot), as `aux`.
    pub aux_order: Vec<(u32, usize)>,
    /// The other effects the renderer runs itself (audren_effects.rs:
    /// BufferMixer, Delay, Reverb, I3dl2Reverb), with their delay lines.
    pub effects: Vec<super::audren_effects::Effect>,
    /// The renderer revision (REVn), for the effects' channel order.
    pub revision: u32,
    /// The Aux effects (by their return buffer) that had a frame of return
    /// data at the last tick: the ones `aux_behind` is worth waiting for.
    pub aux_answered: std::collections::HashSet<u64>,
    /// Per Aux effect (by its return buffer): how loud it returns what it
    /// is sent, for the frames it answers late.
    pub aux_gain: std::collections::HashMap<u64, f32>,
    /// The title's memory (refreshed with each update).
    pub mem: Option<GuestMemory>,
    /// The host output, once something is to be heard.
    pub output: Option<Arc<AudioOut>>,
    /// Opens the host output when first needed.
    pub open_output: Option<Box<dyn Fn() -> Arc<AudioOut> + Send>>,
    /// A renderer at another rate than the output's 48 kHz (Skyward Sword
    /// HD's is 32 kHz): where the next output sample falls, in input
    /// samples after the last one kept here.
    pub resample: To48k,
    /// The tails still fading of voices that stopped mid-wave: (mix buffer,
    /// level), as the console's renderer's depop (Ryujinx DepopPrepare /
    /// DepopForMixBuffers): a sound cut off at a crest otherwise clicks.
    pub depop: Vec<(usize, f32)>,
}

/// Adds the fading tails in `tails` ((mix buffer, level)) to `buf` from
/// output sample `from` of the frame on, each falling to about a third in
/// half a millisecond (Ryujinx's depop factors: 0.962189 a sample at
/// 48 kHz, 0.943695 at 32 kHz); drops the ones that have died away.
fn apply_depop(tails: &mut Vec<(usize, f32)>, buf: &mut [f32], samples: usize, from: usize, rate: u32) {
    let decay = if rate >= 48000 { 0.962189f32 } else { 0.943695 };
    for (b, v) in tails.iter_mut() {
        for k in from..samples {
            if let Some(o) = buf.get_mut(*b * samples + k) {
                *o += *v;
            }
            *v *= decay;
        }
    }
    tails.retain(|x| x.1.abs() > 1e-6);
}

/// A renderer's stereo frames at `rate` as 48 kHz samples, going on from
/// frame to frame: band-limited (windowed sinc, `TAPS` input samples each
/// side, so the output is that much late) instead of straight lines
/// between samples, which added images of everything above 16 kHz's
/// mirror and dulled the top (Skyward Sword HD's 32 kHz renderer: menu
/// sounds "slightly robotic"). SWRC_AUDIO_LINEAR_48K=1: as before.
#[derive(Default)]
pub struct To48k {
    /// Where the next output sample falls, in input samples from the
    /// start of the next frame (negative: among the kept ones).
    pos: f64,
    /// The last 2 * TAPS input samples (oldest first), as kept for the
    /// next frame; empty before the first.
    hist: Vec<[f32; 2]>,
    /// The linear converter's state (SWRC_AUDIO_LINEAR_48K).
    linear: (f64, [i16; 2]),
}

const TAPS: usize = 8;

impl To48k {
    pub fn convert(&mut self, frame: &[i16], rate: u32) -> Vec<i16> {
        if crate::env_flag!("SWRC_AUDIO_LINEAR_48K") {
            return to_48k_linear(frame, rate, &mut self.linear);
        }
        let n = frame.len() / 2;
        if n == 0 {
            return Vec::new();
        }
        let h = TAPS as i64;
        if self.hist.is_empty() {
            // Start TAPS samples late: silence before the first frame.
            self.hist = vec![[0.0; 2]; 2 * TAPS];
            self.pos = -(TAPS as f64);
        }
        let k = self.hist.len() as i64;
        let at = |i: i64| -> [f32; 2] {
            if i < 0 {
                self.hist[(k + i) as usize]
            } else {
                let i = i as usize;
                [frame[i * 2] as f32, frame[i * 2 + 1] as f32]
            }
        };
        let step = rate as f64 / crate::audio::SAMPLE_RATE as f64;
        // Pass band: to 90% of the lower Nyquist frequency.
        let cut = 0.9 * (1.0f64).min(1.0 / step);
        let mut out = Vec::with_capacity((n as f64 / step) as usize * 2 + 4);
        let mut pos = self.pos;
        while pos.floor() as i64 + h < n as i64 {
            let base = pos.floor() as i64;
            let (mut l, mut r, mut sum) = (0f64, 0f64, 0f64);
            for j in (base - h + 1)..=(base + h) {
                let w = sinc_tap(pos - j as f64, cut);
                let x = at(j);
                l += x[0] as f64 * w;
                r += x[1] as f64 * w;
                sum += w;
            }
            // Normalised: flat sound stays exactly flat at every phase.
            let g = if sum.abs() > 1e-9 { 1.0 / sum } else { 0.0 };
            out.push((l * g).round().clamp(-32768.0, 32767.0) as i16);
            out.push((r * g).round().clamp(-32768.0, 32767.0) as i16);
            pos += step;
        }
        self.pos = pos - n as f64;
        let keep: Vec<[f32; 2]> = ((n as i64 - k)..n as i64).map(at).collect();
        self.hist = keep;
        out
    }
}

/// A windowed (Blackman) sinc tap `x` input samples from the output
/// position, low-passed at `cut` of the input's Nyquist frequency.
fn sinc_tap(x: f64, cut: f64) -> f64 {
    let t = TAPS as f64;
    if x.abs() >= t {
        return 0.0;
    }
    let a = std::f64::consts::PI * x * cut;
    let s = if a.abs() < 1e-9 { 1.0 } else { a.sin() / a };
    let p = std::f64::consts::PI * x / t;
    s * (0.42 + 0.5 * p.cos() + 0.08 * (2.0 * p).cos())
}

/// The old converter: straight lines between samples. `state` is the
/// position of the next output sample (0 = the previous frame's last
/// sample, 1 = this frame's first) and that last sample.
fn to_48k_linear(frame: &[i16], rate: u32, state: &mut (f64, [i16; 2])) -> Vec<i16> {
    let n = frame.len() / 2;
    if n == 0 {
        return Vec::new();
    }
    let step = rate as f64 / crate::audio::SAMPLE_RATE as f64;
    let at = |i: usize, c: usize, last: &[i16; 2]| -> f64 { if i == 0 { last[c] as f64 } else { frame[(i - 1) * 2 + c] as f64 } };
    let mut out = Vec::with_capacity((n as f64 / step) as usize * 2 + 4);
    let (mut pos, last) = (state.0, state.1);
    while pos < n as f64 {
        let i = pos as usize;
        let f = pos - i as f64;
        for c in 0..2 {
            let (a, b) = (at(i, c, &last), at(i + 1, c, &last));
            out.push((a + (b - a) * f).round().clamp(-32768.0, 32767.0) as i16);
        }
        pos += step;
    }
    *state = (pos - n as f64, [frame[(n - 1) * 2], frame[(n - 1) * 2 + 1]]);
    out
}

pub type Shared = Arc<Mutex<Engine>>;

fn r8(b: &[u8], o: usize) -> u8 {
    b.get(o).copied().unwrap_or(0)
}
fn r32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap())).unwrap_or(0)
}
fn r64(b: &[u8], o: usize) -> u64 {
    b.get(o..o + 8).map(|x| u64::from_le_bytes(x.try_into().unwrap())).unwrap_or(0)
}
fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_bits(r32(b, o))
}

/// The highest volume taken as one. The highest a title was seen to set is
/// 4.48 (Animal Crossing 3.0.3); a misread one was 785.
const VOLUME_MAX: f32 = 32.0;

/// The volume at `o`. One that is no number, or far above what titles use,
/// is something misread: silence (never a blast in someone's headphones),
/// and logged once for each `of` (what, and its id) with its bytes (`raw`).
fn volume_at(b: &[u8], o: usize, of: (&'static str, u32), raw: std::ops::Range<usize>) -> f32 {
    let v = f32_at(b, o);
    if v.is_finite() && v.abs() <= VOLUME_MAX {
        return v;
    }
    static SEEN: Mutex<Vec<(&str, u32)>> = Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() < 64 && !seen.contains(&of) {
        seen.push(of);
        eprintln!("[audren] {} {}: a volume of {v} taken as 0; bytes {:02x?}", of.0, of.1, b.get(raw).unwrap_or(&[]));
    }
    0.0
}

impl Engine {
    pub fn new(voices: usize) -> Engine {
        Engine {
            voices: vec![Voice::default(); voices],
            ..Default::default()
        }
    }

    /// Takes the voice channel resources section (0x70 bytes each: id,
    /// 24 mix volumes, in use).
    pub fn update_resources(&mut self, section: &[u8]) {
        for r in section.as_chunks::<0x70>().0 {
            if r8(r, 0x64) == 0 {
                continue;
            }
            let mut v = [0f32; 24];
            for (i, x) in v.iter_mut().enumerate() {
                *x = volume_at(r, 4 + 4 * i, ("voice channel", r32(r, 0)), 0..r.len());
            }
            self.resources.insert(r32(r, 0), v);
        }
    }

    /// Takes the sinks section: the device sink's channel map (final-mix
    /// buffer per output channel).
    pub fn update_sinks(&mut self, section: &[u8]) {
        for sk in section.as_chunks::<0x140>().0 {
            // Type 1: device sink; in use at +1.
            if sk[0] != 1 || sk[1] == 0 {
                continue;
            }
            let count = (r32(sk, 0x120) as usize).min(6);
            let map: Vec<u8> = sk[0x124..0x124 + count].to_vec();
            if map != self.sink_map {
                eprintln!("[audren] device sink: {count} channels from final-mix buffers {map:?}, downmix {}", sk[0x12B]);
                self.sink_map = map;
            }
        }
    }

    /// Takes the mixes section: every mix (MixInParameter, 0x930 bytes), or
    /// a 0x20-byte header (count at +4) and the changed ones.
    pub fn update_mixes(&mut self, section: &[u8], all: usize) {
        const MIX: usize = 0x930;
        let (list, n) = if section.len() == all * MIX {
            (section, all)
        } else if section.len() >= 0x20 && (section.len() - 0x20).is_multiple_of(MIX) {
            (&section[0x20..], (r32(section, 4) as usize).min((section.len() - 0x20) / MIX))
        } else {
            return;
        };
        for m in list.as_chunks::<MIX>().0.iter().take(n) {
            if r8(m, 0x0C) == 0 {
                continue;
            }
            let id = r32(m, 0x10);
            if (crate::env_flag!("SWRC_AUDIO_RAMPLOG") || crate::env_flag!("SWRC_AUDIO_FRAMELOG")) && let Some(was) = self.mixes.get(&id) {
                let v = volume_at(m, 0x00, ("mix", id), 0..0x30);
                let changed = (0..24).flat_map(|i| (0..24).map(move |j| (i, j))).filter(|&(i, j)| was.matrix[i][j] != volume_at(m, 0x24 + 4 * (24 * i + j), ("mix", id), 0..0x30)).count();
                let dest = r32(m, 0x924) != was.destination || r32(m, 0x928) != was.destination_splitter;
                if v != was.volume || changed > 0 || dest {
                    gaps::note(&format!("mix {id} volume {} -> {v}, {changed} matrix changed, destination moved {dest}", was.volume));
                }
                if crate::env_flag!("SWRC_AUDIO_RAMPLOG") && (v != was.volume || changed > 0) {
                    eprintln!("[ramp] {} ms: mix {id} volume {} -> {v}, {changed} matrix volumes changed", gaps::now_us() / 1000, was.volume);
                }
            }
            let mut matrix = Box::new([[0f32; 24]; 24]);
            for (i, row) in matrix.iter_mut().enumerate() {
                for (j, x) in row.iter_mut().enumerate() {
                    *x = volume_at(m, 0x24 + 4 * (24 * i + j), ("mix", id), 0..0x30);
                }
            }
            self.mixes.insert(
                id,
                Mix {
                    volume: volume_at(m, 0x00, ("mix", id), 0..0x30),
                    buffers: r32(m, 0x08).min(24),
                    destination: r32(m, 0x924),
                    destination_splitter: r32(m, 0x928),
                    matrix,
                },
            );
        }
    }

    /// Takes the splitter section: a header ("SNDH", info count, destination
    /// count, 0x20 bytes), the infos ("SNDI", id, sample rate, destination
    /// count, destination ids, 12 more bytes) and the destinations ("SNDD",
    /// id, 24 volumes at +8, mix id at +0x68, in use at +0x6C; 0x70 bytes).
    /// Newer renderer revisions have two filters after the mix id, and after
    /// those: in use, reset the previous volume, 10 spare bytes. (0x90 bytes
    /// with integer filters, 0xA8 with float ones. The filters aren't
    /// applied yet.)
    pub fn update_splitters(&mut self, section: &[u8]) {
        if section.len() < 0x20 || &section[0..4] != b"SNDH" {
            return;
        }
        let (infos, dests) = (r32(section, 4) as usize, r32(section, 8) as usize);
        let mut at = 0x20;
        for n in 0..infos {
            if section.get(at..at + 4) != Some(b"SNDI") {
                if crate::env_flag!("SWRC_VOICELOG") {
                    let near: Vec<String> = section[at.saturating_sub(0x20)..(at + 0x30).min(section.len())]
                        .chunks(4)
                        .map(|w| format!("{:08x}", u32::from_le_bytes(w.try_into().unwrap_or([0; 4]))))
                        .collect();
                    eprintln!("[splitters] info {n}/{infos} at 0x{at:x} of 0x{:x} is no SNDI: {near:?}", section.len());
                }
                // Only the splitters that changed are sent (as Ryujinx
                // reads it): the destinations follow. Monster Hunter
                // Generations Ultimate counts all its 182 splitters in every
                // update and sends their destinations alone; stopped here,
                // its voices (every one goes through a splitter) had none
                // and the whole game was silent.
                break;
            }
            let (id, count) = (r32(section, at + 4), r32(section, at + 0xC) as usize);
            let ids: Vec<u32> = (0..count.min(256)).map(|i| r32(section, at + 0x10 + 4 * i)).collect();
            self.splitters.insert(id, ids);
            // The next entry: after the ids and 12 more bytes, at the next
            // 16-byte boundary in newer renderer revisions and right there in
            // older ones (Animal Crossing 1.0.0's); or right after the ids,
            // or at the 16-byte boundary from there; whichever starts one.
            // The boundary comes first: the padding isn't cleared, and what
            // is left in it can be a marker too (Animal Crossing 3.0.3: read
            // from there, "SNDD" became a volume of 785).
            let packed = at + 0x10 + 4 * count;
            let next = |p: usize| matches!(section.get(p..p + 4), Some(b"SNDI") | Some(b"SNDD"));
            at = [(packed + 0xC).next_multiple_of(0x10), packed + 0xC, packed, packed.next_multiple_of(0x10)]
                .into_iter()
                .find(|p| next(*p))
                .unwrap_or(packed + 0xC);
        }
        // The entries' length: what fits the section (rounded up to 16
        // bytes) and has the next entry where it ends.
        let marker = |p: usize| section.get(p..p + 4) == Some(b"SNDD");
        let len = [0xA8, 0x90, 0x70]
            .into_iter()
            .find(|len| at + len * dests <= section.len() && (dests < 2 || marker(at + len)))
            .unwrap_or(0x70);
        for _ in 0..dests {
            if !marker(at) {
                return;
            }
            let id = r32(section, at + 4);
            let mut volumes = [0f32; 24];
            for (i, x) in volumes.iter_mut().enumerate() {
                *x = volume_at(section, at + 8 + 4 * i, ("splitter destination", id), at..at + len);
            }
            // One the title has let go of takes no sound. (Only read from
            // the longer entries: the short ones have always been taken as
            // they came, and nothing is known to be wrong.)
            if len > 0x70 && r8(section, at + len - 12) == 0 {
                self.destinations.remove(&id);
            } else {
                self.destinations.insert(
                    id,
                    SplitterDestination {
                        mix: r32(section, at + 0x68),
                        volumes,
                    },
                );
            }
            at += len;
        }
    }

    /// Volumes into the final mix's buffers of `v` (volumes into mix `mix`'s
    /// buffers), following sub-mixes to the final mix (at most 8 deep). A mix
    /// goes on through its volume matrix to its destination mix, or through
    /// its splitter: buffer c to destinations c, c + n, ... (n buffers), each
    /// with its own volumes into its mix.
    fn to_final(&self, mix: u32, v: &[f32; 24], depth: u32) -> [f32; 24] {
        if mix == FINAL_MIX || depth > 8 {
            return *v;
        }
        let Some(m) = self.mixes.get(&mix) else { return *v };
        let n = (m.buffers as usize).clamp(1, 24);
        if unused(m.destination) && !unused(m.destination_splitter) {
            let mut out = [0f32; 24];
            for (idx, d) in self.splitters.get(&m.destination_splitter).into_iter().flatten().enumerate() {
                let (c, Some(dest)) = (idx % n, self.destinations.get(d)) else { continue };
                if v[c] == 0.0 {
                    continue;
                }
                let scaled: [f32; 24] = std::array::from_fn(|j| v[c] * m.volume * dest.volumes[j]);
                for (o, p) in out.iter_mut().zip(self.to_final(dest.mix, &scaled, depth + 1)) {
                    *o += p;
                }
            }
            return out;
        }
        let mut out = [0f32; 24];
        for (i, vi) in v.iter().enumerate().take(n) {
            if *vi == 0.0 {
                continue;
            }
            for (j, o) in out.iter_mut().enumerate() {
                *o += vi * m.volume * m.matrix[i][j];
            }
        }
        if !unused(m.destination) {
            self.to_final(m.destination, &out, depth + 1)
        } else {
            out
        }
    }

    /// Each channel's left and right gain: the voice's volume times that
    /// channel's volumes (its channel resource, or its splitter destinations
    /// c, c + n, ...), through mixes to the final mix, folded to stereo (5.1:
    /// FL FR FC LFE RL RR).
    /// Final-mix buffer volumes folded to stereo (5.1: FL FR FC LFE RL RR).
    fn fold(&self, f: [f32; 24]) -> (f32, f32) {
        let final_buffers = self.mixes.get(&FINAL_MIX).map_or(6, |m| m.buffers);
        let k = std::f32::consts::FRAC_1_SQRT_2;
        if final_buffers >= 6 {
            (f[0] + k * f[2] + k * f[4], f[1] + k * f[2] + k * f[5])
        } else if final_buffers == 1 {
            (f[0], f[0])
        } else {
            (f[0], f[1])
        }
    }

    fn gains(&self, v: &Voice) -> Vec<(f32, f32)> {
        let vol = v.volume.clamp(0.0, 4.0);
        let n = (v.channels as usize).clamp(1, 6);
        let fold = |f: [f32; 24]| {
            let (l, r) = self.fold(f);
            (vol * l, vol * r)
        };
        (0..n)
            .map(|c| {
                if !unused(v.splitter_id) && v.mix_id != FINAL_MIX {
                    let mut f = [0f32; 24];
                    for (idx, d) in self.splitters.get(&v.splitter_id).into_iter().flatten().enumerate() {
                        if idx % n == c
                            && let Some(dest) = self.destinations.get(d)
                        {
                            for (o, p) in f.iter_mut().zip(self.to_final(dest.mix, &dest.volumes, 0)) {
                                *o += p;
                            }
                        }
                    }
                    fold(f)
                } else if let Some(m) = self.resources.get(&v.channel_resources[c]) {
                    fold(self.to_final(v.mix_id, m, 0))
                } else {
                    (vol * 0.7, vol * 0.7)
                }
            })
            .collect()
    }

    /// Takes the effects section (`each` bytes per effect): Aux effects
    /// (type 2) are kept for the frame clock; BufferMixer, Delay, Reverb
    /// and I3dl2Reverb (audren_effects.rs) keep their delay lines from
    /// update to update, slot by slot. SWRC_AUDIO_EFFECTS=0: only Aux, as
    /// before (testing).
    pub fn update_effects(&mut self, section: &[u8], each: usize) {
        use super::audren_effects as fx;
        let aux_slots: Vec<(usize, &[u8])> = section.chunks_exact(each).enumerate().filter(|(_, e)| r8(e, 0) == 2).collect();
        let aux: Vec<Aux> = aux_slots.iter().map(|(_, e)| Aux::parse(e)).collect();
        self.aux_order = aux_slots.iter().map(|(i, e)| (r32(e, 0x18), *i)).collect();
        let shown = |v: &[fx::Effect]| v.iter().map(|e| (e.slot, e.enabled, e.mix_id, e.order, e.params)).collect::<Vec<_>>();
        let before = shown(&self.effects);
        let mut old: Vec<Option<fx::Effect>> = std::mem::take(&mut self.effects).into_iter().map(Some).collect();
        let mut effects = Vec::new();
        if crate::envs::var("SWRC_AUDIO_EFFECTS") != Some("0") {
            for (i, e) in section.chunks_exact(each).enumerate() {
                if !fx::handles(r8(e, 0)) {
                    continue;
                }
                let Some(next) = fx::Effect::parse(i, e, self.revision) else { continue };
                let kept = old.iter_mut().find(|o| o.as_ref().is_some_and(|o| o.slot == i)).and_then(Option::take);
                effects.push(match kept {
                    Some(mut k) => {
                        k.take(next, r8(e, 1) != 0);
                        k
                    }
                    None => next,
                });
            }
        }
        let changed = shown(&effects) != before;
        if crate::env_flag!("SWRC_AUDIO_FRAMELOG") {
            let now = shown(&effects);
            for e in &now {
                match before.iter().find(|b| b.0 == e.0) {
                    Some(b) if b != e => gaps::note(&format!("fx #{} {:?} -> {:?}", e.0, b, e)),
                    None => gaps::note(&format!("fx #{} new {:?}", e.0, e)),
                    _ => {}
                }
            }
            if aux != self.aux {
                gaps::note(&format!("aux changed {:?}", aux.iter().map(|a| (a.enabled, a.mix_id)).collect::<Vec<_>>()));
            }
        }
        if aux != self.aux || changed {
            for a in &aux {
                eprintln!("[audren] aux effect: {a:x?}");
            }
            let types: Vec<u8> = section.chunks_exact(each).map(|e| r8(e, 0)).filter(|t| *t != 0).collect();
            eprintln!("[audren] effect types in use: {types:?}");
            if crate::env_flag!("SWRC_AUDIO_LEVELS") || crate::env_flag!("SWRC_VOICELOG") {
                for e in &effects {
                    eprintln!("[audren] effect {e:?}");
                }
            }
        }
        self.aux = aux;
        self.effects = effects;
    }

    /// Takes the voices section of an update (`count` VoiceInParameters).
    pub fn update_voices(&mut self, section: &[u8]) {
        self.update_voices_sized(section, VOICE_IN);
    }

    /// As `update_voices`, with VoiceInParameters of `size` bytes (VOICE_IN
    /// or VOICE_IN_FLOAT_BIQUAD).
    pub fn update_voices_sized(&mut self, section: &[u8], size: usize) {
        let shift = size - VOICE_IN;
        let mut moved = [0u8; VOICE_IN];
        let mut cut = Vec::new();
        for (i, raw) in section.chunks_exact(size).enumerate() {
            // Back to the 0x170 layout: the fields before the filters, then
            // the ones after them (the filters themselves are not used).
            let p: &[u8; VOICE_IN] = if shift == 0 {
                raw.try_into().unwrap()
            } else {
                moved[..0x3C].copy_from_slice(&raw[..0x3C]);
                moved[0x3C..].copy_from_slice(&raw[0x3C + shift..]);
                &moved
            };
            let Some(v) = self.voices.get_mut(i) else { break };
            let is_new = r8(p, 0x08) != 0;
            let in_use = r8(p, 0x09) != 0;
            if is_new {
                // A voice that was still sounding fades out.
                cut.append(&mut v.last_out);
                *v = Voice::default();
                v.current = r32(p, 0x40) as usize % 4;
            }
            v.in_use = in_use;
            if !in_use {
                continue;
            }
            let state = r8(p, 0x0A);
            if state == STOPPED && v.play_state != STOPPED {
                v.flush_all();
            }
            if state != STARTED {
                v.dry_since = None;
            }
            if state != v.play_state && crate::env_flag!("SWRC_VOICELOG") {
                eprintln!("[audren] {:.3} s: voice #{i} state {} -> {state} (buffers {:?})", gaps::now_us() as f64 / 1e6, v.play_state, v.valid);
            }
            v.play_state = state;
            v.format = r8(p, 0x0B);
            v.sample_rate = r32(p, 0x0C);
            v.channels = r32(p, 0x18).clamp(1, 6);
            v.pitch = f32_at(p, 0x1C);
            v.volume = volume_at(p, 0x20, ("voice", i as u32), 0..0x68);
            v.data_source = (r64(p, 0x48), r64(p, 0x50));
            v.mix_id = r32(p, 0x58);
            v.splitter_id = r32(p, 0x5C);
            v.decoding = r32(p, 0x15C) & 0xFFFF;
            for (c, id) in v.channel_resources.iter_mut().enumerate() {
                *id = r32(p, 0x140 + 4 * c);
            }
            // SWRC_VOICELOG: each distinct voice kind once (format, channels,
            // mix, splitter, state).
            if crate::env_flag!("SWRC_VOICELOG") {
                type Kind = (u8, u32, u32, u32, u8);
                static SEEN: std::sync::Mutex<Vec<Kind>> = std::sync::Mutex::new(Vec::new());
                let k = (v.format, v.channels, v.mix_id, v.splitter_id, state);
                let mut seen = SEEN.lock().unwrap();
                if !seen.contains(&k) {
                    seen.push(k);
                    eprintln!(
                        "[voicekind] #{i}: format {} x{} mix {} splitter {} state {state} rate {}",
                        k.0, k.1, k.2 as i32, k.3 as i32, v.sample_rate
                    );
                }
            }
            // New wave buffers: the title clears "sent to server" on a slot it
            // has just filled.
            for s in 0..4 {
                let w = &p[WAVE_BUFFERS_AT + s * WAVE_BUFFER..WAVE_BUFFERS_AT + (s + 1) * WAVE_BUFFER];
                let sent = r8(w, 0x1A) != 0;
                if !sent {
                    // A buffer for a voice that ran dry: the sound had a gap.
                    if let Some(t) = v.dry_since.take() {
                        gaps::note_dry(gaps::now_us().saturating_sub(t));
                    }
                    v.buffers[s] = WaveBuffer {
                        addr: r64(w, 0x00),
                        size: r64(w, 0x08),
                        start: r32(w, 0x10),
                        end: r32(w, 0x14),
                        looping: r8(w, 0x18) != 0,
                        end_of_stream: r8(w, 0x19) != 0,
                        loop_count: r32(w, 0x1C) as i32,
                        context: r64(w, 0x20),
                        loop_first: r32(w, 0x30),
                        loop_last: r32(w, 0x34),
                    };
                    v.valid[s] = v.buffers[s].addr != 0 || v.buffers[s].end > v.buffers[s].start;
                }
            }
            // FlushWaveBufferCount: drop that many queued buffers.
            for _ in 0..r8(p, 0x159) {
                if v.valid[v.current] {
                    v.finish_current();
                }
            }
            if r8(p, 0x158) != 0 {
                v.dropped = false;
            }
        }
        self.depop.append(&mut cut);
    }

    /// SWRC_VOICELOG: the voices in use, once a second (debugging).
    pub fn log_voices(&self) {
        let used: Vec<String> = self
            .voices
            .iter()
            .enumerate()
            .filter(|(_, v)| v.in_use)
            .map(|(i, v)| {
                let g: Vec<String> = self.gains(v).iter().map(|(l, r)| format!("({l:.2}, {r:.2})")).collect();
                let res: Vec<String> = v.channel_resources[..v.channels.clamp(1, 6) as usize]
                    .iter()
                    .map(|id| self.resources.get(id).map_or("-".into(), |m| format!("{:.2?}", &m[..6])))
                    .collect();
                format!(
                    "#{i} state {} fmt {} {} Hz x{} pitch {:.2} flags {} vol {:.2} mix {} splitter {} gains {} res {:?} bufs {:?} played {} consumed {}",
                    v.play_state,
                    v.format,
                    v.sample_rate,
                    v.channels,
                    v.pitch,
                    v.decoding,
                    v.volume,
                    v.mix_id,
                    v.splitter_id,
                    g.join(" "),
                    res,
                    v.valid,
                    v.played_samples,
                    v.consumed
                )
            })
            .collect();
        eprintln!("[voices] {} in use: {}", used.len(), used.join("; "));
        let mut sp: Vec<_> = self.splitters.iter().map(|(k, v)| format!("{k}:{v:?}")).collect();
        sp.sort();
        eprintln!("[splitters] {} infos {sp:?}, {} destinations", self.splitters.len(), self.destinations.len());
        for (id, m) in &self.mixes {
            let nz: Vec<String> = (0..24)
                .flat_map(|i| (0..24).map(move |j| (i, j)))
                .filter(|&(i, j)| m.matrix[i][j] != 0.0)
                .map(|(i, j)| format!("{i}>{j} {:.2}", m.matrix[i][j]))
                .collect();
            let dests: Vec<String> = self
                .splitters
                .get(&m.destination_splitter)
                .into_iter()
                .flatten()
                .map(|d| match self.destinations.get(d) {
                    Some(x) => format!("{d}->mix {} {:.2?}", x.mix, &x.volumes[..6]),
                    None => format!("{d}->?"),
                })
                .collect();
            eprintln!(
                "[mixes] {id}: vol {:.2} buffers {} dest {} splitter {} {dests:?} matrix {nz:?}",
                m.volume, m.buffers, m.destination, m.destination_splitter
            );
        }
    }

    /// The VoiceOutStatus of every voice.
    pub fn voice_status(&self, out: &mut [u8]) {
        for (i, o) in out.as_chunks_mut::<VOICE_OUT>().0.iter_mut().enumerate() {
            let Some(v) = self.voices.get(i) else { break };
            o[0..8].copy_from_slice(&v.played_samples.to_le_bytes());
            o[8..12].copy_from_slice(&v.consumed.to_le_bytes());
            o[12] = v.dropped as u8;
        }
    }

    /// Where each channel of `v` goes: (mix buffer, volume) pairs, given
    /// each mix's first buffer in `offsets` (its channel resource's volumes
    /// into its mix, or its splitter destinations c, c + n, ...).
    fn taps(&self, v: &Voice, offsets: &std::collections::HashMap<u32, usize>) -> Vec<Vec<(usize, f32)>> {
        let vol = v.volume.clamp(0.0, 4.0);
        let n = (v.channels as usize).clamp(1, 6);
        let into = |mix: u32, vols: &[f32; 24], out: &mut Vec<(usize, f32)>| {
            let Some(&base) = offsets.get(&mix) else { return };
            for (b, x) in vols.iter().enumerate().take(self.buffer_count(mix)) {
                if *x != 0.0 {
                    out.push((base + b, vol * x));
                }
            }
        };
        (0..n)
            .map(|c| {
                let mut t = Vec::new();
                if !unused(v.splitter_id) && v.mix_id != FINAL_MIX {
                    for (idx, d) in self.splitters.get(&v.splitter_id).into_iter().flatten().enumerate() {
                        if idx % n == c
                            && let Some(dest) = self.destinations.get(d)
                        {
                            into(dest.mix, &dest.volumes, &mut t);
                        }
                    }
                } else if let Some(m) = self.resources.get(&v.channel_resources[c]) {
                    into(v.mix_id, m, &mut t);
                }
                t
            })
            .collect()
    }

    fn buffer_count(&self, mix: u32) -> usize {
        self.mixes
            .get(&mix)
            .map_or(if mix == FINAL_MIX { 6 } else { 0 }, |m| (m.buffers as usize).min(24))
    }

    /// How many mixes lie between `mix` and the final mix (sub-mixes run
    /// farthest first, as on the console).
    fn distance(&self, mix: u32, depth: u32) -> u32 {
        if mix == FINAL_MIX || depth > 8 {
            return 0;
        }
        let Some(m) = self.mixes.get(&mix) else { return 0 };
        let next: Vec<u32> = if !unused(m.destination) {
            vec![m.destination]
        } else {
            self.splitters
                .get(&m.destination_splitter)
                .into_iter()
                .flatten()
                .filter_map(|d| self.destinations.get(d).map(|x| x.mix))
                .collect()
        };
        1 + next.iter().map(|&x| self.distance(x, depth + 1)).max().unwrap_or(0)
    }

    /// Whether a voice the title feeds piece by piece (it has played
    /// FED_PIECES buffers to their ends: a stream, not a sound effect in one
    /// buffer) would play the last sound queued for it to its end in the
    /// next frame of `samples` at `rate`.
    pub fn fed_voice_ends(&self, samples: u32, rate: u32) -> bool {
        self.voices.iter().any(|v| {
            if !v.in_use || v.play_state != STARTED || v.sample_rate == 0 || v.consumed < FED_PIECES || !v.valid[v.current] {
                return false;
            }
            let need = samples as f64 * v.step(rate);
            let mut have = -v.offset;
            for k in 0..4 {
                let i = (v.current + k) % 4;
                if !v.valid[i] {
                    break;
                }
                let b = &v.buffers[i];
                if b.looping && (b.loop_count < 0 || k > 0 || v.loops_done < b.loop_count) {
                    return false;
                }
                have += v.length(i) as f64;
                if have > need {
                    return false;
                }
            }
            true
        })
    }

    /// One audio frame of `samples` output samples at `rate`, as the
    /// console's renderer runs it (Ryujinx's CommandGenerator): voices into
    /// their mixes' buffers; each sub-mix, farthest from the final mix
    /// first, runs its Aux effects (its buffers go to the title, which
    /// returns them processed: FMOD pans and mixes this way) and then adds
    /// its buffers into its destinations (volume matrix, or splitter:
    /// destination d takes buffer d % n); the final mix runs its effects and
    /// its volume, and the device sink's channels are folded to stereo.
    /// Whether the title still owes return data to an Aux effect it
    /// answered at the last tick: its audio thread hasn't processed that
    /// frame yet. Mixing the next frame now would leave the effect's
    /// outputs silent for it (5 ms cut out of everything that goes through
    /// the effect: a click). The clock waits a little for it (audren.rs).
    pub fn aux_behind(&self) -> bool {
        let Some(mem) = &self.mem else { return false };
        self.aux.iter().any(|a| {
            if !a.enabled || a.channels == 0 || a.total == 0 || a.return_info == 0 || !self.aux_answered.contains(&a.return_info) {
                return false;
            }
            // (An older layout's frame is the renderer's sample count: not
            // known here, and such titles are left as they were.)
            let n = a.frame * a.channels;
            if n == 0 || n > a.total {
                return false;
            }
            let (Ok(r), Ok(w)) = (mem.read_u32(a.return_info + 0x40), mem.read_u32(a.return_info + 0x04)) else { return false };
            let (r, w) = (r % a.total, w % a.total);
            (if w >= r { w - r } else { w + a.total - r }) < n
        })
    }

    pub fn tick(&mut self, samples: u32, rate: u32) {
        let Some(mut mem) = self.mem.take() else {
            for v in &mut self.voices {
                v.advance(samples, rate, |_| {});
            }
            return;
        };
        let samples = samples as usize;
        // Every mix's buffers, one after another (the final mix's first).
        let mut ids: Vec<u32> = self.mixes.keys().copied().filter(|&m| m != FINAL_MIX).collect();
        ids.sort_by_key(|&m| (std::cmp::Reverse(self.distance(m, 0)), m));
        let mut offsets = std::collections::HashMap::new();
        let mut total = 0;
        for m in std::iter::once(FINAL_MIX).chain(ids.iter().copied()) {
            offsets.insert(m, total);
            total += self.buffer_count(m);
        }
        let mut buf = vec![0f32; total * samples];
        let taps: Vec<Vec<Vec<(usize, f32)>>> = self.voices.iter().map(|v| self.taps(v, &offsets)).collect();
        // The tails of voices cut off mid-wave go on fading.
        let mut depop = std::mem::take(&mut self.depop);
        apply_depop(&mut depop, &mut buf, samples, 0, rate);
        // SWRC_AUDIO_NO_RAMP=1: volumes step at each frame and voices stop
        // dead, as before (comparing).
        let no_ramp = crate::env_flag!("SWRC_AUDIO_NO_RAMP");
        let framelog = crate::env_flag!("SWRC_AUDIO_FRAMELOG");
        let tail_max = |t: &[(usize, f32)]| t.iter().fold(0f32, |m, x| m.max(x.1.abs()));
        for (vi, (v, t)) in self.voices.iter_mut().zip(taps).enumerate() {
            let playing = v.in_use && v.play_state == STARTED && v.sample_rate != 0;
            if no_ramp {
                v.render(&mem, &mut buf, samples, rate, &t);
                continue;
            }
            if !playing {
                // Stopped, freed or new since the last frame: no ramp
                // carries over; what it played last fades out.
                v.ramp_from.clear();
                let mut tail = std::mem::take(&mut v.last_out);
                if framelog && tail_max(&tail) > 1e-3 {
                    gaps::note(&format!("v{vi} stopped tail {:.3}", tail_max(&tail)));
                }
                apply_depop(&mut tail, &mut buf, samples, 0, rate);
                depop.extend(tail);
                continue;
            }
            if framelog {
                let was: Vec<(usize, f32)> = v.ramp_from.iter().flatten().copied().collect();
                let now: Vec<(usize, f32)> = t.iter().flatten().copied().collect();
                if was.is_empty() {
                    if now.iter().any(|x| x.1 != 0.0) {
                        gaps::note(&format!("v{vi} starts (fade in) gain {:.3}", now.iter().fold(0f32, |m, x| m.max(x.1.abs()))));
                    }
                } else {
                    let moved = was.iter().any(|x| x.1 != 0.0 && !now.iter().any(|y| y.0 == x.0)) || now.iter().any(|x| x.1 != 0.0 && !was.iter().any(|y| y.0 == x.0));
                    if moved {
                        gaps::note(&format!("v{vi} moves buffers {:?} -> {:?}", was.iter().map(|x| x.0).collect::<Vec<_>>(), now.iter().map(|x| x.0).collect::<Vec<_>>()));
                    }
                    let step = now.iter().filter_map(|x| was.iter().find(|y| y.0 == x.0).map(|y| (x.1 - y.1).abs())).fold(0f32, f32::max);
                    if step > 0.05 {
                        gaps::note(&format!("v{vi} gain step {step:.3}"));
                    }
                }
            }
            let t = v.ramp_taps(t);
            let played = v.render_ramped(&mem, &mut buf, samples, rate, &t);
            if played < samples {
                // It ran out within the frame: the rest of it fades from
                // where it ended.
                v.ramp_from.clear();
                let mut tail = std::mem::take(&mut v.last_out);
                if framelog && tail_max(&tail) > 1e-3 {
                    gaps::note(&format!("v{vi} ran out at {played} tail {:.3}", tail_max(&tail)));
                }
                apply_depop(&mut tail, &mut buf, samples, played, rate);
                depop.extend(tail);
            }
        }
        depop.retain(|x| x.0 < total);
        self.depop = depop;
        // SWRC_AUDIO_ONLY=voices: Aux effects pass their input through (the
        // title's processing left out; debugging).
        let bypass = crate::envs::var("SWRC_AUDIO_ONLY") == Some("voices");
        let levels = crate::env_flag!("SWRC_AUDIO_LEVELS");
        let peak = |b: &[f32]| b.iter().fold(0f32, |m, x| m.max(x.abs()));
        for m in ids.iter().copied().chain(std::iter::once(FINAL_MIX)) {
            let base = offsets[&m];
            if levels {
                let n = self.buffer_count(m);
                levels::note(format!("mix {m} in"), peak(&buf[base * samples..(base + n) * samples]));
                levels::note(format!("mix {m} buffers"), n as f32);
                if crate::envs::var("SWRC_AUDIO_LEVELS") == Some("2") {
                    for b in 0..n {
                        levels::note(format!("mix {m} buffer {b:02}"), peak(&buf[(base + b) * samples..(base + b + 1) * samples]));
                    }
                }
                levels::note(format!("mix {m} volume"), self.mixes.get(&m).map_or(-1.0, |x| x.volume));
            }
            // The mix's effects in their processing order (the console
            // orders them by it: Ryujinx MixState.UpdateFrom).
            let mut steps: Vec<(u32, usize, Option<usize>, Option<usize>)> = Vec::new();
            for (i, a) in self.aux.iter().enumerate() {
                if a.mix_id == m {
                    let (order, slot) = self.aux_order.get(i).copied().unwrap_or((0, i));
                    steps.push((order, slot, Some(i), None));
                }
            }
            for (i, e) in self.effects.iter().enumerate() {
                if e.mix_id == m {
                    steps.push((e.order, e.slot, None, Some(i)));
                }
            }
            steps.sort_by_key(|s| (s.0, s.1));
            for (_, _, aux_at, fx_at) in steps {
                if let Some(i) = fx_at {
                    let (ins, outs) = if levels { self.effects[i].buffers(base) } else { Default::default() };
                    let at = |buf: &[f32], bs: &[usize]| bs.iter().filter(|&&b| b < total).fold(0f32, |m, &b| m.max(peak(&buf[b * samples..(b + 1) * samples])));
                    let before = at(&buf, &ins);
                    self.effects[i].process(&mut buf, base, samples, total);
                    if levels {
                        let slot = self.effects[i].slot;
                        levels::note(format!("mix {m} effect #{slot} in"), before);
                        levels::note(format!("mix {m} effect #{slot} out"), at(&buf, &outs));
                    }
                    continue;
                }
                let Some(a) = aux_at.map(|i| self.aux[i]) else { continue };
                // An older layout's frame: the renderer's sample count.
                let old = a.frame == 0 && a.total != 0 && old_aux_layout();
                let a = &Aux { frame: if old { samples as u32 } else { a.frame }, ..a };
                let c = a.channels as usize;
                if !a.enabled || bypass {
                    for k in 0..c {
                        let (i, o) = (base + a.input[k] as usize, base + a.output[k] as usize);
                        if i != o && i < total && o < total {
                            buf.copy_within(i * samples..(i + 1) * samples, o * samples);
                        }
                    }
                    continue;
                }
                let f = a.frame as usize;
                let mut send = vec![0i32; c * f];
                for k in 0..c {
                    let i = base + a.input[k] as usize;
                    for (s, x) in send[k * f..(k + 1) * f].iter_mut().zip(buf.get(i * samples..).unwrap_or(&[])) {
                        *s = (x * 32767.0) as i32;
                    }
                }
                let ret = a.process(&mut mem, &send);
                // How loud the title's effect returns what it is sent (it
                // answers a frame or more later: an average over frames).
                let gain = match &ret {
                    Some(r) => {
                        self.aux_answered.insert(a.return_info);
                        let energy = |v: &[i32]| v.iter().map(|x| (*x as f64) * (*x as f64)).sum::<f64>();
                        let (sent, back) = (energy(&send), energy(r));
                        let g = self.aux_gain.entry(a.return_info).or_insert(1.0);
                        // (Near silence says nothing of it.)
                        if sent > 1e4 * send.len() as f64 {
                            *g = *g * 0.9 + ((back / sent).sqrt().min(4.0) as f32) * 0.1;
                        }
                        None
                    }
                    None => {
                        self.aux_answered.remove(&a.return_info);
                        self.aux_gain.get(&a.return_info).copied()
                    }
                };
                if levels {
                    levels::note(format!("mix {m} aux send"), send.iter().fold(0i32, |m, x| m.max(x.abs())) as f32 / 32767.0);
                    levels::note(format!("mix {m} aux return"), ret.as_ref().map_or(0.0, |r| r.iter().fold(0i32, |m, x| m.max(x.abs())) as f32 / 32767.0));
                    levels::note(format!("mix {m} aux missing"), if ret.is_none() { 1.0 } else { 0.0 });
                }
                for k in 0..c {
                    let o = base + a.output[k] as usize;
                    let in_place = a.output[k] == a.input[k];
                    let Some(out) = buf.get_mut(o * samples..(o + 1) * samples) else { continue };
                    match (&ret, gain) {
                        (Some(r), _) => {
                            for (x, y) in out.iter_mut().zip(&r[k * f..(k + 1) * f]) {
                                *x = *y as f32 / 32767.0;
                            }
                        }
                        // No answer in time from an effect that has answered
                        // before and works in place: what it was sent, as
                        // loud as it returns things, in place of a 5 ms hole
                        // in everything that passes through it (Animal
                        // Crossing has one on its final mix: all its sound).
                        (None, Some(g)) if in_place && !crate::env_flag!("SWRC_AUDIO_AUX_HOLES") => {
                            gaps::AUX_COVERED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            gaps::event(&format!("aux covered mix {m} out {k}"));
                            for x in out.iter_mut() {
                                *x *= g;
                            }
                        }
                        (None, _) => {
                            gaps::AUX.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            gaps::event(&format!("aux silent mix {m} out {k}"));
                            out.fill(0.0)
                        }
                    }
                }
            }
            if m == FINAL_MIX {
                break;
            }
            // On to the destinations.
            let Some(mix) = self.mixes.get(&m) else { continue };
            let n = self.buffer_count(m).max(1);
            let mut add = |from: usize, to_mix: u32, to_buf: usize, vol: f32| {
                let Some(&tb) = offsets.get(&to_mix) else { return };
                let (src, dst) = (base + from, tb + to_buf);
                if vol == 0.0 || src == dst || dst >= total || src >= total {
                    return;
                }
                for k in 0..samples {
                    buf[dst * samples + k] += buf[src * samples + k] * vol;
                }
            };
            if !unused(mix.destination) {
                for i in 0..n {
                    for j in 0..self.buffer_count(mix.destination) {
                        add(i, mix.destination, j, mix.volume * mix.matrix[i][j]);
                    }
                }
            } else if !unused(mix.destination_splitter) {
                for (idx, d) in self.splitters.get(&mix.destination_splitter).into_iter().flatten().enumerate() {
                    let Some(dest) = self.destinations.get(d) else { continue };
                    for j in 0..self.buffer_count(dest.mix) {
                        add(idx % n, dest.mix, j, mix.volume * dest.volumes[j]);
                    }
                }
            }
        }
        self.mem = Some(mem);
        // The final mix's volume; the sink's channels folded to stereo
        // (5.1: FL FR FC LFE RL RR).
        let fvol = self.mixes.get(&FINAL_MIX).map_or(1.0, |m| m.volume);
        let fin = self.buffer_count(FINAL_MIX);
        let at = |c: usize, k: usize| -> f32 {
            let b = self.sink_map.get(c).map_or(c, |&b| b as usize);
            if b < fin { buf[b * samples + k] * fvol } else { 0.0 }
        };
        let six = self.sink_map.len().max(fin) >= 6;
        let kq = std::f32::consts::FRAC_1_SQRT_2;
        let mut frame = Vec::with_capacity(samples * 2);
        for k in 0..samples {
            let (l, r) = if six {
                (at(0, k) + kq * at(2, k) + kq * at(4, k), at(1, k) + kq * at(2, k) + kq * at(5, k))
            } else if fin == 1 {
                (at(0, k), at(0, k))
            } else {
                (at(0, k), at(1, k))
            };
            frame.push((l * 32767.0).clamp(-32768.0, 32767.0) as i16);
            frame.push((r * 32767.0).clamp(-32768.0, 32767.0) as i16);
        }
        if levels {
            levels::note("final".to_string(), frame.iter().fold(0f32, |m, x| m.max((*x as f32 / 32767.0).abs())));
            levels::report();
        }
        if self.output.is_none() && frame.iter().all(|x| *x == 0) {
            return;
        }
        // The output plays 48 kHz: a renderer at another rate is converted
        // (played as it was, 32 kHz sound ran 1.5 times fast with gaps).
        let frame = if rate != crate::audio::SAMPLE_RATE { self.resample.convert(&frame, rate) } else { frame };
        gaps::flush_notes();
        gaps::OUT_POS.fetch_add(frame.len() as u64 / 2, std::sync::atomic::Ordering::Relaxed);
        // SWRC_AUDIO_RAW=<file>: what the renderer plays, appended as raw
        // 48 kHz stereo 16-bit samples (comparing sound between builds).
        if let Some(path) = crate::envs::var("SWRC_AUDIO_RAW") {
            use std::io::Write;
            static FILE: std::sync::Mutex<Option<std::fs::File>> = std::sync::Mutex::new(None);
            let mut f = FILE.lock().unwrap();
            if f.is_none() {
                *f = std::fs::File::create(&path).ok();
            }
            if let Some(f) = f.as_mut() {
                let bytes: Vec<u8> = frame.iter().flat_map(|s| s.to_le_bytes()).collect();
                let _ = f.write_all(&bytes);
            }
        }
        if self.output.is_none()
            && let Some(open) = &self.open_output
        {
            self.output = Some(open());
        }
        if let Some(out) = &self.output {
            // Keep at most ~60 ms queued (the clock and the device drift).
            let _ = out.take_released(usize::MAX);
            let queued = out.queued();
            if queued < 12 {
                out.append(0, frame);
            } else {
                out.mark_seam();
                gaps::DROPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                gaps::event("dropped");
            }
            if queued == 0 {
                gaps::EMPTY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                gaps::event("empty");
            }
        }
        gaps::report();
    }
}

/// What a listener hears as skips, counted and logged every ten seconds in
/// which there were any (`[audren] gaps`): Aux effects whose return buffer
/// had no whole frame (their outputs are silent for that frame: the title's
/// audio thread was late), voices whose last buffer ran out before the
/// next came (counted when it comes: a voice that runs out and is then
/// stopped or freed simply ended, as every cutscene's sound stream does),
/// mixed frames dropped because the output had 60 ms queued,
/// and frames mixed with the output's queue empty.
/// The clock the audio debugging logs use (microseconds since its first use).
pub fn clock_us() -> u64 {
    gaps::now_us()
}

/// A gap for SWRC_AUDIO_GAPLOG (debugging).
pub fn gap_event(what: &str) {
    gaps::event(what);
}

/// A note for SWRC_AUDIO_FRAMELOG (debugging).
pub fn frame_note(what: &str) {
    gaps::note(what);
}

/// A tick waited for the title's Aux data (`gave_up`: it didn't come).
pub fn note_aux_wait(gave_up: bool) {
    gaps::event(if gave_up { "aux wait in vain" } else { "aux wait" });
    gaps::AUX_WAITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if gave_up {
        gaps::AUX_GAVE_UP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// SWRC_AUDIO_LEVELS=1 (debugging): each second of audio, the highest level
/// at each stage of the mix (0..1; "aux missing": frames without return data).
mod levels {
    static L: std::sync::Mutex<(u32, std::collections::BTreeMap<String, (f32, f32)>)> = std::sync::Mutex::new((0, std::collections::BTreeMap::new()));
    pub fn note(what: String, v: f32) {
        let mut l = L.lock().unwrap();
        let e = l.1.entry(what).or_insert((0.0, 0.0));
        e.0 = e.0.max(v);
        e.1 += v;
    }
    pub fn report() {
        let mut l = L.lock().unwrap();
        l.0 += 1;
        if l.0 % 200 == 0 {
            let text: Vec<String> = l.1.iter().map(|(k, v)| if k.ends_with("missing") { format!("{k} {}", v.1) } else { format!("{k} {:.3}", v.0) }).collect();
            eprintln!("[levels] {}", text.join(", "));
            l.1.clear();
        }
    }
}

/// The renderer skipped a frame waiting for the title's update
/// (audren.rs, WAITS_FOR_UPDATES): counted, and logged with the gaps.
pub fn note_waited() {
    gaps::WAITED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    gaps::event("waited");
    gaps::report();
}

mod gaps {
    use std::sync::atomic::{AtomicU64, Ordering};
    pub static WAITED: AtomicU64 = AtomicU64::new(0);
    pub static AUX: AtomicU64 = AtomicU64::new(0);
    pub static DRY: AtomicU64 = AtomicU64::new(0);
    pub static DRY_LONGEST: AtomicU64 = AtomicU64::new(0);
    pub static DROPPED: AtomicU64 = AtomicU64::new(0);
    pub static EMPTY: AtomicU64 = AtomicU64::new(0);
    /// Ticks that waited for the title's Aux data, and those that gave up.
    pub static AUX_WAITS: AtomicU64 = AtomicU64::new(0);
    pub static AUX_GAVE_UP: AtomicU64 = AtomicU64::new(0);
    /// Effect outputs without return data that played what was sent.
    pub static AUX_COVERED: AtomicU64 = AtomicU64::new(0);
    static TICKS: AtomicU64 = AtomicU64::new(0);
    /// 48 kHz output samples mixed so far (SWRC_AUDIO_RAW's position).
    pub static OUT_POS: AtomicU64 = AtomicU64::new(0);

    /// SWRC_AUDIO_GAPLOG=1 (debugging): each gap as it happens, with its
    /// place in SWRC_AUDIO_RAW's recording.
    pub fn event(what: &str) {
        note(what);
        if crate::env_flag!("SWRC_AUDIO_GAPLOG") {
            eprintln!("[gap] {what} at out sample {} ({} ms)", OUT_POS.load(Ordering::Relaxed), now_us() / 1000);
        }
    }

    /// SWRC_AUDIO_FRAMELOG=1 (debugging): what happened in each audio
    /// frame that could be heard at its edge, one line per such frame
    /// with its place in SWRC_AUDIO_RAW's recording.
    static NOTES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    pub fn note(what: &str) {
        if crate::env_flag!("SWRC_AUDIO_FRAMELOG") {
            NOTES.lock().unwrap().push(what.to_string());
        }
    }
    pub fn flush_notes() {
        if crate::env_flag!("SWRC_AUDIO_FRAMELOG") {
            let n = std::mem::take(&mut *NOTES.lock().unwrap());
            if !n.is_empty() {
                eprintln!("[frame] out {}: {}", OUT_POS.load(Ordering::Relaxed), n.join("; "));
            }
        }
    }

    /// Microseconds since the first call (for dry-voice gap lengths).
    pub fn now_us() -> u64 {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
    }

    /// A voice that ran dry got its next buffer `us` later.
    pub fn note_dry(us: u64) {
        event("dry");
        DRY.fetch_add(1, Ordering::Relaxed);
        DRY_LONGEST.fetch_max(us, Ordering::Relaxed);
    }

    pub fn report() {
        if TICKS.fetch_add(1, Ordering::Relaxed) % 2000 != 1999 {
            return;
        }
        let (aux, dry, dropped, empty) = (AUX.swap(0, Ordering::Relaxed), DRY.swap(0, Ordering::Relaxed), DROPPED.swap(0, Ordering::Relaxed), EMPTY.swap(0, Ordering::Relaxed));
        let longest = DRY_LONGEST.swap(0, Ordering::Relaxed) / 1000;
        let waited = WAITED.swap(0, Ordering::Relaxed);
        if waited > 0 {
            eprintln!("[audren] waited {waited} audio frames ({} ms) for the game's sound updates", waited * 5);
        }
        if aux + dry + dropped + empty + AUX_COVERED.load(Ordering::Relaxed) > 0 {
            let (waits, gave_up, covered) = (AUX_WAITS.swap(0, Ordering::Relaxed), AUX_GAVE_UP.swap(0, Ordering::Relaxed), AUX_COVERED.swap(0, Ordering::Relaxed));
            eprintln!("[audren] gaps in 2000 audio frames: aux effects without return data {aux} silent + {covered} played unprocessed ({waits} frames waited for it, {gave_up} in vain), voices run dry mid-stream {dry} (longest {longest} ms), frames dropped (output full) {dropped}, output queue empty {empty}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 32 kHz frames come out as 48 kHz: 1.5 times the samples over a run
    /// of frames, a ramp stays a ramp across frame edges.
    #[test]
    fn a_32k_renderer_plays_at_48k() {
        let mut state = To48k::default();
        let mut all = Vec::new();
        for f in 0..100 {
            let frame: Vec<i16> = (0..160).flat_map(|k| {
                let v = ((f * 160 + k) % 30000) as i16;
                [v, -v]
            }).collect();
            all.extend(state.convert(&frame, 32000));
        }
        let n = all.len() / 2;
        assert!((n as i64 - 24000).abs() <= 2, "{n} samples");
        // Each output sample is 2/3 of an input sample further on.
        for i in 20..2000 {
            let d = all[i * 2] as f64 - all[(i - 1) * 2] as f64;
            assert!((d - 2.0 / 3.0).abs() < 1.01, "step {d} at {i}");
            assert_eq!(all[i * 2], -all[i * 2 + 1]);
        }
    }

    /// A 10 kHz tone from a 32 kHz renderer: its image at 22 kHz (32 - 10)
    /// was a quarter as loud as the tone with straight lines; band-limited
    /// it is gone, and the tone keeps its level.
    #[test]
    fn a_32k_tone_has_no_image_at_48k() {
        let tone = |i: usize| (8000.0 * (2.0 * std::f64::consts::PI * 10000.0 * i as f64 / 32000.0).sin()) as i16;
        let level = |out: &[i16], f: f64| {
            let (mut re, mut im) = (0f64, 0f64);
            let m = 4800;
            for i in 0..m {
                let a = 2.0 * std::f64::consts::PI * f * i as f64 / 48000.0;
                re += out[(1000 + i) * 2] as f64 * a.cos();
                im += out[(1000 + i) * 2] as f64 * a.sin();
            }
            2.0 * (re * re + im * im).sqrt() / m as f64
        };
        let mut sinc = To48k::default();
        let mut lin = (0.0, [0i16; 2]);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for f in 0..60 {
            let frame: Vec<i16> = (0..160).flat_map(|k| [tone(f * 160 + k); 2]).collect();
            a.extend(sinc.convert(&frame, 32000));
            b.extend(to_48k_linear(&frame, 32000, &mut lin));
        }
        let (tone_a, img_a) = (level(&a, 10000.0), level(&a, 22000.0));
        let (tone_b, img_b) = (level(&b, 10000.0), level(&b, 22000.0));
        assert!(img_b > 0.1 * tone_b, "linear image {img_b} tone {tone_b}");
        assert!(img_a < 0.003 * tone_a, "sinc image {img_a} tone {tone_a}");
        assert!((tone_a - 8000.0).abs() < 80.0, "sinc tone {tone_a}");
    }

    fn voice_in(is_new: bool, state: u8, rate: u32, buffers: &[(u32, bool)]) -> Vec<u8> {
        let mut p = vec![0u8; VOICE_IN];
        p[0x08] = is_new as u8;
        p[0x09] = 1;
        p[0x0A] = state;
        p[0x0B] = PCM16;
        p[0x0C..0x10].copy_from_slice(&rate.to_le_bytes());
        p[0x18..0x1C].copy_from_slice(&2u32.to_le_bytes());
        p[0x1C..0x20].copy_from_slice(&1.0f32.to_bits().to_le_bytes());
        for (s, (len, sent)) in buffers.iter().enumerate() {
            let w = WAVE_BUFFERS_AT + s * WAVE_BUFFER;
            p[w..w + 8].copy_from_slice(&0x1000u64.to_le_bytes());
            p[w + 0x14..w + 0x18].copy_from_slice(&len.to_le_bytes());
            p[w + 0x1A] = *sent as u8;
        }
        p
    }

    /// Every destination of an update is taken whatever the entries' length,
    /// one alone too, and one no longer in use is dropped.
    #[test]
    fn splitter_destinations_of_every_length() {
        let update = |size: usize, ids: &[u32], used: u8| {
            let mut b = vec![0u8; 0x20];
            b[..4].copy_from_slice(b"SNDH");
            b[8..12].copy_from_slice(&(ids.len() as u32).to_le_bytes());
            for id in ids {
                let mut e = vec![0u8; size];
                e[..4].copy_from_slice(b"SNDD");
                e[4..8].copy_from_slice(&id.to_le_bytes());
                e[8 + 4 * *id as usize..][..4].copy_from_slice(&1f32.to_le_bytes());
                e[0x68..0x6C].copy_from_slice(&(id + 5).to_le_bytes());
                let at = if size == 0x70 { 0x6C } else { size - 12 };
                e[at] = used;
                b.extend(e);
            }
            b.resize(b.len().next_multiple_of(16), 0);
            b
        };
        for size in [0x70usize, 0x90, 0xA8] {
            let mut eng = Engine::default();
            eng.update_splitters(&update(size, &[0, 1, 2], 1));
            eng.update_splitters(&update(size, &[3], 1));
            for id in 0..4u32 {
                let d = &eng.destinations[&id];
                assert_eq!((d.mix, d.volumes[id as usize], d.volumes.iter().sum::<f32>()), (id + 5, 1.0, 1.0), "{size:#x}");
            }
            if size > 0x70 {
                eng.update_splitters(&update(size, &[1], 0));
                eng.update_splitters(&update(size, &[2, 3], 0));
                assert_eq!(eng.destinations.keys().copied().collect::<Vec<_>>(), [0], "{size:#x}");
            }
        }
    }

    /// The header counts every splitter but only changed ones are sent
    /// (Monster Hunter Generations Ultimate): the destinations still count.
    #[test]
    fn destinations_after_fewer_infos_than_counted() {
        let mut b = vec![0u8; 0x20];
        b[..4].copy_from_slice(b"SNDH");
        b[4..8].copy_from_slice(&182u32.to_le_bytes());
        b[8..12].copy_from_slice(&2u32.to_le_bytes());
        for id in 0..2u32 {
            let mut e = vec![0u8; 0x70];
            e[..4].copy_from_slice(b"SNDD");
            e[4..8].copy_from_slice(&id.to_le_bytes());
            e[8..12].copy_from_slice(&0.5f32.to_le_bytes());
            e[0x68..0x6C].copy_from_slice(&3u32.to_le_bytes());
            e[0x6C] = 1;
            b.extend(e);
        }
        let mut eng = Engine::default();
        eng.update_splitters(&b);
        assert_eq!([0, 1].map(|d| (eng.destinations[&d].mix, eng.destinations[&d].volumes[0])), [(3, 0.5), (3, 0.5)]);
    }

    /// The infos end at a 16-byte boundary in newer revisions; a marker left
    /// in the padding before it is not taken for the first destination.
    #[test]
    fn stale_markers_before_the_destinations_are_skipped() {
        for ids in 1..=5usize {
            let mut b = vec![0u8; 0x20];
            b[..4].copy_from_slice(b"SNDH");
            b[4..8].copy_from_slice(&2u32.to_le_bytes());
            b[8..12].copy_from_slice(&2u32.to_le_bytes());
            for info in 0..2u32 {
                b.extend(b"SNDI");
                b.extend([info, 48000, ids as u32].iter().flat_map(|x| x.to_le_bytes()));
                b.extend((0..ids as u32).flat_map(|i| (i + 10 * info).to_le_bytes()));
                b.extend([0u8; 0xC]);
                while b.len() % 16 != 0 {
                    b.extend(b"SNDD");
                }
            }
            for id in 0..2u32 {
                let mut e = vec![0u8; 0xA8];
                e[..4].copy_from_slice(b"SNDD");
                e[4..8].copy_from_slice(&id.to_le_bytes());
                e[8..12].copy_from_slice(&0.5f32.to_le_bytes());
                e[0x9C] = 1;
                b.extend(e);
            }
            let mut eng = Engine::default();
            eng.update_splitters(&b);
            assert_eq!(eng.splitters[&1], (0..ids as u32).map(|i| i + 10).collect::<Vec<_>>());
            assert_eq!([0, 1].map(|d| eng.destinations[&d].volumes[0]), [0.5, 0.5], "{ids} ids");
            assert_eq!(eng.destinations.len(), 2);
        }
    }

    /// A misread volume is silence, not a blast.
    #[test]
    fn absurd_volumes_are_silent() {
        let at = |v: f32| volume_at(&v.to_le_bytes(), 0, ("test", 0), 0..4);
        assert_eq!([4.48, -1.0, 32.0].map(at), [4.48, -1.0, 32.0]);
        assert_eq!([785.224, -1570.0, f32::NAN, f32::INFINITY].map(at), [0.0; 4]);
    }

    /// The float-biquad layout (0x188) reads as the 0x170 one: the same
    /// voice, with the 0x18 more filter bytes, plays the same.
    #[test]
    fn float_biquad_voices_read_like_the_short_layout() {
        let widen = |p: Vec<u8>| {
            let mut q = p[..0x3C].to_vec();
            q.extend_from_slice(&[0xAA; 0x18]);
            q.extend_from_slice(&p[0x3C..]);
            assert_eq!(q.len(), VOICE_IN_FLOAT_BIQUAD);
            q
        };
        let (mut a, mut b) = (Engine::new(1), Engine::new(1));
        let first = voice_in(true, STARTED, 48000, &[(480, false), (480, false)]);
        a.update_voices(&first);
        b.update_voices_sized(&widen(first), VOICE_IN_FLOAT_BIQUAD);
        for _ in 0..3 {
            a.tick(240, 48000);
            b.tick(240, 48000);
        }
        let (mut oa, mut ob) = (vec![0u8; VOICE_OUT], vec![0u8; VOICE_OUT]);
        a.voice_status(&mut oa);
        b.voice_status(&mut ob);
        assert_eq!(u64::from_le_bytes(ob[0..8].try_into().unwrap()), 720);
        assert_eq!(oa, ob);
    }

    #[test]
    fn buffers_are_played_and_consumed() {
        let mut e = Engine::new(1);
        // Two buffers of 480 samples at 48 kHz: four 5 ms frames finish both.
        e.update_voices(&voice_in(true, STARTED, 48000, &[(480, false), (480, false)]));
        e.tick(240, 48000);
        let mut out = vec![0u8; VOICE_OUT];
        e.voice_status(&mut out);
        assert_eq!(u64::from_le_bytes(out[0..8].try_into().unwrap()), 240);
        assert_eq!(u32::from_le_bytes(out[8..12].try_into().unwrap()), 0);
        // Sent now: the next update doesn't queue them again.
        e.update_voices(&voice_in(false, STARTED, 48000, &[(480, true), (480, true)]));
        for _ in 0..3 {
            e.tick(240, 48000);
        }
        e.voice_status(&mut out);
        assert_eq!(u32::from_le_bytes(out[8..12].try_into().unwrap()), 2);
        assert_eq!(u64::from_le_bytes(out[0..8].try_into().unwrap()), 960);
        // Nothing queued: no progress.
        e.tick(240, 48000);
        e.voice_status(&mut out);
        assert_eq!(u64::from_le_bytes(out[0..8].try_into().unwrap()), 960);
    }

    /// A voice the title feeds piece by piece is seen a frame before its
    /// last queued piece ends (the renderer then waits for a late title:
    /// audren.rs); a sound in one buffer, or a voice with more queued, is not.
    #[test]
    fn a_fed_voice_about_to_run_out_is_seen() {
        let mut e = Engine::new(1);
        e.update_voices(&voice_in(true, STARTED, 48000, &[(480, false)]));
        e.tick(240, 48000);
        // Its only buffer ends in the next frame, but nothing was fed yet.
        assert!(!e.fed_voice_ends(240, 48000));
        e.tick(240, 48000);
        e.update_voices(&voice_in(false, STARTED, 48000, &[(480, true), (480, false), (480, false)]));
        e.tick(240, 48000);
        assert!(!e.fed_voice_ends(240, 48000));
        e.tick(240, 48000);
        e.tick(240, 48000);
        // Two pieces played, half of the third and last left.
        assert!(e.fed_voice_ends(240, 48000));
        assert!(!e.fed_voice_ends(120, 48000));
        // The title's next piece: it plays on.
        e.update_voices(&voice_in(false, STARTED, 48000, &[(480, true), (480, true), (480, true), (480, false)]));
        assert!(!e.fed_voice_ends(240, 48000));
    }

    #[test]
    fn a_voice_that_runs_dry_is_a_gap_only_if_it_goes_on() {
        use crate::memory::{perm, state};
        let mut m = GuestMemory::new().unwrap();
        m.map(0x10_0000, 0x4000, state::HEAP, perm::RW).unwrap();
        let start = |end_of_stream: bool| {
            let mut v = Voice {
                in_use: true,
                play_state: STARTED,
                format: PCM16,
                sample_rate: 48000,
                channels: 1,
                pitch: 1.0,
                volume: 1.0,
                ..Default::default()
            };
            v.buffers[0] = WaveBuffer { addr: 0x10_0000, size: 0x200, end: 240, end_of_stream, ..Default::default() };
            v.valid[0] = true;
            v
        };
        let mut out = vec![0.0f32; 480];
        let taps = vec![vec![(0usize, 1.0f32)]];
        // Its only buffer plays out (240 samples) halfway through a 480-sample frame.
        let mut v = start(false);
        v.render(&m, &mut out, 480, 48000, &taps);
        assert!(v.dry_since.is_some());
        // The end of the stream is not a gap.
        let mut v = start(true);
        v.render(&m, &mut out, 480, 48000, &taps);
        assert!(v.dry_since.is_none());
        // Stopped after running dry: it ended, no gap pending.
        let mut e = Engine::new(1);
        e.voices[0] = start(false);
        e.voices[0].render(&m, &mut out, 480, 48000, &taps);
        e.update_voices(&voice_in(false, STOPPED, 48000, &[(480, true)]));
        assert!(e.voices[0].dry_since.is_none());
        // Given its next buffer: counted, and cleared.
        e.voices[0] = start(false);
        e.voices[0].render(&m, &mut out, 480, 48000, &taps);
        e.update_voices(&voice_in(false, STARTED, 48000, &[(240, true), (480, false)]));
        assert!(e.voices[0].dry_since.is_none());
        assert!(gaps::DRY.load(std::sync::atomic::Ordering::Relaxed) >= 1);
    }

    #[test]
    fn decodes_adpcm_and_carries_history() {
        use crate::memory::{perm, state};
        let mut m = GuestMemory::new().unwrap();
        m.map(0x10_0000, 0x4000, state::HEAP, perm::RW).unwrap();
        // Coefficients: predictor 1 is (2048, 0): s = nib * scale + hist1.
        let mut coefs = [0u8; 32];
        coefs[4..6].copy_from_slice(&2048i16.to_le_bytes());
        m.write(0x10_0000, &coefs).unwrap();
        // One frame: predictor 1, scale 2^0, samples +1, +1, -1, ...
        let mut frame = [0u8; 8];
        frame[0] = 0x10;
        frame[1] = 0x11;
        frame[2] = 0xF0;
        m.write(0x10_1000, &frame).unwrap();
        let mut v = Voice {
            in_use: true,
            format: ADPCM,
            sample_rate: 48000,
            channels: 1,
            pitch: 1.0,
            volume: 1.0,
            data_source: (0x10_0000, 32),
            ..Default::default()
        };
        v.buffers[0] = WaveBuffer {
            addr: 0x10_1000,
            size: 8,
            end: 14,
            ..Default::default()
        };
        v.valid[0] = true;
        let got: Vec<i32> = (0..4).map(|k| (v.sample(&m, 0, k, 0) * 32768.0).round() as i32).collect();
        // 1, 1+1, 2-1, 1+0: the history carries each sample into the next.
        assert_eq!(got, [1, 2, 1, 1]);
        // Going back restarts from the buffer's start.
        assert_eq!((v.sample(&m, 0, 0, 0) * 32768.0).round() as i32, 2);
    }

    /// An Aux EffectInParameter of an older renderer (Ultra Street Fighter
    /// II's REV2, Mario Kart 8 Deluxe's REV4): six channels in place on the
    /// final mix, nothing at +0x84/+0x88, the storage size at +0x58. Read as
    /// the newer layout it has no buffer (the game's whole mix silenced).
    #[test]
    fn aux_in_the_older_layout_takes_its_storage_size() {
        let mut e = vec![0u8; 0xC0];
        e[0] = 2;
        e[2] = 1;
        for i in 0..6 {
            e[0x20 + i] = i as u8;
            e[0x38 + i] = i as u8;
        }
        e[0x50..0x54].copy_from_slice(&6u32.to_le_bytes());
        e[0x58..0x5C].copy_from_slice(&5760u32.to_le_bytes());
        for (o, v) in [(0x60, 0x1_18ee_1000u64), (0x68, 0x1_18ee_1080), (0x70, 0x1_1874_5000), (0x78, 0x1_1874_5080)] {
            e[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        let new = Aux::parse_layout(&e, false);
        assert_eq!((new.total, new.frame), (0, 0), "the newer layout finds no buffer");
        let old = Aux::parse_layout(&e, true);
        assert_eq!((old.total, old.frame, old.channels), (5760, 0, 6));
        assert_eq!((old.input, old.output), ([0, 1, 2, 3, 4, 5], [0, 1, 2, 3, 4, 5]));
        assert_eq!(old.send_info, 0x1_18ee_1000);
        // A newer title's parameter keeps its own sizes either way.
        e[0x84..0x88].copy_from_slice(&960u32.to_le_bytes());
        e[0x88..0x8C].copy_from_slice(&240u32.to_le_bytes());
        assert_eq!((Aux::parse_layout(&e, true).total, Aux::parse_layout(&e, true).frame), (960, 240));
    }

    #[test]
    fn aux_exchanges_a_frame() {
        use crate::memory::{perm, state};
        let mut m = GuestMemory::new().unwrap();
        m.map(0x20_0000, 0x10000, state::HEAP, perm::RW).unwrap();
        let a = Aux {
            enabled: true,
            channels: 2,
            mix_id: 0,
            input: [0, 1, 0, 0, 0, 0],
            output: [0, 1, 0, 0, 0, 0],
            send_info: 0x20_0000,
            send_storage: 0x20_0080,
            return_info: 0x20_8000,
            return_storage: 0x20_8080,
            total: 960,
            frame: 240,
        };
        // Nothing returned yet: the samples are sent, the send position
        // moves, no frame comes back.
        let send: Vec<i32> = (0..480).collect();
        assert!(a.process(&mut m, &send).is_none());
        assert_eq!(m.read_u32(0x20_0044).unwrap(), 480);
        assert_eq!(m.read_u32(0x20_0080 + 7 * 4).unwrap(), 7);
        // The title writes one frame (planar): left all 100, right all -100.
        for i in 0..480u64 {
            let v: i32 = if i < 240 { 100 } else { -100 };
            m.write(0x20_8080 + i * 4, &v.to_le_bytes()).unwrap();
        }
        m.write_u32(0x20_8004, 480).unwrap();
        let planar = a.process(&mut m, &send).unwrap();
        assert_eq!(m.read_u32(0x20_8040).unwrap(), 480);
        assert_eq!((planar[0], planar[240]), (100, -100));
    }

    /// A mono mix whose Aux effect (the title's panner) returns the sound
    /// on both channels of a stereo mix: what comes out follows the return,
    /// not the left-only buffer the voice was mixed into.
    #[test]
    fn aux_returns_replace_their_mix_buffers() {
        if crate::ran_alone("services::audren_engine::tests::aux_returns_replace_their_mix_buffers") {
            return;
        }
        use crate::memory::{perm, state};
        let mut m = GuestMemory::new().unwrap();
        m.map(0x20_0000, 0x10000, state::HEAP, perm::RW).unwrap();
        let mut e = Engine::new(0);
        let mix = |buffers: u32, destination: u32, matrix: &[(usize, usize)]| {
            let mut x = Box::new([[0f32; 24]; 24]);
            for &(i, j) in matrix {
                x[i][j] = 1.0;
            }
            Mix {
                volume: 1.0,
                buffers,
                destination,
                destination_splitter: 0xFFFF_FFFF,
                matrix: x,
            }
        };
        e.mixes.insert(FINAL_MIX, mix(2, 0x7FFF_FFFF, &[]));
        e.mixes.insert(1, mix(2, FINAL_MIX, &[(0, 0), (1, 1)]));
        e.aux.push(Aux {
            enabled: true,
            channels: 2,
            mix_id: 1,
            input: [0, 1, 0, 0, 0, 0],
            output: [0, 1, 0, 0, 0, 0],
            send_info: 0x20_0000,
            send_storage: 0x20_0080,
            return_info: 0x20_8000,
            return_storage: 0x20_8080,
            total: 960,
            frame: 240,
        });
        // The title's return: 1000 on both channels.
        for i in 0..480u64 {
            m.write(0x20_8080 + i * 4, &1000i32.to_le_bytes()).unwrap();
        }
        m.write_u32(0x20_8004, 480).unwrap();
        e.mem = Some(m);
        let out = crate::audio::AudioOut::unclocked(crate::audio::Sink::Capture);
        out.started.store(true, std::sync::atomic::Ordering::Relaxed);
        e.output = Some(out.clone());
        e.tick(240, 48000);
        let mut st = vec![0i16; 4];
        out.render(&mut st);
        assert_eq!((st[0], st[1]), (1000, 1000));
        // The title owes the next frame's return until it has written it
        // (the clock waits a little for an effect that answered last time).
        assert!(e.aux_behind());
        e.mem.as_mut().unwrap().write_u32(0x20_8004, 0).unwrap();
        assert!(!e.aux_behind());
        // Late for a frame: silent here (nothing was sent), not waited for again.
        e.mem.as_mut().unwrap().write_u32(0x20_8004, 480).unwrap();
        e.tick(240, 48000);
        assert!(!e.aux_behind());
    }

    #[test]
    fn half_rate_plays_half_as_fast_and_stop_flushes() {
        let mut e = Engine::new(1);
        e.update_voices(&voice_in(true, STARTED, 24000, &[(240, false), (240, false)]));
        e.tick(240, 48000);
        let mut out = vec![0u8; VOICE_OUT];
        e.voice_status(&mut out);
        assert_eq!(u64::from_le_bytes(out[0..8].try_into().unwrap()), 120);
        e.update_voices(&voice_in(false, STOPPED, 24000, &[(240, true), (240, true)]));
        e.voice_status(&mut out);
        assert_eq!(u32::from_le_bytes(out[8..12].try_into().unwrap()), 2);
        assert_eq!(u64::from_le_bytes(out[0..8].try_into().unwrap()), 0);
    }

    /// DecodingBehaviourFlags as Ryujinx has them: 1 (reset the played
    /// count at a loop) keeps the voice's rate and pitch, 2 skips them.
    #[test]
    fn decoding_flags_are_reset_at_loop_1_and_skip_rate_2() {
        for (flags, want) in [(0u16, 120u64), (1, 120), (2, 240), (3, 240)] {
            let mut e = Engine::new(1);
            let mut p = voice_in(true, STARTED, 24000, &[(480, false)]);
            p[0x15C..0x15E].copy_from_slice(&flags.to_le_bytes());
            // SrcQuality and the bytes after it are not flags.
            p[0x15E] = 0xFF;
            e.update_voices(&p);
            e.tick(240, 48000);
            let mut out = vec![0u8; VOICE_OUT];
            e.voice_status(&mut out);
            assert_eq!(u64::from_le_bytes(out[0..8].try_into().unwrap()), want, "flags {flags}");
        }
    }

    /// Mapped memory with `n` stereo PCM16 frames of `v` at 0x1000 (where
    /// `voice_in`'s buffers point).
    fn sound(n: usize, v: i16) -> GuestMemory {
        use crate::memory::{perm, state};
        let mut m = GuestMemory::new().unwrap();
        m.map(0x1000, 0x4000, state::HEAP, perm::RW).unwrap();
        let bytes: Vec<u8> = std::iter::repeat_n(v.to_le_bytes(), n * 2).flatten().collect();
        m.write(0x1000, &bytes).unwrap();
        m
    }

    /// Stopped with two buffers queued and started again, its next buffer in
    /// the next slot: it plays (it waited at slot 0, silent).
    #[test]
    fn a_stopped_voice_plays_its_next_buffer() {
        let m = sound(480, 8192);
        let taps = vec![vec![(0usize, 1.0f32)], vec![]];
        let play = |e: &mut Engine| {
            let mut out = vec![0.0f32; 240];
            e.voices[0].render(&m, &mut out, 240, 48000, &taps);
            out
        };
        let mut e = Engine::new(1);
        e.update_voices(&voice_in(true, STARTED, 48000, &[(480, false), (480, false)]));
        assert!(play(&mut e).iter().all(|s| *s == 0.25));
        e.update_voices(&voice_in(false, STOPPED, 48000, &[(480, true), (480, true)]));
        assert_eq!((e.voices[0].consumed, e.voices[0].current), (2, 2));
        e.update_voices(&voice_in(false, STARTED, 48000, &[(480, true), (480, true), (480, false)]));
        assert!(play(&mut e).iter().all(|s| *s == 0.25));
        // Stopped while its second-last buffer plays: past the ones left only.
        play(&mut e);
        play(&mut e);
        assert_eq!((e.voices[0].consumed, e.voices[0].current), (3, 3));
        e.update_voices(&voice_in(false, STOPPED, 48000, &[(480, true), (480, true), (480, true), (480, true)]));
        assert_eq!((e.voices[0].consumed, e.voices[0].current), (3, 3));
    }

    /// A voice at half the output's rate: each sample in between is half
    /// way (the nearest sample played every one twice: steps).
    #[test]
    fn a_slower_voice_is_played_between_its_samples() {
        use crate::memory::{perm, state};
        let mut m = GuestMemory::new().unwrap();
        m.map(0x1000, 0x4000, state::HEAP, perm::RW).unwrap();
        let ramp: Vec<u8> = (0..480i16).flat_map(|n| [(n * 64).to_le_bytes(), (n * 64).to_le_bytes()]).flatten().collect();
        m.write(0x1000, &ramp).unwrap();
        let taps = vec![vec![(0usize, 1.0f32)], vec![]];
        let mut e = Engine::new(1);
        e.update_voices(&voice_in(true, STARTED, 24000, &[(480, false)]));
        let mut out = vec![0.0f32; 240];
        e.voices[0].render(&m, &mut out, 240, 48000, &taps);
        // A sample late: output i is the ramp at (i - 2) / 2.
        for (i, s) in out.iter().enumerate() {
            let want = i.saturating_sub(2) as f32 * 32.0 / 32768.0;
            assert!((s - want).abs() < 1e-6, "output {i}: {s} for {want}");
        }
        assert_eq!(e.voices[0].played_samples, 120);
    }

    /// A voice's gain set anew each frame ramps over the frame from the
    /// last one (a step every 5 ms is a crackle); a new voice fades in over
    /// its first frame.
    #[test]
    fn gains_ramp_over_the_frame() {
        let m = sound(2000, 16384);
        let mut v = Engine::new(1);
        v.update_voices(&voice_in(true, STARTED, 48000, &[(2000, false)]));
        let v = &mut v.voices[0];
        let mut frame = |g: f32| {
            let t = v.ramp_taps(vec![vec![(0usize, g)], vec![]]);
            let mut out = vec![0.0f32; 240];
            assert_eq!(v.render_ramped(&m, &mut out, 240, 48000, &t), 240);
            out
        };
        let a = frame(1.0);
        assert!(a[0] < 0.01 && (a[239] - 0.5).abs() < 1e-6, "fade in {} .. {}", a[0], a[239]);
        let b = frame(0.5);
        // From where the last frame ended, down to the new gain, no step.
        assert!((b[0] - a[239]).abs() < 0.01 && (b[239] - 0.25).abs() < 1e-6, "{} {} {}", a[239], b[0], b[239]);
        assert!(b.windows(2).all(|w| w[1] <= w[0]));
    }

    /// A voice that stops mid-wave fades out instead of ending in a step.
    #[test]
    fn a_voice_cut_off_fades_out() {
        let m = sound(2000, 16384);
        let mut e = Engine::new(1);
        e.mixes.insert(FINAL_MIX, Mix { volume: 1.0, buffers: 2, destination: 0x7FFF_FFFF, destination_splitter: 0xFFFF_FFFF, matrix: Box::new([[0f32; 24]; 24]) });
        e.update_voices(&voice_in(true, STARTED, 48000, &[(2000, false)]));
        // Mixed at full gain into buffer 0 last frame, then stopped.
        let t = e.voices[0].ramp_taps(vec![vec![(0usize, 1.0)], vec![]]);
        e.voices[0].ramp_taps(vec![vec![(0usize, 1.0)], vec![]]);
        let mut out = vec![0.0f32; 480];
        e.voices[0].render_ramped(&m, &mut out, 240, 48000, &t);
        assert_eq!(e.voices[0].last_out, vec![(0, 0.5)]);
        let mut tail = std::mem::take(&mut e.voices[0].last_out);
        let mut buf = vec![0.0f32; 480];
        apply_depop(&mut tail, &mut buf, 240, 0, 48000);
        assert!((buf[0] - 0.5).abs() < 1e-6 && buf[60] < 0.05 && buf[239] < 1e-4, "{} {} {}", buf[0], buf[60], buf[239]);
        assert!(buf[240..].iter().all(|x| *x == 0.0));
    }

    /// A looping buffer plays from its start once, then its loop region.
    #[test]
    fn a_loop_plays_its_region_after_the_first_pass() {
        use crate::memory::{perm, state};
        let mut m = GuestMemory::new().unwrap();
        m.map(0x1000, 0x4000, state::HEAP, perm::RW).unwrap();
        let ramp: Vec<u8> = (0..100i16).flat_map(|n| (n * 100).to_le_bytes()).collect();
        m.write(0x1000, &ramp).unwrap();
        let mut p = voice_in(true, STARTED, 48000, &[(100, false)]);
        p[0x18] = 1;
        let w = WAVE_BUFFERS_AT;
        p[w + 0x18] = 1;
        p[w + 0x1C..w + 0x20].copy_from_slice(&(-1i32).to_le_bytes());
        p[w + 0x30..w + 0x34].copy_from_slice(&60u32.to_le_bytes());
        p[w + 0x34..w + 0x38].copy_from_slice(&100u32.to_le_bytes());
        let mut e = Engine::new(1);
        e.update_voices(&p);
        let mut out = vec![0.0f32; 200];
        e.voices[0].render(&m, &mut out, 200, 48000, &[vec![(0usize, 1.0f32)]]);
        let got: Vec<i32> = out.iter().map(|x| (x * 32768.0 / 100.0).round() as i32).collect();
        let want: Vec<i32> = (0..100).chain(60..100).chain(60..100).chain(60..80).collect();
        assert_eq!(got, want);
    }

    /// A voice played at twice the output's rate: a tone above the output's
    /// Nyquist frequency is filtered out (straight lines folded it back
    /// down loud), and one below it passes at its level.
    #[test]
    fn band_limited_pitch_up_does_not_fold_back() {
        use crate::memory::{perm, state};
        let level = |hz: f64, on: bool| -> (f32, f32) {
            let mut m = GuestMemory::new().unwrap();
            m.map(0x1000, 0x40000, state::HEAP, perm::RW).unwrap();
            let n = 24000;
            let tone: Vec<u8> = (0..n).flat_map(|i| ((((i as f64) * hz / 96000.0 * std::f64::consts::TAU).sin() * 16000.0) as i16).to_le_bytes()).collect();
            // Two channels' worth of room; the voice is mono.
            m.write(0x1000, &tone).unwrap();
            set_band_limited(on);
            let mut e = Engine::new(1);
            let mut p = voice_in(true, STARTED, 96000, &[(n as u32, false)]);
            p[0x18] = 1;
            e.update_voices(&p);
            let taps = vec![vec![(0usize, 1.0f32)]];
            let mut out = vec![0.0f32; 4800];
            e.voices[0].render(&m, &mut out, 4800, 48000, &taps);
            set_band_limited(false);
            let tail = &out[200..];
            let peak = tail.iter().fold(0f32, |a, x| a.max(x.abs()));
            (peak, 16000.0 / 32768.0)
        };
        let (fold_lin, full) = level(30000.0, false);
        let (fold_bl, _) = level(30000.0, true);
        let (pass_bl, _) = level(1000.0, true);
        assert!(fold_lin > 0.2 * full, "linear folds back {fold_lin}");
        assert!(fold_bl < 0.02 * full, "band-limited folds back {fold_bl}");
        assert!((pass_bl / full - 1.0).abs() < 0.03, "band-limited passes {pass_bl} of {full}");
    }

    /// The played count is in the voice's own samples, mixed or not.
    #[test]
    fn played_samples_are_the_voices_own() {
        let m = sound(4000, 1);
        let taps = vec![vec![(0usize, 1.0f32)], vec![]];
        for (rate, want) in [(32000, 3200u64), (44100, 4410), (48000, 4800), (96000, 9600)] {
            // 100 ms in 5 ms frames, over buffers of 2000 samples.
            let mut mixed = Engine::new(1);
            let mut silent = Engine::new(1);
            let long: &[(u32, bool)] = &[(2000, false), (2000, false), (2000, false), (4000, false)];
            mixed.update_voices(&voice_in(true, STARTED, rate, long));
            silent.update_voices(&voice_in(true, STARTED, rate, long));
            for _ in 0..20 {
                mixed.voices[0].render(&m, &mut vec![0.0f32; 240], 240, 48000, &taps);
                silent.voices[0].advance(240, 48000, |_| {});
            }
            for (how, v) in [("mixed", &mixed.voices[0]), ("silent", &silent.voices[0])] {
                assert!(v.played_samples.abs_diff(want) <= 3, "{how} at {rate} Hz: {} samples", v.played_samples);
            }
        }
    }
}
