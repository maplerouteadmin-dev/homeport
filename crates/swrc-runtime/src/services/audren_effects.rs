// 0.7071 is the value the Switch and Ryujinx use, not exactly 1/sqrt(2): keep it.
#![allow(clippy::approx_constant)]
//! The audio renderer's own effects besides Aux, run on the mix buffers as
//! the console's DSP runs them: BufferMixer (effect type 1), Delay (3),
//! Reverb (4) and I3dl2Reverb (5). Ultra Street Fighter II puts I3dl2
//! reverbs and buffer mixers on its sub-mixes; without them its sound was
//! dry.
//!
//! Ported from Ryujinx's Audio.Renderer (MIT License, Copyright (c) Ryujinx
//! Team and Contributors): Dsp/Command/{Reverb3d,Reverb,Delay,Mix}Command.cs,
//! Dsp/State/{Reverb3d,Reverb,Delay}State.cs, Dsp/Effect/{DelayLine,
//! DelayLineReverb3d,DecayDelay,IDelayLine}.cs, Server/CommandGenerator.cs
//! (GenerateBufferMixerEffect) and DataSourceHelper.cs (5.1 channel order).
//! Nintendo's DSP works in fixed point with lookup tables; like Ryujinx,
//! this uses floats with the same ranges.
//!
//! Each effect's parameters follow the 0x20-byte EffectInParameter header
//! (type +0, is new +1, enabled +2, mix +4, work buffer +8/+0x10,
//! processing order +0x18). The layouts are the same in every renderer
//! revision: only Aux's grew (audren_engine.rs).

pub const BUFFER_MIXER: u8 = 1;
pub const DELAY: u8 = 3;
pub const REVERB: u8 = 4;
pub const I3DL2_REVERB: u8 = 5;

/// Whether this module runs effects of `kind`.
pub fn handles(kind: u8) -> bool {
    matches!(kind, BUFFER_MIXER | DELAY | REVERB | I3DL2_REVERB)
}

fn r8(b: &[u8], o: usize) -> u8 {
    b.get(o).copied().unwrap_or(0)
}
fn r16(b: &[u8], o: usize) -> u16 {
    b.get(o..o + 2).map_or(0, |x| u16::from_le_bytes(x.try_into().unwrap()))
}
fn r32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map_or(0, |x| u32::from_le_bytes(x.try_into().unwrap()))
}
fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_bits(r32(b, o))
}

/// Ryujinx FloatingPointHelper.Pow10: the ranges of Nintendo's table.
fn pow10(x: f32) -> f32 {
    if x >= 0.0 {
        1.0
    } else if x <= -5.3 {
        0.0
    } else {
        10f32.powf(x)
    }
}
fn cos_deg(x: f32) -> f32 {
    x.to_radians().cos()
}
fn sin_deg(x: f32) -> f32 {
    x.to_radians().sin()
}
/// IDelayLine.GetSampleCount: `ms` at `per_ms` samples a millisecond
/// (MathF.Round: halves to even).
fn sample_count(per_ms: u32, ms: f32) -> u32 {
    let v = (per_ms as f32 * ms).round_ties_even();
    if v.is_finite() && v > 0.0 { (v as u32).min(1 << 20) } else { 0 }
}
/// IDelayLine.Tap: `back` samples before `at` in a ring of `len`.
fn tap(buf: &[f32], at: u32, back: i64, len: u32) -> f32 {
    if len == 0 {
        return 0.0;
    }
    let i = (at as i64 - back).rem_euclid(len as i64) as usize;
    buf.get(i).copied().unwrap_or(0.0)
}

fn valid_channels(n: usize) -> bool {
    matches!(n, 1 | 2 | 4 | 6)
}

trait Line {
    fn read(&self) -> f32;
    fn update(&mut self, v: f32) -> f32;
}

/// Dsp/Effect/DelayLineReverb3d.cs (DelayLine3d).
struct Line3d {
    buf: Vec<f32>,
    per_ms: u32,
    cur: u32,
    last: u32,
    count: u32,
    max: u32,
}

impl Line3d {
    fn new(per_ms: u32, max_ms: f32) -> Line3d {
        let max = sample_count(per_ms, max_ms);
        let mut l = Line3d { buf: vec![0.0; max as usize + 1], per_ms, cur: 0, last: 0, count: 0, max };
        l.set_delay(max_ms);
        l
    }
    fn set_delay(&mut self, ms: f32) {
        let target = sample_count(self.per_ms, ms);
        if self.max >= target {
            self.count = target;
            self.last = (self.cur + target) % (self.max + 1);
        }
    }
    fn tap_unsafe(&self, index: u32, offset: i64) -> f32 {
        tap(&self.buf, self.last, index as i64 + offset, self.max + 1)
    }
}

impl Line for Line3d {
    fn read(&self) -> f32 {
        self.buf.get(self.cur as usize).copied().unwrap_or(0.0)
    }
    fn update(&mut self, v: f32) -> f32 {
        if let Some(x) = self.buf.get_mut(self.last as usize) {
            *x = v;
        }
        // (Ryujinx wraps both at `max` in a ring of `max + 1`: its last
        // slot keeps the first sample written for good, and taps that land
        // on it repeat it. Here the ring is `max + 1` throughout.)
        self.last += 1;
        let out = self.read();
        self.cur += 1;
        if self.cur > self.max {
            self.cur = 0;
        }
        if self.last > self.max {
            self.last = 0;
        }
        out
    }
}

/// Dsp/Effect/DelayLine.cs.
struct Plain {
    buf: Vec<f32>,
    per_ms: u32,
    cur: u32,
    count: u32,
    max: u32,
}

impl Plain {
    fn new(per_ms: u32, max_ms: f32) -> Plain {
        let max = sample_count(per_ms, max_ms);
        let mut l = Plain { buf: vec![0.0; max as usize + 1], per_ms, cur: 0, count: 0, max };
        l.set_delay(max_ms);
        l
    }
    fn set_delay(&mut self, ms: f32) {
        self.count = self.max.min(sample_count(self.per_ms, ms));
        self.cur = 0;
    }
    fn tap_unsafe(&self, index: u32, offset: i64) -> f32 {
        tap(&self.buf, self.cur, index as i64 + offset, self.count)
    }
    fn tap(&self, index: u32) -> f32 {
        self.tap_unsafe(index.min(self.count.saturating_sub(1)), -1)
    }
}

impl Line for Plain {
    fn read(&self) -> f32 {
        self.buf.get(self.cur as usize).copied().unwrap_or(0.0)
    }
    fn update(&mut self, v: f32) -> f32 {
        let out = self.read();
        if let Some(x) = self.buf.get_mut(self.cur as usize) {
            *x = v;
        }
        // (Ryujinx wraps at `count - 1` but taps a ring of `count`: the
        // last slot was never written again. Here the ring is `count`.)
        self.cur += 1;
        if self.cur >= self.count {
            self.cur = 0;
        }
        out
    }
}

/// Dsp/Effect/DecayDelay.cs: an all-pass around a delay line.
struct Decay<L: Line> {
    line: L,
    rate: f32,
}

impl<L: Line> Decay<L> {
    fn update(&mut self, v: f32) -> f32 {
        let d = self.line.read();
        let p = v - self.rate * d;
        self.line.update(p) + p * self.rate
    }
}

/// I3dl2ReverbParameter (Reverb3dParameter), from the effect's +0x20.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct I3dl2Params {
    pub input: [u8; 6],
    pub output: [u8; 6],
    pub channels_max: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub room_hf: f32,
    pub hf_reference: f32,
    pub decay_time: f32,
    pub hf_decay_ratio: f32,
    pub room_gain: f32,
    pub reflections_gain: f32,
    pub reverb_gain: f32,
    pub diffusion: f32,
    pub reflection_delay: f32,
    pub reverb_delay: f32,
    pub density: f32,
    pub dry_gain: f32,
}

impl I3dl2Params {
    pub fn parse(p: &[u8]) -> I3dl2Params {
        I3dl2Params {
            input: std::array::from_fn(|i| r8(p, i)),
            output: std::array::from_fn(|i| r8(p, 6 + i)),
            channels_max: r16(p, 0x0C),
            channels: r16(p, 0x0E),
            sample_rate: r32(p, 0x14),
            room_hf: f32_at(p, 0x18),
            hf_reference: f32_at(p, 0x1C),
            decay_time: f32_at(p, 0x20),
            hf_decay_ratio: f32_at(p, 0x24),
            room_gain: f32_at(p, 0x28),
            reflections_gain: f32_at(p, 0x2C),
            reverb_gain: f32_at(p, 0x30),
            diffusion: f32_at(p, 0x34),
            reflection_delay: f32_at(p, 0x38),
            reverb_delay: f32_at(p, 0x3C),
            density: f32_at(p, 0x40),
            dry_gain: f32_at(p, 0x44),
        }
    }
}

const FDN_MIN_3D: [f32; 4] = [5.0, 6.0, 13.0, 14.0];
const FDN_MAX_3D: [f32; 4] = [45.704, 82.782, 149.94, 271.58];
const DECAY_MAX_3D_1: [f32; 4] = [17.0, 13.0, 9.0, 7.0];
const DECAY_MAX_3D_2: [f32; 4] = [19.0, 11.0, 10.0, 6.0];
const EARLY_TIMES_3D: [f32; 20] = [
    0.017136, 0.059154, 0.16173, 0.39019, 0.42526, 0.45541, 0.68974, 0.74591, 0.83384, 0.8595, 0.0, 0.075024, 0.16879, 0.2999,
    0.33744, 0.3719, 0.59901, 0.71674, 0.81786, 0.85166,
];
const EARLY_GAIN_3D: [f32; 20] = [
    0.67096, 0.61027, 1.0, 0.35680, 0.68361, 0.65978, 0.51939, 0.24712, 0.45945, 0.45021, 0.64196, 0.54879, 0.92925, 0.38270,
    0.72867, 0.69794, 0.5464, 0.24563, 0.45214, 0.44042,
];

/// Dsp/State/Reverb3dState.cs.
struct I3dl2State {
    fdn: [Line3d; 4],
    decay1: [Decay<Line3d>; 4],
    decay2: [Decay<Line3d>; 4],
    pre_delay: Line3d,
    front_center: Line3d,
    dry_gain: f32,
    early_delay: [u32; 20],
    prev_pre_delay_value: f32,
    prev_pre_delay_gain: f32,
    target_pre_delay_gain: f32,
    early_reflections_gain: f32,
    late_reverb_gain: f32,
    reflection_delay: u32,
    direct_fdn_gain: [f32; 4],
    current_fdn_gain: [f32; 4],
    current_output_gain: [f32; 4],
    prev_feedback: [f32; 4],
}

impl I3dl2State {
    fn new(p: &I3dl2Params) -> I3dl2State {
        let k = p.sample_rate / 1000;
        let mut s = I3dl2State {
            fdn: std::array::from_fn(|i| Line3d::new(k, FDN_MAX_3D[i])),
            decay1: std::array::from_fn(|i| Decay { line: Line3d::new(k, DECAY_MAX_3D_1[i]), rate: 0.0 }),
            decay2: std::array::from_fn(|i| Decay { line: Line3d::new(k, DECAY_MAX_3D_2[i]), rate: 0.0 }),
            pre_delay: Line3d::new(k, 400.0),
            front_center: Line3d::new(k, 5.0),
            dry_gain: 0.0,
            early_delay: [0; 20],
            prev_pre_delay_value: 0.0,
            prev_pre_delay_gain: 0.0,
            target_pre_delay_gain: 0.0,
            early_reflections_gain: 0.0,
            late_reverb_gain: 0.0,
            reflection_delay: 0,
            direct_fdn_gain: [0.0; 4],
            current_fdn_gain: [0.0; 4],
            current_output_gain: [0.0; 4],
            prev_feedback: [0.0; 4],
        };
        s.update(p);
        s
    }

    fn update(&mut self, p: &I3dl2Params) {
        let k = p.sample_rate / 1000;
        let rate = p.sample_rate as f32;
        self.dry_gain = p.dry_gain;
        self.prev_feedback = [0.0; 4];
        self.prev_pre_delay_value = 0.0;
        self.early_reflections_gain = pow10((p.room_gain + p.reflections_gain).min(5000.0) / 2000.0);
        self.late_reverb_gain = pow10((p.room_gain + p.reverb_gain).min(5000.0) / 2000.0);
        let hf_room = pow10(p.room_hf / 2000.0);
        if hf_room < 1.0 {
            let a = 1.0 - hf_room;
            let b = 2.0 - 2.0 * hf_room * cos_deg(256.0 * p.hf_reference / rate);
            let c = (b * b - 4.0 * (1.0 - hf_room) * (1.0 - hf_room)).sqrt();
            self.prev_pre_delay_gain = (b - c) / (2.0 * a);
            self.target_pre_delay_gain = 1.0 - self.prev_pre_delay_gain;
        } else {
            self.prev_pre_delay_gain = 0.0;
            self.target_pre_delay_gain = 1.0;
        }
        self.reflection_delay = sample_count(k, 1000.0 * (p.reflection_delay + p.reverb_delay)).min(self.pre_delay.max);
        let echo = 0.6 * p.diffusion * 0.01;
        for i in 0..4 {
            self.fdn[i].set_delay(FDN_MIN_3D[i] + p.density / 100.0 * (FDN_MAX_3D[i] - FDN_MIN_3D[i]));
            let n = self.fdn[i].count + self.decay1[i].line.count + self.decay2[i].line.count;
            let a = (-60.0 * n as f32) / (p.decay_time * rate);
            let b = a / p.hf_decay_ratio;
            let c = cos_deg(64.0 * p.hf_reference / rate) / sin_deg(64.0 * p.hf_reference / rate);
            let d = pow10((b - a) / 40.0);
            let e = pow10((b + a) / 40.0) * 0.7071;
            self.direct_fdn_gain[i] = e * (d * c + 1.0) / (c + d);
            self.current_fdn_gain[i] = e * (1.0 - d * c) / (c + d);
            self.current_output_gain[i] = (c - d) / (c + d);
            self.decay1[i].rate = echo;
            self.decay2[i].rate = echo * -0.9;
        }
        for (i, t) in self.early_delay.iter_mut().enumerate() {
            *t = sample_count(k, p.reflection_delay * 1000.0 + EARLY_TIMES_3D[i] * 1000.0 * (p.reverb_delay * 0.9998 + 0.02)).min(self.pre_delay.max);
        }
    }

    /// Reverb3dCommand.ProcessReverb3dGeneric, one sample: `input` per
    /// channel (legacy 5.1 order: FL FR RL RR FC LFE), into `out`.
    fn sample(&mut self, channels: usize, input: &[f32; 6], out: &mut [f32; 6]) {
        const OUT_MONO: [usize; 20] = [0; 20];
        const OUT_STEREO: [usize; 20] = [0, 0, 0, 1, 1, 1, 1, 0, 0, 0, 1, 1, 1, 0, 0, 0, 0, 1, 1, 1];
        const OUT_QUAD: [usize; 20] = [0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 0, 0, 0, 0, 3, 3, 3];
        // Ryujinx's surround tables: 40 taps over the 20 early lines, the
        // output looked up by early line (the first 20 entries).
        const OUT_SURROUND: [usize; 20] = [4, 5, 0, 5, 0, 5, 1, 5, 1, 5, 1, 5, 1, 5, 2, 5, 2, 5, 2, 5];
        const EARLY_SURROUND: [usize; 40] = [
            0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13, 14, 14, 15, 15, 16, 16, 17, 17,
            18, 18, 19, 19,
        ];
        const EARLY_ALL: [usize; 20] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19];
        let (out_early, early_lines, feedback_out): (&[usize; 20], &[usize], &[i32]) = match channels {
            1 => (&OUT_MONO, &EARLY_ALL, &[0]),
            2 => (&OUT_STEREO, &EARLY_ALL, &[0, 1]),
            4 => (&OUT_QUAD, &EARLY_ALL, &[0, 1, 2, 3]),
            _ => (&OUT_SURROUND, &EARLY_SURROUND, &[0, 1, 2, 3, -1, 3]),
        };
        let mut values = [0f32; 6];
        let tap_out = self.pre_delay.tap_unsafe(self.reflection_delay, 1);
        for &e in early_lines {
            values[out_early[e]] += self.pre_delay.tap_unsafe(self.early_delay[e], 1) * EARLY_GAIN_3D[e];
        }
        let target: f32 = input[..channels].iter().sum();
        for v in values.iter_mut().take(channels) {
            *v *= self.early_reflections_gain;
        }
        self.prev_pre_delay_value = target * self.target_pre_delay_gain + self.prev_pre_delay_value * self.prev_pre_delay_gain;
        self.pre_delay.update(self.prev_pre_delay_value);
        let mut fo = [0f32; 4];
        for (i, o) in fo.iter_mut().enumerate() {
            let v = self.fdn[i].read();
            let x = v * self.direct_fdn_gain[i] + self.prev_feedback[i];
            self.prev_feedback[i] = v * self.current_fdn_gain[i] + x * self.current_output_gain[i];
            *o = x;
        }
        let fb = [fo[2] + fo[1], -fo[0] - fo[3], fo[0] - fo[3], fo[1] - fo[2]];
        let mut late = [0f32; 4];
        for i in 0..4 {
            let t = self.decay1[i].update(tap_out * self.late_reverb_gain + fb[i]);
            late[i] = self.decay2[i].update(t);
            self.fdn[i].update(late[i]);
        }
        for (c, &f) in feedback_out.iter().enumerate() {
            if f >= 0 {
                out[c] = values[c] + late[f as usize] + input[c] * self.dry_gain;
            }
        }
        if channels == 1 {
            out[0] += late[1];
        }
        if channels == 6 {
            out[4] += values[4] + self.front_center.update((late[2] - late[3]) * 0.5) + input[4] * self.dry_gain;
        }
    }
}

/// ReverbParameter, from the effect's +0x20 (gains and times in Q14).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReverbParams {
    pub input: [u8; 6],
    pub output: [u8; 6],
    pub channels_max: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub early_mode: u32,
    pub early_gain: u32,
    pub pre_delay: u32,
    pub late_mode: u32,
    pub late_gain: u32,
    pub decay_time: u32,
    pub hf_decay_ratio: u32,
    pub coloration: u32,
    pub reverb_gain: u32,
    pub out_gain: u32,
    pub dry_gain: u32,
}

impl ReverbParams {
    pub fn parse(p: &[u8]) -> ReverbParams {
        ReverbParams {
            input: std::array::from_fn(|i| r8(p, i)),
            output: std::array::from_fn(|i| r8(p, 6 + i)),
            channels_max: r16(p, 0x0C),
            channels: r16(p, 0x0E),
            sample_rate: r32(p, 0x10),
            early_mode: r32(p, 0x14),
            early_gain: r32(p, 0x18),
            pre_delay: r32(p, 0x1C),
            late_mode: r32(p, 0x20),
            late_gain: r32(p, 0x24),
            decay_time: r32(p, 0x28),
            hf_decay_ratio: r32(p, 0x2C),
            coloration: r32(p, 0x30),
            reverb_gain: r32(p, 0x34),
            out_gain: r32(p, 0x38),
            dry_gain: r32(p, 0x3C),
        }
    }
    /// Samples a millisecond: the rate is Q14 kHz (Ryujinx
    /// `(uint)ToFloat(SampleRate, 14)`).
    fn per_ms(&self) -> u32 {
        q14(self.sample_rate).max(0.0) as u32
    }
}

fn q14(v: u32) -> f32 {
    v as i32 as f32 / 16384.0
}

const FDN_TIMES: [[f32; 4]; 5] = [
    [53.953247, 79.192566, 116.238770, 130.615295],
    [53.953247, 79.192566, 116.238770, 170.615295],
    [5.0, 10.0, 5.0, 10.0],
    [47.03, 71.0, 103.0, 170.0],
    [53.953247, 79.192566, 116.238770, 170.615295],
];
const DECAY_TIMES: [[f32; 4]; 5] = [[7.0, 9.0, 13.0, 17.0], [7.0, 9.0, 13.0, 17.0], [1.0, 1.0, 1.0, 1.0], [7.0, 7.0, 13.0, 9.0], [7.0, 9.0, 13.0, 17.0]];
const EARLY_TIMES: [[f32; 10]; 5] = [
    [0.0, 3.5, 2.8, 3.9, 2.7, 13.4, 7.9, 8.4, 9.9, 12.0],
    [0.0, 11.8, 5.5, 11.2, 10.4, 38.1, 22.2, 29.6, 21.2, 24.8],
    [0.0, 41.5, 20.5, 41.3, 0.0, 29.5, 33.8, 45.2, 46.8, 0.0],
    [33.1, 43.3, 22.8, 37.9, 14.9, 35.3, 17.9, 34.2, 0.0, 43.3],
    [0.0; 10],
];
const EARLY_GAINS: [[f32; 10]; 5] = [
    [0.70, 0.68, 0.70, 0.68, 0.70, 0.68, 0.70, 0.68, 0.68, 0.68],
    [0.70, 0.68, 0.70, 0.68, 0.70, 0.68, 0.68, 0.68, 0.68, 0.68],
    [0.50, 0.70, 0.70, 0.68, 0.50, 0.68, 0.68, 0.70, 0.68, 0.00],
    [0.93, 0.92, 0.87, 0.86, 0.94, 0.81, 0.80, 0.77, 0.76, 0.65],
    [0.0; 10],
];
const PRE_DELAY_TIMES: [f32; 5] = [12.5, 40.0, 50.0, 50.0, 0.0];

/// Dsp/State/ReverbState.cs.
struct ReverbState {
    fdn: [Plain; 4],
    decay: [Decay<Plain>; 4],
    pre_delay: Plain,
    front_center: Plain,
    early_delay: [u32; 10],
    early_gain: [f32; 10],
    pre_delay_time: u32,
    hf_direct: [f32; 4],
    hf_previous: [f32; 4],
    prev_feedback: [f32; 4],
}

impl ReverbState {
    fn new(p: &ReverbParams, long_pre_delay: bool) -> ReverbState {
        let k = p.per_ms();
        let mut s = ReverbState {
            fdn: std::array::from_fn(|i| Plain::new(k, FDN_TIMES[4][i])),
            decay: std::array::from_fn(|i| Decay { line: Plain::new(k, DECAY_TIMES[4][i]), rate: 0.0 }),
            pre_delay: Plain::new(k, if long_pre_delay { 350.0 } else { 150.0 }),
            front_center: Plain::new(k, 5.0),
            early_delay: [0; 10],
            early_gain: [0.0; 10],
            pre_delay_time: 0,
            hf_direct: [0.0; 4],
            hf_previous: [0.0; 4],
            prev_feedback: [0.0; 4],
        };
        s.update(p);
        s
    }

    fn update(&mut self, p: &ReverbParams) {
        let k = p.per_ms();
        let rate = k as f32;
        let pre = q14(p.pre_delay);
        let early_gain = q14(p.early_gain);
        let coloration = q14(p.coloration);
        let decay_time = q14(p.decay_time);
        let em = (p.early_mode as usize).min(4);
        let lm = (p.late_mode as usize).min(4);
        for i in 0..10 {
            self.early_delay[i] = sample_count(k, EARLY_TIMES[em][i] + pre).min(self.pre_delay.max) + 1;
            self.early_gain[i] = EARLY_GAINS[em][i] * early_gain;
        }
        if p.channels == 2 {
            self.early_gain[4] *= 0.5;
            self.early_gain[5] *= 0.5;
        }
        self.pre_delay_time = sample_count(k, PRE_DELAY_TIMES[em] + pre).min(self.pre_delay.max);
        let hf_ratio = q14(p.hf_decay_ratio);
        let hf = cos_deg(1280.0 / rate);
        for i in 0..4 {
            self.fdn[i].set_delay(FDN_TIMES[lm][i]);
            self.decay[i].line.set_delay(DECAY_TIMES[lm][i]);
            let a = -3.0 * (self.decay[i].line.count + self.fdn[i].count) as f32;
            let b = a / (decay_time * rate);
            let (c, d) = if hf_ratio < 0.995 {
                let e = pow10((((1.0 / hf_ratio) - 1.0) * 2.0) / 100.0 * (b / 10.0));
                let f = 1.0 - e;
                let g = 2.0 - e * 2.0 * hf;
                let h = (g * g - f * f * 4.0).sqrt();
                let c = (g - h) / (f * 2.0);
                (c, 1.0 - c)
            } else {
                (0.0, 1.0)
            };
            self.hf_direct[i] = pow10(b / 1000.0) * d * 0.7071;
            self.hf_previous[i] = c;
            self.prev_feedback[i] = 0.0;
            self.decay[i].rate = 0.6 * (1.0 - coloration);
        }
    }

    /// ReverbCommand.ProcessReverbGeneric, one sample (inputs already
    /// scaled by 64, as Ryujinx does; legacy 5.1 order).
    fn sample(&mut self, p: &ReverbParams, channels: usize, input: &[f32; 6], out: &mut [f32; 6]) {
        const OUT_EARLY: [&[usize]; 4] = [
            &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            &[0, 0, 1, 1, 0, 1, 0, 0, 1, 1],
            &[0, 0, 1, 1, 0, 1, 2, 2, 3, 3],
            &[0, 5, 0, 5, 1, 5, 1, 5, 4, 5, 4, 5, 2, 5, 2, 5, 3, 5, 3, 5],
        ];
        const EARLY_LINES: [&[usize]; 4] = [
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
            &[0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9],
        ];
        const OUTS: [&[usize]; 4] = [&[0, 0, 0, 0], &[0, 0, 1, 1], &[0, 1, 2, 3], &[0, 1, 2, 3, 4, 5]];
        const FEEDBACK: [&[i32]; 4] = [&[0, 1, 2, 3], &[2, 0, 3, 1], &[0, 1, 2, 3], &[0, 1, 2, 3, -1, 3]];
        let t = match channels {
            1 => 0,
            2 => 1,
            4 => 2,
            _ => 3,
        };
        let (reverb_gain, late_gain, out_gain, dry_gain) = (q14(p.reverb_gain), q14(p.late_gain), q14(p.out_gain), q14(p.dry_gain));
        let mut values = [0f32; 6];
        for (i, &e) in EARLY_LINES[t].iter().enumerate() {
            values[OUT_EARLY[t][i]] += self.pre_delay.tap_unsafe(self.early_delay[e], 0) * self.early_gain[e];
        }
        if channels == 6 {
            values[5] *= 0.2;
        }
        let target: f32 = input[..channels].iter().map(|x| x * reverb_gain).sum();
        self.pre_delay.update(target);
        let late = self.pre_delay.tap(self.pre_delay_time) * late_gain;
        let mut fo = [0f32; 4];
        for (i, o) in fo.iter_mut().enumerate() {
            *o = self.fdn[i].read() * self.hf_direct[i] + self.prev_feedback[i] * self.hf_previous[i];
            self.prev_feedback[i] = *o;
        }
        let fb = [fo[2] + fo[1], -fo[0] - fo[3], fo[0] - fo[3], fo[1] - fo[2]];
        for i in 0..4 {
            fo[i] = self.decay[i].update(fb[i] + late);
            self.fdn[i].update(fo[i]);
        }
        for (i, &f) in FEEDBACK[t].iter().enumerate() {
            if f >= 0 {
                values[OUTS[t][i]] += fo[f as usize];
            }
        }
        if channels == 6 {
            values[4] += self.front_center.update((fo[2] - fo[3]) * 0.5);
        }
        for c in 0..channels {
            out[c] = values[c] * out_gain + input[c] * dry_gain;
        }
    }
}

/// DelayParameter, from the effect's +0x20 (gains Q14; times in ms; the
/// rate Q14 Hz).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DelayParams {
    pub input: [u8; 6],
    pub output: [u8; 6],
    pub channels_max: u16,
    pub channels: u16,
    pub delay_max: u32,
    pub delay: u32,
    pub sample_rate: u32,
    pub in_gain: u32,
    pub feedback_gain: u32,
    pub out_gain: u32,
    pub dry_gain: u32,
    pub channel_spread: u32,
    pub low_pass: u32,
}

impl DelayParams {
    pub fn parse(p: &[u8]) -> DelayParams {
        DelayParams {
            input: std::array::from_fn(|i| r8(p, i)),
            output: std::array::from_fn(|i| r8(p, 6 + i)),
            channels_max: r16(p, 0x0C),
            channels: r16(p, 0x0E),
            delay_max: r32(p, 0x10),
            delay: r32(p, 0x14),
            sample_rate: r32(p, 0x18),
            in_gain: r32(p, 0x1C),
            feedback_gain: r32(p, 0x20),
            out_gain: r32(p, 0x24),
            dry_gain: r32(p, 0x28),
            channel_spread: r32(p, 0x2C),
            low_pass: r32(p, 0x30),
        }
    }
    fn per_ms(&self) -> u32 {
        (self.sample_rate >> 14) / 1000
    }
}

/// Dsp/State/DelayState.cs.
struct DelayState {
    lines: Vec<Plain>,
    low_pass_z: Vec<f32>,
    base_gain: f32,
    cross_gain: f32,
    low_pass_feedback: f32,
    low_pass_base: f32,
}

impl DelayState {
    fn new(p: &DelayParams) -> DelayState {
        let n = (p.channels as usize).min(6);
        let lines = (0..n)
            .map(|_| {
                let mut l = Plain::new(p.per_ms(), p.delay_max as f32);
                l.set_delay(p.delay as f32);
                l
            })
            .collect();
        let mut s = DelayState { lines, low_pass_z: vec![0.0; n], base_gain: 0.0, cross_gain: 0.0, low_pass_feedback: 0.0, low_pass_base: 0.0 };
        s.update(p);
        s
    }

    fn update(&mut self, p: &DelayParams) {
        let feedback = q14(p.feedback_gain) * 0.98;
        let spread = q14(p.channel_spread);
        self.base_gain = (1.0 - spread) * feedback;
        self.cross_gain = if p.channels == 4 || p.channels == 6 { spread * 0.5 * feedback } else { spread * feedback };
        self.low_pass_feedback = 0.95 * q14(p.low_pass);
        self.low_pass_base = 1.0 - self.low_pass_feedback;
    }

    /// DelayCommand.ProcessDelay{Mono,Stereo,Quadraphonic,Surround}, one
    /// sample.
    fn sample(&mut self, p: &DelayParams, channels: usize, input: &[f32; 6], out: &mut [f32; 6]) {
        let (inv, dry, outg) = (q14(p.in_gain), q14(p.dry_gain), q14(p.out_gain));
        let x: [f32; 6] = std::array::from_fn(|c| input[c] * 64.0);
        let d: [f32; 6] = std::array::from_fn(|c| self.lines.get(c).map_or(0.0, |l| l.read()));
        let (b, k) = (self.base_gain, self.cross_gain);
        let mut t = [0f32; 6];
        // System.Numerics: a row vector times the matrix.
        let mut by = |m: &[[f32; 6]; 6], n: usize| {
            for j in 0..n {
                t[j] = (0..n).map(|i| d[i] * m[i][j]).sum::<f32>() + x[j] * inv;
            }
        };
        match channels {
            // (Ryujinx's mono path takes the feedback without the 0.98.)
            1 => t[0] = x[0] * inv + d[0] * q14(p.feedback_gain),
            2 => by(&[[b, k, 0.0, 0.0, 0.0, 0.0], [k, b, 0.0, 0.0, 0.0, 0.0], [0.0; 6], [0.0; 6], [0.0; 6], [0.0; 6]], 2),
            4 => by(
                &[[b, k, k, 0.0, 0.0, 0.0], [k, b, 0.0, k, 0.0, 0.0], [k, 0.0, b, k, 0.0, 0.0], [0.0, k, k, b, 0.0, 0.0], [0.0; 6], [0.0; 6]],
                4,
            ),
            _ => {
                let f = q14(p.feedback_gain);
                by(
                    &[
                        [b, 0.0, k, 0.0, k, 0.0],
                        [0.0, b, k, 0.0, 0.0, k],
                        [k, k, b, 0.0, 0.0, 0.0],
                        [0.0, 0.0, 0.0, f, 0.0, 0.0],
                        [k, 0.0, 0.0, 0.0, b, k],
                        [0.0, k, 0.0, 0.0, k, b],
                    ],
                    6,
                )
            }
        }
        for c in 0..channels.min(self.lines.len()) {
            let v = self.low_pass_feedback * self.low_pass_z[c] + t[c] * self.low_pass_base;
            self.low_pass_z[c] = v;
            self.lines[c].update(v);
            out[c] = (x[c] * dry + d[c] * outg) / 64.0;
        }
    }
}

/// BufferMixerParameter, from the effect's +0x20: input and output buffer
/// per mix (24 each), its volume (24 floats at +0x30), the count at +0x90.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BufferMixerParams {
    pub input: [u8; 24],
    pub output: [u8; 24],
    pub volumes: [f32; 24],
    pub count: u32,
}

impl BufferMixerParams {
    pub fn parse(p: &[u8]) -> BufferMixerParams {
        BufferMixerParams {
            input: std::array::from_fn(|i| r8(p, i)),
            output: std::array::from_fn(|i| r8(p, 0x18 + i)),
            volumes: std::array::from_fn(|i| f32_at(p, 0x30 + 4 * i)),
            count: r32(p, 0x90),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Params {
    BufferMixer(BufferMixerParams),
    Delay(DelayParams),
    Reverb(ReverbParams),
    I3dl2(I3dl2Params),
}

enum State {
    None,
    Delay(Box<DelayState>),
    Reverb(Box<ReverbState>),
    I3dl2(Box<I3dl2State>),
}

/// One of these effects, in effect slot `slot`, with its state (delay
/// lines) kept from frame to frame.
pub struct Effect {
    pub slot: usize,
    pub enabled: bool,
    pub mix_id: u32,
    pub order: u32,
    pub params: Params,
    state: State,
    /// The renderer revision (5.1 channel order, reverb pre-delay size).
    revision: u32,
}

impl std::fmt::Debug for Effect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{} mix {} order {} {} {:?}", self.slot, self.mix_id, self.order, if self.enabled { "on" } else { "off" }, self.params)
    }
}

impl Effect {
    /// From an EffectInParameter (`e`, 0xC0 bytes) of a kind this module
    /// `handles`.
    pub fn parse(slot: usize, e: &[u8], revision: u32) -> Option<Effect> {
        let p = e.get(0x20..0xC0)?;
        let params = match r8(e, 0) {
            BUFFER_MIXER => Params::BufferMixer(BufferMixerParams::parse(p)),
            DELAY => Params::Delay(DelayParams::parse(p)),
            REVERB => Params::Reverb(ReverbParams::parse(p)),
            I3DL2_REVERB => Params::I3dl2(I3dl2Params::parse(p)),
            _ => return None,
        };
        Some(Effect { slot, enabled: r8(e, 2) != 0, mix_id: r32(e, 4), order: r32(e, 0x18), params, state: State::None, revision })
    }

    /// Takes the title's newer copy of this effect (`next`, same slot): a
    /// new effect (the title's is-new flag, another kind, channel count or
    /// rate) starts from silent delay lines; changed parameters are taken
    /// on as the console does on "parameters updated" (UpdateParameter:
    /// gains and delay times anew, the delay lines' contents kept).
    pub fn take(&mut self, next: Effect, is_new: bool) {
        let same_shape = match (&self.params, &next.params) {
            (Params::Delay(a), Params::Delay(b)) => a.channels == b.channels && a.sample_rate == b.sample_rate && a.delay_max == b.delay_max && a.delay == b.delay,
            (Params::Reverb(a), Params::Reverb(b)) => a.sample_rate == b.sample_rate,
            (Params::I3dl2(a), Params::I3dl2(b)) => a.sample_rate == b.sample_rate,
            (Params::BufferMixer(_), Params::BufferMixer(_)) => true,
            _ => false,
        };
        if is_new || !same_shape {
            if self.has_state() {
                super::audren_engine::frame_note(&format!("fx #{} delay lines reset (new {is_new}, same shape {same_shape})", self.slot));
            }
            self.state = State::None;
        } else if self.params != next.params {
            match (&mut self.state, &next.params) {
                (State::Delay(s), Params::Delay(p)) => s.update(p),
                (State::Reverb(s), Params::Reverb(p)) => s.update(p),
                (State::I3dl2(s), Params::I3dl2(p)) => s.update(p),
                _ => {}
            }
        }
        self.enabled = next.enabled;
        self.mix_id = next.mix_id;
        self.order = next.order;
        self.params = next.params;
        self.revision = next.revision;
    }

    /// Whether the effect has delay lines running (it has played since it
    /// was new).
    pub fn has_state(&self) -> bool {
        !matches!(self.state, State::None)
    }

    /// The buffers (absolute, from `base`) the effect reads and writes, for
    /// SWRC_AUDIO_LEVELS.
    pub fn buffers(&self, base: usize) -> (Vec<usize>, Vec<usize>) {
        if let Params::BufferMixer(p) = &self.params {
            let n = (p.count as usize).min(24);
            let live = |i: &usize| p.volumes[*i] != 0.0;
            return (
                (0..n).filter(live).map(|i| base + p.input[i] as usize).collect(),
                (0..n).filter(live).map(|i| base + p.output[i] as usize).collect(),
            );
        }
        let (n, i, o) = self.io(base);
        (i[..n].to_vec(), o[..n].to_vec())
    }

    /// Input and output buffer (absolute, from `base`) per channel, in the
    /// order the effect works in.
    fn io(&self, base: usize) -> (usize, [usize; 6], [usize; 6]) {
        let (n, i, o) = match &self.params {
            Params::Delay(p) => (p.channels, p.input, p.output),
            Params::Reverb(p) => (p.channels, p.input, p.output),
            Params::I3dl2(p) => (p.channels, p.input, p.output),
            Params::BufferMixer(_) => (0, [0; 6], [0; 6]),
        };
        let n = (n as usize).min(6);
        let mut inp: [usize; 6] = std::array::from_fn(|c| base + i[c] as usize);
        let mut out: [usize; 6] = std::array::from_fn(|c| base + o[c] as usize);
        // 5.1: REV11 and later give channels as FL FR FC LFE RL RR. The
        // reverbs work in the older order (FL FR RL RR FC LFE), the delay in
        // the newer one (RemapChannelResourceMappingToLegacy and
        // RemapLegacyChannelEffectMappingToChannelResourceMapping).
        let new_order = self.revision >= 11;
        let to_legacy = matches!(self.params, Params::Reverb(_) | Params::I3dl2(_)) && new_order;
        let to_new = matches!(self.params, Params::Delay(_)) && !new_order;
        if n == 6 && (to_legacy || to_new) {
            let swap = |b: &mut [usize; 6]| *b = [b[0], b[1], b[4], b[5], b[2], b[3]];
            swap(&mut inp);
            swap(&mut out);
        }
        (n, inp, out)
    }

    /// One audio frame on the mix buffers (`buf`: `total` buffers of
    /// `samples` each; this effect's mix starts at buffer `base`).
    pub fn process(&mut self, buf: &mut [f32], base: usize, samples: usize, total: usize) {
        if let Params::BufferMixer(p) = &self.params {
            // GenerateBufferMixerEffect: a mix command per volume, only
            // while enabled.
            if !self.enabled {
                return;
            }
            for i in 0..(p.count as usize).min(24) {
                let (from, to, vol) = (base + p.input[i] as usize, base + p.output[i] as usize, p.volumes[i]);
                if vol == 0.0 || !vol.is_finite() || from >= total || to >= total {
                    continue;
                }
                for k in 0..samples {
                    buf[to * samples + k] += buf[from * samples + k] * vol;
                }
            }
            return;
        }
        let (n, inp, out) = self.io(base);
        if n == 0 || inp[..n].iter().chain(&out[..n]).any(|&b| b >= total) {
            return;
        }
        let rate_ok = match &self.params {
            Params::Delay(p) => p.per_ms() > 0 && p.delay_max > 0,
            Params::Reverb(p) => p.per_ms() > 0,
            Params::I3dl2(p) => p.sample_rate >= 1000,
            Params::BufferMixer(_) => true,
        };
        if !self.enabled || !valid_channels(n) || !rate_ok {
            // Disabled: the input passes to the output.
            for c in 0..n {
                if inp[c] != out[c] {
                    buf.copy_within(inp[c] * samples..(inp[c] + 1) * samples, out[c] * samples);
                }
            }
            return;
        }
        if matches!(self.state, State::None) {
            self.state = match &self.params {
                Params::Delay(p) => State::Delay(Box::new(DelayState::new(p))),
                Params::Reverb(p) => State::Reverb(Box::new(ReverbState::new(p, self.revision >= 3))),
                Params::I3dl2(p) => State::I3dl2(Box::new(I3dl2State::new(p))),
                Params::BufferMixer(_) => State::None,
            };
        }
        let mut bad = false;
        for k in 0..samples {
            // The mix buffers hold samples scaled to 1.0, the console's to
            // 16 bits: every effect here is linear, so that's the same.
            let x: [f32; 6] = std::array::from_fn(|c| if c < n { buf[inp[c] * samples + k] } else { 0.0 });
            let mut y = [0f32; 6];
            match (&mut self.state, &self.params) {
                (State::I3dl2(s), _) => s.sample(n, &x, &mut y),
                (State::Reverb(s), Params::Reverb(p)) => {
                    let x64: [f32; 6] = std::array::from_fn(|c| x[c] * 64.0);
                    s.sample(p, n, &x64, &mut y);
                    for v in &mut y {
                        *v /= 64.0;
                    }
                }
                (State::Delay(s), Params::Delay(p)) => s.sample(p, n, &x, &mut y),
                _ => return,
            }
            for c in 0..n {
                bad |= !y[c].is_finite();
                buf[out[c] * samples + k] = y[c];
            }
        }
        if bad {
            // Parameters the filters blow up on: silence, and start again.
            for &o in &out[..n] {
                buf[o * samples..(o + 1) * samples].fill(0.0);
            }
            self.state = State::None;
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| eprintln!("[audren] effect {self:?} gave non-finite samples: reset"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An EffectInParameter of `kind` in mix 1 with `p` as its parameters.
    fn effect(kind: u8, enabled: bool, p: &[u8]) -> Vec<u8> {
        let mut e = vec![0u8; 0xC0];
        e[0] = kind;
        e[2] = enabled as u8;
        e[4] = 1;
        e[0x20..0x20 + p.len()].copy_from_slice(p);
        e
    }

    fn put(p: &mut [u8], o: usize, v: u32) {
        p[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// I3dl2 "room"-like settings (the I3DL2 preset ranges), `channels` on
    /// buffers 0.. in place, dry gain `dry`.
    fn i3dl2_room(channels: u16, dry: f32) -> Vec<u8> {
        let mut p = vec![0u8; 0xA0];
        for c in 0..6 {
            p[c] = c as u8;
            p[6 + c] = c as u8;
        }
        p[0x0C..0x0E].copy_from_slice(&channels.to_le_bytes());
        p[0x0E..0x10].copy_from_slice(&channels.to_le_bytes());
        put(&mut p, 0x14, 48000);
        // room hf, hf reference, decay time, hf decay ratio, room gain,
        // reflections gain, reverb gain, diffusion, reflection delay,
        // reverb delay, density, dry gain.
        let f = [-1000.0f32, 5000.0, 1.49, 0.83, -1000.0, -2602.0, 200.0, 100.0, 0.007, 0.011, 100.0, dry];
        for (i, v) in f.iter().enumerate() {
            put(&mut p, 0x18 + 4 * i, v.to_bits());
        }
        p
    }

    /// Plays an impulse into buffer 0 of a stereo pair (frame 0 only) and
    /// returns each channel's output over `frames` frames of 240 samples.
    fn impulse(e: &mut Effect, frames: usize, first: bool) -> [Vec<f32>; 2] {
        let mut out = [Vec::new(), Vec::new()];
        for f in 0..frames {
            let mut buf = vec![0f32; 2 * 240];
            if f == 0 && first {
                buf[0] = 1.0;
            }
            e.process(&mut buf, 0, 240, 2);
            out[0].extend_from_slice(&buf[..240]);
            out[1].extend_from_slice(&buf[240..]);
        }
        out
    }

    fn energy(x: &[f32]) -> f32 {
        x.iter().map(|v| v * v).sum()
    }

    #[test]
    fn i3dl2_reverb_has_a_decaying_tail_on_both_sides() {
        let mut e = Effect::parse(3, &effect(I3DL2_REVERB, true, &i3dl2_room(2, 0.0)), 2).unwrap();
        let [l, r] = impulse(&mut e, 200, true);
        // No dry sound: the impulse's own sample is silent.
        assert!(l[0].abs() < 1e-6, "dry {}", l[0]);
        // Reflections and the tail come after the pre-delay, on both sides
        // (the impulse was on the left only).
        let ms = |a: usize, b: usize, x: &[f32]| energy(&x[a * 48..b * 48]);
        assert!(ms(5, 100, &l) > 1e-4 && ms(5, 100, &r) > 1e-4, "early {} {}", ms(5, 100, &l), ms(5, 100, &r));
        // It decays: each 200 ms holds less than the one before; 0.8 s on
        // (decay time 1.49 s to -60 dB) little is left.
        let w: Vec<f32> = (0..5).map(|i| ms(i * 200, (i + 1) * 200, &l) + ms(i * 200, (i + 1) * 200, &r)).collect();
        for p in w.windows(2) {
            assert!(p[1] < p[0], "not decaying: {w:?}");
        }
        assert!(w[4] < w[0] * 0.05, "{w:?}");
        // The tail lasts: still there at 0.6-0.8 s.
        assert!(w[3] > 0.0, "{w:?}");
        assert!(l.iter().chain(&r).all(|x| x.is_finite() && x.abs() < 4.0));
    }

    #[test]
    fn i3dl2_dry_gain_passes_the_input_straight_through() {
        let mut e = Effect::parse(0, &effect(I3DL2_REVERB, true, &i3dl2_room(2, 1.0)), 2).unwrap();
        let [l, r] = impulse(&mut e, 1, true);
        assert!((l[0] - 1.0).abs() < 1e-6, "dry {}", l[0]);
        assert!(r[0].abs() < 1e-6);
    }

    #[test]
    fn a_disabled_reverb_copies_its_input_to_its_output() {
        let mut p = i3dl2_room(2, 0.0);
        // Inputs 0/1, outputs 2/3.
        p[6] = 2;
        p[7] = 3;
        let mut e = Effect::parse(0, &effect(I3DL2_REVERB, false, &p), 2).unwrap();
        let mut buf: Vec<f32> = (0..4 * 4).map(|i| i as f32).collect();
        e.process(&mut buf, 0, 4, 4);
        assert_eq!(&buf[8..16], &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]);
        assert!(!e.has_state());
    }

    #[test]
    fn new_parameters_keep_the_tail_and_a_new_effect_starts_silent() {
        let raw = effect(I3DL2_REVERB, true, &i3dl2_room(2, 0.0));
        let mut e = Effect::parse(0, &raw, 2).unwrap();
        impulse(&mut e, 5, true);
        // Another reverb gain: the delay lines carry on (the tail is heard
        // with no new input).
        let mut p = i3dl2_room(2, 0.0);
        put(&mut p, 0x18 + 4 * 6, (-500.0f32).to_bits());
        e.take(Effect::parse(0, &effect(I3DL2_REVERB, true, &p), 2).unwrap(), false);
        let [l, r] = impulse(&mut e, 2, false);
        assert!(energy(&l) + energy(&r) > 1e-6);
        // Is-new: empty delay lines again.
        e.take(Effect::parse(0, &raw, 2).unwrap(), true);
        assert!(!e.has_state());
        let [l, r] = impulse(&mut e, 2, false);
        assert!(l.iter().chain(&r).all(|x| *x == 0.0));
    }

    #[test]
    fn i3dl2_surround_reaches_every_speaker_in_the_newer_order() {
        // REV11+: FL FR FC LFE RL RR on buffers 0..5, an impulse on FL.
        let mut e = Effect::parse(0, &effect(I3DL2_REVERB, true, &i3dl2_room(6, 0.0)), 11).unwrap();
        let mut acc = [0f32; 6];
        for f in 0..50 {
            let mut buf = vec![0f32; 6 * 240];
            if f == 0 {
                buf[0] = 1.0;
            }
            e.process(&mut buf, 0, 240, 6);
            for (c, a) in acc.iter_mut().enumerate() {
                *a += energy(&buf[c * 240..(c + 1) * 240]);
            }
        }
        for c in 0..6 {
            assert!(acc[c] > 1e-6, "channel {c}: {acc:?}");
        }
    }

    #[test]
    fn buffer_mixer_adds_each_input_into_its_output() {
        let mut p = vec![0u8; 0xA0];
        // 0 -> 2 at 0.5, 1 -> 2 at 0.25, 1 -> 3 at 0 (nothing).
        p[1] = 1;
        p[2] = 1;
        p[0x18] = 2;
        p[0x19] = 2;
        p[0x1A] = 3;
        put(&mut p, 0x30, 0.5f32.to_bits());
        put(&mut p, 0x34, 0.25f32.to_bits());
        put(&mut p, 0x90, 3);
        let mut e = Effect::parse(1, &effect(BUFFER_MIXER, true, &p), 2).unwrap();
        let mut buf = vec![1.0, 1.0, 2.0, 2.0, 0.25, 0.25, 9.0, 9.0];
        e.process(&mut buf, 0, 2, 4);
        assert_eq!(buf, vec![1.0, 1.0, 2.0, 2.0, 1.25, 1.25, 9.0, 9.0]);
        // From the mix's own first buffer (base 2: 2 -> 4).
        let mut buf = vec![0.0, 0.0, 0.0, 0.0, 4.0, 4.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0];
        e.process(&mut buf, 2, 2, 6);
        assert_eq!(&buf[8..10], &[1.0 + 2.0 + 0.25, 1.0 + 2.0 + 0.25]);
        // Disabled: nothing.
        let mut off = Effect::parse(1, &effect(BUFFER_MIXER, false, &p), 2).unwrap();
        let mut buf = vec![1.0, 1.0, 2.0, 2.0, 0.25, 0.25, 9.0, 9.0];
        off.process(&mut buf, 0, 2, 4);
        assert_eq!(buf, vec![1.0, 1.0, 2.0, 2.0, 0.25, 0.25, 9.0, 9.0]);
    }

    fn q(v: f32) -> u32 {
        (v * 16384.0) as u32
    }

    #[test]
    fn delay_echoes_after_its_delay_time_and_decays() {
        let mut p = vec![0u8; 0xA0];
        for c in 0..6 {
            p[c] = c as u8;
            p[6 + c] = c as u8;
        }
        p[0x0C] = 2;
        p[0x0E] = 2;
        put(&mut p, 0x10, 200); // max ms
        put(&mut p, 0x14, 100); // ms
        put(&mut p, 0x18, 48000 << 14);
        put(&mut p, 0x1C, q(1.0)); // in
        put(&mut p, 0x20, q(0.5)); // feedback
        put(&mut p, 0x24, q(1.0)); // out
        put(&mut p, 0x28, q(1.0)); // dry
        let mut e = Effect::parse(0, &effect(DELAY, true, &p), 7).unwrap();
        let [l, r] = impulse(&mut e, 100, true);
        assert!((l[0] - 1.0).abs() < 1e-5, "dry {}", l[0]);
        // The first echo ~100 ms on (DelayLine wraps at count - 1).
        let (i, peak) = l[1..].iter().enumerate().fold((0, 0f32), |m, (i, x)| if x.abs() > m.1 { (i + 1, x.abs()) } else { m });
        assert!((4700..4900).contains(&i), "echo at {i}");
        assert!((peak - 1.0).abs() < 0.05, "echo {peak}");
        // The second about half as loud (feedback 0.5 x 0.98).
        let second = l[i + 100..].iter().fold(0f32, |m, x| m.max(x.abs()));
        assert!((0.4..0.55).contains(&second), "second {second}");
        // No channel spread: nothing on the right.
        assert!(energy(&r) < 1e-9);
    }

    #[test]
    fn reverb_has_a_decaying_tail() {
        let mut p = vec![0u8; 0xA0];
        for c in 0..6 {
            p[c] = c as u8;
            p[6 + c] = c as u8;
        }
        p[0x0C] = 2;
        p[0x0E] = 2;
        put(&mut p, 0x10, 48 << 14);
        put(&mut p, 0x14, 1); // early: chamber
        put(&mut p, 0x18, q(0.7));
        put(&mut p, 0x1C, q(10.0));
        put(&mut p, 0x20, 1); // late: hall
        put(&mut p, 0x24, q(0.7));
        put(&mut p, 0x28, q(1.5));
        put(&mut p, 0x2C, q(0.9));
        put(&mut p, 0x30, q(0.5));
        put(&mut p, 0x34, q(0.8));
        put(&mut p, 0x38, q(0.6));
        let mut e = Effect::parse(0, &effect(REVERB, true, &p), 7).unwrap();
        let [l, r] = impulse(&mut e, 300, true);
        assert!(l[0].abs() < 1e-6);
        let w = |a: usize, b: usize| energy(&l[a * 48..b * 48]) + energy(&r[a * 48..b * 48]);
        assert!(w(0, 200) > 1e-4 && w(200, 400) < w(0, 200) && w(1200, 1400) < w(0, 200) * 0.05, "{} {} {}", w(0, 200), w(200, 400), w(1200, 1400));
        assert!(energy(&r) > 1e-5);
    }
}
