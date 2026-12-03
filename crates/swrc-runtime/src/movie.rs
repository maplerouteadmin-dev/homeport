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

use crate::hle::{GuestCall, Hle};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const CTORS: [&str; 2] = [
    "_ZN5movie7DecoderC1ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeEi",
    "_ZN5movie7DecoderC2ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeEi",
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
const AUDIO_OUTPUTS: usize = 8;
const INPUT_CAPACITY: u64 = 4 << 20;

const VP8: u32 = 2;
const VP9: u32 = 3;
const VORBIS: u32 = 5;

#[derive(Default)]
struct Frame {
    /// An NV12 picture or s16 PCM.
    data: Vec<u8>,
    pts: i64,
    flags: u32,
}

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
    inputs: [u64; INPUTS],
    /// Guest memory for out-parameters of calls into the SDK.
    scratch: u64,
    free_inputs: VecDeque<i32>,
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
    vpx: Option<swrc_vpx::Decoder>,
    vorbis: Option<Vorbis>,
}

impl Dec {
    fn audio(&self) -> bool {
        self.kind == VORBIS
    }
    fn max_outputs(&self) -> usize {
        if self.audio() { AUDIO_OUTPUTS } else { VIDEO_OUTPUTS }
    }
    /// Microseconds of playback by the wall clock, from the first picture.
    fn elapsed_us(&self) -> Option<i64> {
        self.play_start.map(|t| self.first_pts + t.elapsed().as_micros() as i64)
    }
    fn reset_outputs(&mut self) {
        self.free_inputs = (0..INPUTS as i32).collect();
        self.free_outputs = (0..self.max_outputs() as i32).collect();
    }
}

type Shared = Arc<Mutex<Dec>>;

fn decoders() -> &'static Mutex<HashMap<u64, Shared>> {
    static D: OnceLock<Mutex<HashMap<u64, Shared>>> = OnceLock::new();
    D.get_or_init(Default::default)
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
    let ev = c.r64(events + 8 * which);
    if trace() {
        eprintln!("[movie] signal {which} (event {ev:x})");
    }
    if ev != 0 {
        let f = sym(c, "_ZN2nn2os11SignalEventEPNS0_9EventTypeE");
        c.call(f, &[ev]);
    }
}

// ---- decoding ----

/// One compressed frame in, zero or more frames out (onto `d.decoded`).
fn decode(d: &mut Dec, data: &[u8], pts: i64, flags: u32) {
    let push = |d: &mut Dec, f: Frame| {
        if !d.audio() && d.current.data.is_empty() && !f.data.is_empty() {
            d.current = Frame {
                data: f.data.clone(),
                pts: f.pts,
                flags: f.flags,
            };
        }
        d.decoded.push_back(f);
    };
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
                push(d, Frame { data: out, pts, flags: 0 });
                d.frames += 1;
            }
        }
    } else if let Some(vpx) = d.vpx.as_mut() {
        if !data.is_empty() {
            if let Err(e) = vpx.decode(data) {
                static WARNED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                if WARNED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 8 {
                    eprintln!("[movie] frame at {pts} us: {e}");
                }
            }
            let mut pictures = Vec::new();
            while let Some(f) = vpx.next_frame() {
                pictures.push((f.width as i32 & !1, f.height as i32 & !1, f.to_nv12()));
            }
            for (w, h, nv12) in pictures {
                if d.width == 0 {
                    (d.width, d.height) = (w, h);
                }
                push(d, Frame { data: nv12, pts, flags: 0 });
                d.frames += 1;
            }
        }
    } else if !data.is_empty() && d.width > 0 {
        // No decoder: black pictures, so the movie still runs its course.
        let (w, h) = (d.width as usize, d.height as usize);
        let mut nv12 = vec![16u8; w * h * 3 / 2];
        nv12[w * h..].fill(128);
        push(d, Frame { data: nv12, pts, flags: 0 });
        d.frames += 1;
    }
    if flags & FLAG_EOS != 0 && d.decoded.back().is_none_or(|f| f.flags & FLAG_EOS == 0) {
        push(
            d,
            Frame {
                data: Vec::new(),
                pts,
                flags: FLAG_EOS,
            },
        );
        if !d.audio() {
            eprintln!("[movie] end of stream after {} frames", d.frames);
        }
    }
}

// ---- the vtable ----

fn destroy(c: &mut GuestCall) {
    let me = c.arg(0);
    if let Some(d) = decoders().lock().unwrap().remove(&me) {
        let inputs = d.lock().unwrap().inputs;
        if inputs[0] != 0 {
            INPUT_POOL.lock().unwrap().push(inputs);
        }
    }
    c.w64(me, 0);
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
    let data = sym(c, "_ZNK5movie6Buffer4DataEv");
    let size = sym(c, "_ZNK5movie6Buffer4SizeEv");
    c.w64(scratch, 0);
    let kk = key(c, k);
    if md == 0 || c.call(find, &[md, kk, scratch]) & 1 == 0 {
        return Vec::new();
    }
    let buf = c.r64(scratch);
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

fn configure(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    let (audio, scratch) = {
        let g = d.lock().unwrap();
        (g.audio(), g.scratch)
    };
    let md = c.arg(1);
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
    let mut g = d.lock().unwrap();
    (g.width, g.height) = (w & !1, h & !1);
    let codec = if g.kind == VP8 { swrc_vpx::Codec::Vp8 } else { swrc_vpx::Codec::Vp9 };
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 8)) as u32;
    g.vpx = swrc_vpx::Decoder::new(codec, threads);
    eprintln!(
        "[movie] configure {w}x{h}, output format {}: {codec:?} decoder {} (libvpx {}, {threads} threads)",
        g.out_format,
        if g.vpx.is_some() { "ready" } else { "failed" },
        swrc_vpx::version()
    );
    c.ret(OK);
}

fn register_client_events(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    if c.arg(1) == 0 {
        return c.ret(INVALID);
    }
    d.lock().unwrap().events = c.arg(1);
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
    let (km, kv) = (key(c, "mime"), key(c, if kind == VP8 { "video/x-vnd.on2.vp8" } else { "video/x-vnd.on2.vp9" }));
    c.call(setstr, &[md, km, kv]);
    set(c, "width", w);
    set(c, "height", h);
    set(c, "stride", w);
    set(c, "slice-height", h);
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
    let set_data = sym(c, "_ZN5movie6Buffer18SetDataAndCapacityEPvm");
    let set_range = sym(c, "_ZN5movie6Buffer8SetRangeEii");
    c.call(set_data, &[buf, at, INPUT_CAPACITY]);
    c.call(set_range, &[buf, 0, 0]);
    c.ret(OK);
}

/// (int index, int offset, int size, int64 presentation time (us), u32 flags)
fn send_input_buffer_for_decode(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    let (i, offset, size) = (c.arg(1) as i32, c.arg(2) as i32, c.arg(3) as i32);
    let (pts, flags) = (c.arg(4) as i64, c.arg(5) as u32);
    if i < 0 || i as usize >= INPUTS || offset < 0 || size < 0 || offset as u64 + size as u64 > INPUT_CAPACITY {
        return c.ret(INVALID);
    }
    // Gentle backpressure on the demuxer while playing: the decoded queue
    // stays bounded, and Skip never blocks.
    for _ in 0..16 {
        {
            let g = d.lock().unwrap();
            if !g.started || g.eos {
                break;
            }
            if g.audio() {
                if g.released == 0 || g.decoded.len() < 24 {
                    break;
                }
            } else {
                let playing = g.play_start.is_some() && g.last_copy.is_some_and(|t| t.elapsed() < Duration::from_millis(60));
                if !playing || g.decoded.len() < 12 {
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let at = d.lock().unwrap().inputs[i as usize];
    let data = c.read(at + offset as u64, size as usize);
    let (format_changed, output, input_back, events) = {
        let mut g = d.lock().unwrap();
        if !g.started {
            return c.ret(OK);
        }
        let before = g.decoded.len();
        decode(&mut g, &data, pts, flags);
        if g.sent.is_multiple_of(300) {
            eprintln!(
                "[movie] {} input {}: {size} bytes at {pts} us, flags {flags:#x}; {} frames decoded, {} waiting",
                if g.audio() { "audio" } else { "video" },
                g.sent,
                g.frames,
                g.decoded.len()
            );
        }
        g.sent += 1;
        let grew = g.decoded.len() > before;
        let output = grew && !g.free_outputs.is_empty() && !g.eos_sent;
        let mut format_changed = false;
        if grew && !g.format_sent && (g.width != 0 || g.channels != 0) {
            g.format_sent = true;
            format_changed = true;
        }
        if flags & FLAG_EOS != 0 {
            g.eos = true;
        }
        g.free_inputs.push_back(i);
        (format_changed, output, g.started && !g.eos, g.events)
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
    let mut g = d.lock().unwrap();
    if !g.started || g.free_outputs.is_empty() || g.eos_sent {
        return c.ret(NO_OUTPUT_BUFFER);
    }
    let (idx, pts, flags, remaining);
    if g.audio() {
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
            c.w32(pi, i as u32);
            c.w64(pp, p as u64);
            c.w32(pf, FLAG_EOS);
            c.w32(pr, 0);
            return c.ret(OK);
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
            },
        );
    }
    g.acquired += 1;
    drop(g);
    c.w32(pi, idx as u32);
    c.w64(pp, pts as u64);
    c.w32(pf, flags);
    c.w32(pr, remaining);
    c.ret(OK);
}

/// (int index, Buffer* out): the frame copied into the title's buffer.
fn get_output_buffer(c: &mut GuestCall) {
    let Some(d) = of(c) else { return c.ret(INVALID) };
    let (i, buf) = (c.arg(1) as i32, c.arg(2));
    if buf == 0 {
        return c.ret(INVALID);
    }
    let base = sym(c, "_ZNK5movie6Buffer4BaseEv");
    let capacity = sym(c, "_ZNK5movie6Buffer8CapacityEv");
    let set_range = sym(c, "_ZN5movie6Buffer8SetRangeEii");
    let dst = c.call(base, &[buf]);
    let cap = c.call(capacity, &[buf]) as usize;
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
            if g.play_start.is_none() {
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
            g.current.data.clone()
        };
        let n = if cap > 0 { data.len().min(cap) } else { data.len() };
        if g.copied.is_multiple_of(300) {
            eprintln!(
                "[movie] {} frame {} -> buffer {dst:x} (capacity {cap}, {n} of {} bytes); {} sent, {} decoded, {} acquired, {} released",
                if g.audio() { "audio" } else { "video" },
                g.copied,
                data.len(),
                g.sent,
                g.frames,
                g.acquired,
                g.released
            );
        }
        g.copied += 1;
        let mut data = data;
        data.truncate(n);
        data
    };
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
        let avail = if g.audio() {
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
    // Offset to top and typeinfo (none: the title uses no RTTI on it).
    let mut bytes = vec![0u8; 16];
    for a in addrs {
        bytes.extend_from_slice(&a.to_le_bytes());
    }
    c.write(at, &bytes);
    *g = at + 16;
    *g
}

/// Decoder(DecoderType, DecoderOutputFormat, DecoderMode, int priority).
fn construct(c: &mut GuestCall) {
    let (me, kind, format) = (c.arg(0), c.arg(1) as u32, c.arg(2) as u32);
    if !matches!(kind, VP8 | VP9 | VORBIS) {
        eprintln!("[movie] decoder type {kind}: the SDK's own");
        return c.decline();
    }
    if kind != VORBIS && format != 4 {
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
        ..Default::default()
    };
    c.w64(me, vt);
    c.w64(me + 8, 0);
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
    if let Some(list) = crate::envs::var("SWRC_OBSERVE") {
        for name in list.split(',').map(str::trim).filter(|n| !n.is_empty()) {
            h.register_guest(name, observe);
        }
    }
}
