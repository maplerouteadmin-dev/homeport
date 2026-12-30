//! `audout:u`: simple PCM audio output (switchbrew "Audio services").

use super::{Ctx, Reply, Service, System, unknown, write_out};
use crate::audio::{self, AudioOut};
use crate::ipc::Request;
use crate::kernel::Object;
use std::sync::Arc;
use std::sync::atomic::Ordering;

const DEVICE_NAME: &[u8] = b"DeviceOut";
const PCM_FORMAT_INT16: u32 = 2;
const STATE_STARTED: u32 = 0;
const STATE_STOPPED: u32 = 1;

pub struct AudOutU {
    sys: Arc<System>,
}

impl AudOutU {
    pub fn new(sys: Arc<System>) -> Self {
        AudOutU { sys }
    }
}

impl Service for AudOutU {
    fn name(&self) -> &str {
        "audout:u"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // ListAudioOuts / ListAudioOutsAuto -> names, count
            0 | 2 => {
                let mut name = vec![0u8; 0x100];
                name[..DEVICE_NAME.len()].copy_from_slice(DEVICE_NAME);
                let n = write_out(ctx, req, 0, &name).unwrap_or(0);
                Reply::ok().u32((n / 0x100).min(1) as u32)
            }
            // OpenAudioOut / OpenAudioOutAuto(rate, channels, aruid; name in; name out)
            1 | 3 => {
                let mut name = vec![0u8; 0x100];
                name[..DEVICE_NAME.len()].copy_from_slice(DEVICE_NAME);
                let _ = write_out(ctx, req, 0, &name);
                // The title's channel count: 6 (5.1, as Link's Awakening's
                // movie sound asks) is accepted and folded to stereo on
                // append; anything else is stereo. Answering 2 to a request
                // for 6 does not stop a title writing 6-channel frames, which
                // then played a third as fast.
                // (A u16; the SDK leaves 0xCAFE in the half-word above it.)
                let asked = req.arg_u32(4) & 0xFFFF;
                let channels = if asked == 6 { 6 } else { audio::CHANNELS };
                let out = AudioOut::open(self.sys.audio_sink());
                if std::env::var_os("SWRC_AUDIOLOG").is_some() || crate::env_flag!("SWRC_AUDIOGAPS") {
                    eprintln!("audout: open rate {} channels {asked} -> {channels}: output {}", req.arg_u32(0), out.id());
                }
                *self.sys.audio_out.lock().unwrap_or_else(|e| e.into_inner()) = Some(out.clone());
                self.sys.keep_output(&out);
                Reply::ok()
                    .u32(audio::SAMPLE_RATE)
                    .u32(channels)
                    .u32(PCM_FORMAT_INT16)
                    .u32(STATE_STOPPED)
                    .move_service(Box::new(IAudioOut { out, channels }))
            }
            c => unknown(ctx, "audout:u", c),
        }
    }
}

struct IAudioOut {
    out: Arc<AudioOut>,
    /// Channels per frame in the title's buffers (2 or 6).
    channels: u32,
}

/// The title closed the output: its thread (and device stream) ends now,
/// though System::audio_out, or audio_outs while capturing, still holds it.
impl Drop for IAudioOut {
    fn drop(&mut self) {
        if std::env::var_os("SWRC_AUDIOLOG").is_some() {
            eprintln!("audout: output {} closed after {} frames", self.out.id(), self.out.played_frames());
        }
        self.out.close();
    }
}

/// 5.1 (FL FR FC LFE BL BR) folded to stereo, as a receiver's downmix does:
/// the centre at -3 dB into both sides, the surrounds at -3 dB into theirs,
/// the LFE left out.
fn fold_to_stereo(samples: &[i16]) -> Vec<i16> {
    let mut out = Vec::with_capacity(samples.len() / 3);
    for f in samples.as_chunks::<6>().0 {
        let (fl, fr, fc, bl, br) = (f[0] as f32, f[1] as f32, f[2] as f32, f[4] as f32, f[5] as f32);
        let l = (fl + 0.707 * (fc + bl)) / 1.707;
        let r = (fr + 0.707 * (fc + br)) / 1.707;
        out.push(l.clamp(-32768.0, 32767.0) as i16);
        out.push(r.clamp(-32768.0, 32767.0) as i16);
    }
    out
}

impl Service for IAudioOut {
    fn name(&self) -> &str {
        "IAudioOut"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        if std::env::var_os("SWRC_AUDIOLOG").is_some() && !matches!(req.cmd, 3 | 7) {
            eprintln!("audout: command {} (started {})", req.cmd, self.out.started.load(Ordering::Relaxed));
        }
        match req.cmd {
            // GetAudioOutState
            0 => Reply::ok().u32(if self.out.started.load(Ordering::Relaxed) {
                STATE_STARTED
            } else {
                STATE_STOPPED
            }),
            1 => {
                self.out.started.store(true, Ordering::Relaxed);
                Reply::ok()
            }
            // StopAudioOut: queued buffers come back released.
            2 => {
                self.out.stop();
                Reply::ok()
            }
            // AppendAudioOutBuffer / Auto(tag; AudioOutBuffer {next, buffer, buffer_size, data_size, data_offset})
            3 | 7 => {
                let tag = req.arg_u64(0);
                let Some(b) = req.in_buffer(0) else {
                    return Reply::err(crate::result::INVALID_POINTER);
                };
                let desc = match ctx.mem.read_vec(b.addr, 0x28.min(b.size as usize)) {
                    Ok(d) if d.len() == 0x28 => d,
                    Ok(_) => return Reply::err(crate::result::INVALID_SIZE),
                    Err(e) => return Reply::err(e),
                };
                let field = |i: usize| u64::from_le_bytes(desc[i * 8..i * 8 + 8].try_into().unwrap());
                let (buffer, data_size, data_offset) = (field(1), field(3), field(4));
                // A size past the buffer's is not a buffer (a leftover or a
                // layout this doesn't know): refused, not read.
                if data_size > field(2).max(1 << 20) || data_offset > field(2) {
                    eprintln!("audout: buffer descriptor out of bounds ({:02x?}); refused", desc);
                    return Reply::err(crate::result::INVALID_SIZE);
                }
                let bytes = match ctx.mem.read_vec(buffer + data_offset, data_size as usize & !3) {
                    Ok(v) => v,
                    Err(e) => return Reply::err(e),
                };
                let mut samples: Vec<i16> = bytes.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c)).collect();
                if self.channels == 6 {
                    samples = fold_to_stereo(&samples);
                }
                if std::env::var_os("SWRC_AUDIOLOG").is_some() {
                    eprintln!("audout: append tag {tag:x} size {data_size} (in {:?})", b);
                }
                self.out.append(tag, samples);
                Reply::ok()
            }
            // RegisterBufferEvent
            4 => {
                let mut r = Reply::ok();
                r.copy.push(Object::Event(self.out.event.clone()));
                r
            }
            // GetReleasedAudioOutBuffers / Auto -> tags[], count
            5 | 8 => {
                let cap = req.out_buffer(0).map(|b| b.size as usize / 8).unwrap_or(0);
                let tags = self.out.take_released(cap);
                // More released than the title's buffer holds (the Auto form
                // takes one): the event again, or the title, waiting on it
                // for the next batch, sleeps with buffers ready (Animal
                // Crossing's movie sound took 6 of 32 and stalled the movie).
                if self.out.released_count() > 0 {
                    self.out.event.signal();
                }
                if std::env::var_os("SWRC_AUDIOLOG").is_some() && !tags.is_empty() {
                    eprintln!("audout: released {tags:x?} into {:?}", req.out_buffer(0));
                }
                // Every slot is written: entries past the count are null, which
                // is how the SDK learns that nothing was released.
                let mut data: Vec<u8> = tags.iter().flat_map(|t| t.to_le_bytes()).collect();
                data.resize(cap.max(tags.len()) * 8, 0);
                if !data.is_empty()
                    && let Err(e) = write_out(ctx, req, 0, &data)
                {
                    return Reply::err(e);
                }
                Reply::ok().u32(tags.len() as u32)
            }
            // ContainsAudioOutBuffer(tag) -> bool
            6 => Reply::ok().u32(self.out.contains(req.arg_u64(0)) as u32),
            // GetAudioOutBufferCount / GetAudioOutPlayedSampleCount / FlushAudioOutBuffers
            9 => Reply::ok().u32(self.out.queued() as u32),
            10 => Reply::ok().u64(self.out.played_frames()),
            11 => Reply::ok().u32(self.out.flush() as u32),
            // SetAudioOutVolume / GetAudioOutVolume
            12 => {
                self.out.set_volume(f32::from_bits(req.arg_u32(0)));
                Reply::ok()
            }
            13 => Reply::ok().u32(self.out.volume().to_bits()),
            c => unknown(ctx, "IAudioOut", c),
        }
    }
}
