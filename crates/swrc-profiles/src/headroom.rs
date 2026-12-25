//! Whether this computer could play a 30 fps game at 60, measured while it
//! plays at 30 (swrc_runtime::headroom writes it, Homeport reads it to offer
//! 60 fps once: swrc-gui sixty.rs). One file per game in the settings folder,
//! `fps60/<title id>.json`, so per game and per machine.
//!
//! A frame's figure is the longest of: how long the frame took without our
//! pacing's wait, our GPU threads' CPU time a frame, and the GPU's busy time
//! a frame. Only real play counts (see the runtime side). The verdict is
//! careful on purpose: 60 is offered only when frames would stay well under
//! 16.7 ms almost all the time, busy stretches included.

use std::path::{Path, PathBuf};

/// Histogram buckets: 0.25 ms each; the last one holds everything longer.
pub const BUCKET_US: u32 = 250;
pub const BUCKETS: usize = 201;

/// Play measured before anything is decided.
pub const PLAY_SECS: f64 = 15.0 * 60.0;
/// Frames: at least 99% at or under 14.5 ms (87% of a 60 fps frame).
pub const FRAME_LIMIT_US: u32 = 14_500;
/// Ten-second stretches: their 95th percentile at or under 14 ms (84%), all
/// but one stretch per full 5 minutes of measured play (a one-off spike, such
/// as a second the GPU spends on something else, is allowed; a second one in
/// the same 5 minutes is not). (Measured on a Ryzen 5 5600X + RTX 5070, which holds 60
/// fps in Kirby: frames p50 8.3 ms, p99 13.8 ms, the slowest stretch 13.6 ms.
/// A Steam Deck in the first city street takes 20-23 ms a frame at 60.)
pub const WINDOW_LIMIT_US: u32 = 14_000;
pub const SHARE: f64 = 0.99;
/// Measured play that earns one slow stretch.
pub const SPIKE_EVERY_SECS: f64 = 5.0 * 60.0;
/// Seconds of play in a stretch.
pub const WINDOW_SECS: u32 = 10;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Headroom {
    /// The Homeport version that measured it.
    pub version: String,
    /// The processor and graphics card.
    pub hardware: String,
    /// The resolution scale it rendered at.
    pub scale: String,
    /// Whether GPU time could be read on this machine (without it nothing
    /// is offered).
    pub gpu_known: bool,
    pub play_secs: f64,
    /// Frames by their figure (BUCKET_US buckets).
    pub frames: Vec<u64>,
    /// Ten-second stretches by their 95th percentile.
    pub windows: Vec<u64>,
    /// The slowest stretch's 95th percentile, microseconds (for the log).
    #[serde(default)]
    pub worst_window_us: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    /// Not enough play measured yet.
    NotYet,
    /// 60 would hold, with room to spare.
    Can,
    /// It wouldn't (or GPU time can't be read here).
    Cannot,
}

pub fn bucket(us: u32) -> usize {
    ((us / BUCKET_US) as usize).min(BUCKETS - 1)
}

/// The share of `hist` at or under `us`.
pub fn share_within(hist: &[u64], us: u32) -> f64 {
    let total: u64 = hist.iter().sum();
    if total == 0 {
        return 0.0;
    }
    // Bucket i holds [i, i + 1) x BUCKET_US: those wholly under the limit.
    let n = (us / BUCKET_US) as usize;
    hist.iter().take(n).sum::<u64>() as f64 / total as f64
}

/// The `q` quantile of `hist`, microseconds (a bucket's upper end).
pub fn quantile(hist: &[u64], q: f64) -> u32 {
    let total: u64 = hist.iter().sum();
    if total == 0 {
        return 0;
    }
    let want = (total as f64 * q).ceil().max(1.0) as u64;
    let mut seen = 0;
    for (i, n) in hist.iter().enumerate() {
        seen += n;
        if seen >= want {
            return (i as u32 + 1) * BUCKET_US;
        }
    }
    BUCKETS as u32 * BUCKET_US
}

impl Headroom {
    pub fn new(version: &str, hardware: &str, scale: &str, gpu_known: bool) -> Self {
        Headroom {
            version: version.into(),
            hardware: hardware.into(),
            scale: scale.into(),
            gpu_known,
            frames: vec![0; BUCKETS],
            windows: vec![0; BUCKETS],
            ..Default::default()
        }
    }

    /// Measured by this version, on this hardware, at this scale.
    pub fn same(&self, version: &str, hardware: &str, scale: &str) -> bool {
        self.version == version && self.hardware == hardware && self.scale == scale
    }

    pub fn add_frame(&mut self, us: u32) {
        self.frames.resize(BUCKETS, 0);
        self.frames[bucket(us)] += 1;
    }

    /// A stretch of WINDOW_SECS of play, given its 95th percentile.
    pub fn add_window(&mut self, p95_us: u32) {
        self.windows.resize(BUCKETS, 0);
        self.windows[bucket(p95_us)] += 1;
        self.play_secs += WINDOW_SECS as f64;
        self.worst_window_us = self.worst_window_us.max(p95_us);
    }

    pub fn verdict(&self) -> Verdict {
        if !self.gpu_known {
            return Verdict::Cannot;
        }
        if self.play_secs < PLAY_SECS {
            return Verdict::NotYet;
        }
        if share_within(&self.frames, FRAME_LIMIT_US) >= SHARE && self.slow_windows() <= self.spikes_allowed() {
            Verdict::Can
        } else {
            Verdict::Cannot
        }
    }

    /// Stretches whose 95th percentile is over WINDOW_LIMIT_US.
    pub fn slow_windows(&self) -> u64 {
        let n = (WINDOW_LIMIT_US / BUCKET_US) as usize;
        self.windows.iter().skip(n).sum()
    }

    /// One slow stretch per full SPIKE_EVERY_SECS of measured play.
    pub fn spikes_allowed(&self) -> u64 {
        (self.play_secs / SPIKE_EVERY_SECS).floor() as u64
    }

    /// One line for the log.
    pub fn summary(&self) -> String {
        format!(
            "{:.1} min of play; frames: p50 {:.2} ms, p99 {:.2} ms, {:.1}% <= {:.2} ms; 10-s stretches: {} of {} with p95 over {:.2} ms ({} allowed), worst {:.2} ms; {:?}",
            self.play_secs / 60.0,
            quantile(&self.frames, 0.5) as f64 / 1000.0,
            quantile(&self.frames, 0.99) as f64 / 1000.0,
            share_within(&self.frames, FRAME_LIMIT_US) * 100.0,
            FRAME_LIMIT_US as f64 / 1000.0,
            self.slow_windows(),
            self.windows.iter().sum::<u64>(),
            WINDOW_LIMIT_US as f64 / 1000.0,
            self.spikes_allowed(),
            self.worst_window_us as f64 / 1000.0,
            self.verdict()
        )
    }

    pub fn load(path: &Path) -> Option<Headroom> {
        serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
    }

    /// Written whole (a new file renamed over the old one).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = path.with_extension("json.new");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(&tmp, path)
    }
}

/// The file for a game: `fps60/<title id>.json` in the settings folder.
pub fn path(title: u64) -> Option<PathBuf> {
    Some(crate::config_dir()?.join("fps60").join(format!("{title:016x}.json")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn played(frame_us: &[(u32, u32)], windows: &[(u32, u32)]) -> Headroom {
        let mut h = Headroom::new("0.4.3", "cpu | gpu", "1.00", true);
        for &(us, n) in frame_us {
            for _ in 0..n {
                h.add_frame(us);
            }
        }
        for &(us, n) in windows {
            for _ in 0..n {
                h.add_window(us);
            }
        }
        h
    }

    #[test]
    fn needs_fifteen_minutes() {
        let h = played(&[(8_000, 10_000)], &[(8_000, 89)]);
        assert_eq!(h.verdict(), Verdict::NotYet);
        let h = played(&[(8_000, 10_000)], &[(8_000, 90)]);
        assert_eq!(h.verdict(), Verdict::Can);
    }

    #[test]
    fn a_fast_pc_can() {
        let h = played(&[(6_000, 27_000), (13_500, 300), (20_000, 50)], &[(7_000, 95), (13_500, 1)]);
        assert_eq!(h.verdict(), Verdict::Can, "{}", h.summary());
    }

    /// A Steam Deck: fine on the beach, the 40s in the city (20-23 ms).
    #[test]
    fn a_deck_in_the_city_cannot() {
        let h = played(&[(11_000, 20_000), (21_000, 7_000)], &[(11_500, 70), (21_500, 25)]);
        assert_eq!(h.verdict(), Verdict::Cannot, "{}", h.summary());
        // Even when only the busy stretches are slow and frames overall
        // look fine.
        let h = played(&[(9_000, 27_000), (16_000, 100)], &[(9_000, 90), (14_000, 4)]);
        assert_eq!(h.verdict(), Verdict::Cannot, "{}", h.summary());
    }

    /// One slow stretch per 5 minutes of play passes; two don't.
    #[test]
    fn one_spike_in_five_minutes_passes_two_fail() {
        // 15 minutes: 3 spikes allowed.
        let h = played(&[(8_000, 27_000)], &[(8_000, 87), (33_000, 3)]);
        assert_eq!(h.spikes_allowed(), 3);
        assert_eq!(h.verdict(), Verdict::Can, "{}", h.summary());
        let h = played(&[(8_000, 27_000)], &[(8_000, 84), (33_000, 6)]);
        assert_eq!(h.verdict(), Verdict::Cannot, "{}", h.summary());
        // A single spike in 15 minutes.
        let h = played(&[(8_000, 27_000)], &[(8_000, 89), (33_000, 1)]);
        assert_eq!(h.verdict(), Verdict::Can, "{}", h.summary());
        let h = played(&[(8_000, 27_000)], &[(8_000, 95), (33_000, 4)]);
        assert_eq!((h.spikes_allowed(), h.verdict()), (3, Verdict::Cannot), "{}", h.summary());
    }

    #[test]
    fn just_under_sixty_is_not_enough() {
        // Frames of 15 ms would hold 60 on paper, with no room to spare.
        let h = played(&[(15_000, 27_000)], &[(15_000, 95)]);
        assert_eq!(h.verdict(), Verdict::Cannot);
    }

    #[test]
    fn no_gpu_figures_no_offer() {
        let mut h = played(&[(5_000, 27_000)], &[(5_000, 95)]);
        h.gpu_known = false;
        assert_eq!(h.verdict(), Verdict::Cannot);
    }

    #[test]
    fn quantiles_and_file() {
        let h = played(&[(1_000, 98), (30_000, 2)], &[(1_000, 1)]);
        assert_eq!(quantile(&h.frames, 0.5), 1_250);
        assert_eq!(quantile(&h.frames, 0.99), 30_250);
        assert!((share_within(&h.frames, FRAME_LIMIT_US) - 0.98).abs() < 1e-9);
        let p = std::env::temp_dir().join(format!("hp_headroom_{}.json", std::process::id()));
        h.save(&p).unwrap();
        assert_eq!(Headroom::load(&p), Some(h));
        std::fs::remove_file(&p).unwrap();
    }
}
