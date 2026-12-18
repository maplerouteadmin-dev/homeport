//! `hwopus`: the hardware Opus decoder titles use for compressed audio
//! (movie soundtracks, streamed music and voice).
//!
//! Packets are decoded with a pure-Rust Opus decoder (the opus1 crate).
//! Where it cannot be used (a layout it refuses), silence of the exact
//! length each packet holds is produced instead: the sample count comes from
//! the packet's TOC byte (RFC 6716 section 3.1), so a player that paces
//! itself by decoded audio still runs at the right speed.

use super::{Ctx, Reply, Service, unknown, write_out};
use crate::ipc::Request;
use opus1::multistream::MultistreamDecoder;

/// Per-channel samples in an Opus packet at `rate` Hz (0 if malformed).
pub fn packet_samples(packet: &[u8], rate: u32) -> u32 {
    let Some(&toc) = packet.first() else { return 0 };
    let config = toc >> 3;
    // Frame duration in units of 2.5 ms.
    let units = match config {
        0..=11 => [4, 8, 16, 24][(config % 4) as usize],
        12..=15 => [4, 8][(config % 2) as usize],
        _ => [1, 2, 4, 8][(config % 4) as usize],
    };
    let frames = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => packet.get(1).map_or(0, |b| (b & 0x3F) as u32),
    };
    frames * units * rate / 400
}

pub struct HwOpus;

impl Service for HwOpus {
    fn name(&self) -> &str {
        "hwopus"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // OpenHardwareOpusDecoder(rate, channels, work size; work memory) / ...Ex
            0 | 4 => {
                let (rate, channels) = (req.arg_u32(0), req.arg_u32(4));
                ctx.log.push(format!("[swrc] hwopus: decoder at {rate} Hz, {channels} channels"));
                Reply::ok().move_service(Box::new(Decoder::new(rate.max(8000), channels.clamp(1, 255), 1)))
            }
            // ...ForMultiStream(params in a buffer)
            2 | 6 => {
                // {rate, channels, streams, coupled streams, mapping[256]};
                // Ex has {large frames, padding} before the mapping.
                let size = if req.cmd == 2 { 0x110 } else { 0x118 };
                let p = req.in_buffer(0).and_then(|b| ctx.mem.read_vec(b.addr, size).ok()).unwrap_or_default();
                let w = |o: usize| p.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0);
                let (rate, channels, streams) = (w(0).max(8000), w(4).clamp(1, 255), w(8).max(1));
                ctx.log.push(format!(
                    "[swrc] hwopus: multistream decoder at {rate} Hz, {channels} channels, {streams} streams"
                ));
                let mut d = Decoder::new(rate, channels, streams);
                let mapping = p.len().checked_sub(0x100).and_then(|o| p[o..].get(..channels as usize));
                if d.opus.is_none()
                    && let (Some(r), Some(m)) = (sample_rate(rate), mapping)
                {
                    match MultistreamDecoder::new(r, channels as usize, streams as usize, w(12) as usize, m) {
                        Ok(o) => d.multi = Some(o),
                        Err(e) => ctx.log.push(format!("[swrc] hwopus: {w3} coupled streams, mapping {m:?}: {e:?}; silence", w3 = w(12))),
                    }
                }
                Reply::ok().move_service(Box::new(d))
            }
            // GetWorkBufferSize(...): any generous size works.
            1 | 3 | 5 | 7 | 8 => Reply::ok().u32(0x4_C000 + 0x1_0000 * req.arg_u32(4).clamp(1, 8)),
            // GetWorkBufferSizeForMultiStreamExEx (SDK 16; the parameters in
            // a buffer, as for opening one). A size of 0 and the title opened
            // no decoder: Unicorn Overlord had no sound at all.
            9 => {
                let p = req.in_buffer(0).and_then(|b| ctx.mem.read_vec(b.addr, 16).ok()).unwrap_or_default();
                let streams = p.get(8..12).map_or(1, |b| u32::from_le_bytes(b.try_into().unwrap()));
                Reply::ok().u32(0x4_C000 + 0x1_0000 * streams.clamp(1, 255))
            }
            c => unknown(ctx, "hwopus", c),
        }
    }
}

struct Decoder {
    rate: u32,
    channels: u32,
    /// The real decoder (single stream, mono or stereo).
    opus: Option<opus1::OpusDecoder>,
    /// Or the one for several streams or channels.
    multi: Option<MultistreamDecoder>,
}

fn sample_rate(rate: u32) -> Option<opus1::SampleRate> {
    use opus1::SampleRate as R;
    Some(match rate {
        8000 => R::Hz8000,
        12000 => R::Hz12000,
        16000 => R::Hz16000,
        24000 => R::Hz24000,
        48000 => R::Hz48000,
        _ => return None,
    })
}

impl Decoder {
    fn new(rate: u32, channels: u32, streams: u32) -> Decoder {
        let ch = match channels {
            1 => Some(opus1::Channels::Mono),
            2 => Some(opus1::Channels::Stereo),
            _ => None,
        };
        let opus = match (sample_rate(rate), ch, streams) {
            (Some(r), Some(c), 1) => opus1::OpusDecoder::new(r, c).ok(),
            _ => None,
        };
        Decoder {
            rate,
            channels,
            opus,
            multi: None,
        }
    }

    /// Decodes the packets in input buffer 0 into output buffer 0.
    /// Returns (bytes consumed, samples per channel).
    fn decode(&mut self, ctx: &mut Ctx, req: &Request) -> Result<(u32, u32), u32> {
        let b = req.in_buffer(0).ok_or(crate::result::INVALID_POINTER)?;
        let input = ctx.mem.read_vec(b.addr, b.size as usize)?;
        // OpusDataHeader: big-endian size and final range, then the packet.
        if input.len() < 8 {
            return Err(OPUS_INVALID_INPUT);
        }
        let size = u32::from_be_bytes(input[0..4].try_into().unwrap()) as usize;
        let packet = input.get(8..8 + size).ok_or(OPUS_INVALID_INPUT)?;
        let mut samples = packet_samples(packet, self.rate);
        let mut pcm = vec![0i16; samples as usize * self.channels as usize];
        let decoded = match (self.opus.as_mut(), self.multi.as_mut()) {
            (Some(d), _) => Some(d.decode_i16(packet, samples as usize, &mut pcm).ok()),
            (None, Some(d)) => Some(d.decode_i16(packet, samples as usize, &mut pcm).ok()),
            (None, None) => None,
        };
        match decoded {
            Some(Some(n)) => samples = n as u32,
            Some(None) => pcm.iter_mut().for_each(|v| *v = 0),
            None => {}
        }
        let bytes: Vec<u8> = pcm[..samples as usize * self.channels as usize].iter().flat_map(|v| v.to_le_bytes()).collect();
        write_out(ctx, req, 0, &bytes)?;
        Ok(((8 + size) as u32, samples))
    }
}

/// ResultInvalidInput (module 111).
const OPUS_INVALID_INPUT: u32 = 111 | (6 << 9);

impl Service for Decoder {
    fn name(&self) -> &str {
        "IHardwareOpusDecoder"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // DecodeInterleaved(Old) / ForMultiStream -> consumed, samples
            0 | 2 => match self.decode(ctx, req) {
                Ok((n, s)) => Reply::ok().u32(n).u32(s),
                Err(e) => Reply::err(e),
            },
            // ...WithPerf(AndReset) / DecodeInterleaved(reset) -> consumed, samples, perf time
            4..=9 => match self.decode(ctx, req) {
                Ok((n, s)) => Reply::ok().u32(n).u32(s).u64(0),
                Err(e) => Reply::err(e),
            },
            // SetContext / SetContextForMultiStream
            1 | 3 => Reply::ok(),
            // (The "reset" decode variants start a new stream.)
            c => unknown(ctx, "IHardwareOpusDecoder", c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_real_audio() {
        // A 440 Hz stereo tone, 20 ms at 48 kHz, encoded then decoded.
        let pcm: Vec<i16> = (0..960)
            .flat_map(|i| {
                let v = ((i as f32 * 440.0 * std::f32::consts::TAU / 48000.0).sin() * 8000.0) as i16;
                [v, v]
            })
            .collect();
        let mut enc = opus1::OpusEncoder::new(opus1::SampleRate::Hz48000, opus1::Channels::Stereo, opus1::Application::Audio).unwrap();
        let mut packet = vec![0u8; 1500];
        let mut d = Decoder::new(48000, 2, 1);
        let mut out = vec![0i16; 960 * 2];
        let mut energy = 0i64;
        // A few packets so the decoder is past its start-up.
        for _ in 0..4 {
            let n = enc.encode_i16(&pcm, 960, &mut packet).unwrap();
            assert_eq!(packet_samples(&packet[..n], 48000), 960);
            let got = d.opus.as_mut().unwrap().decode_i16(&packet[..n], 960, &mut out).unwrap();
            assert_eq!(got, 960);
            energy = out.iter().map(|v| (*v as i64).abs()).sum();
        }
        assert!(energy > 960 * 2 * 1000, "decoded audio is near silent ({energy})");
    }

    #[test]
    fn counts_samples_from_the_toc() {
        // CELT 20 ms (config 31), one frame, at 48 kHz: 960 samples.
        assert_eq!(packet_samples(&[31 << 3], 48000), 960);
        // SILK 60 ms (config 3), two frames: 5760.
        assert_eq!(packet_samples(&[3 << 3 | 1], 48000), 5760);
        // CELT 2.5 ms (config 16), code 3 with 4 frames: 480.
        assert_eq!(packet_samples(&[16 << 3 | 3, 4], 48000), 480);
    }
}
