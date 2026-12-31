//! A graphics driver that is clearly old: Homeport says so before a game
//! crashes in it (a GTX 1650 on NVIDIA 560.94 crashed inside nvoglv64.dll
//! while Super Mario Galaxy set up its graphics; a new driver fixed it).
//!
//! The rules, from the driver as Vulkan names it ("NVIDIA 560.94", "AMD
//! proprietary driver 26.11.2 (LLPC)", "radv Mesa 26.2.0-devel"):
//! - NVIDIA on Windows: below 570.
//! - AMD Adrenalin (its YY.M.x number): more than a year old.
//! - Intel on Windows (its 101.NNNN build, when Vulkan names it): more
//!   than a year old, from the newest a build that low can be.
//! - Mesa on Linux: older than 24.0. Never on a Steam Deck: SteamOS
//!   brings its own Mesa.
//!
//! What can't be read is not old: no notice.
//!
//! Shown as a warning on the checklist before Prepare (setup.rs), and as a
//! step in the advice when a game crashed inside a driver's own file
//! (advice.rs).

use crate::advice::Platform;

/// A driver found old: the year it is from and where to get a new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Old {
    pub year: u16,
    pub site: &'static str,
}

impl Old {
    /// The checklist's words.
    pub fn notice(&self) -> String {
        format!("Your graphics driver is from {}. If a game crashes or looks wrong, update it first ({}).", self.year, self.site)
    }

    /// The step in a crash's advice.
    pub fn step(&self) -> String {
        format!("Your graphics driver is from {} and the game crashed inside it: update it first ({}), then start the game again.", self.year, self.site)
    }
}

/// The numbers at the start of `s` ("560.94 (x)" → [560, 94]).
fn numbers(s: &str) -> Vec<u32> {
    let end = s.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(s.len());
    s[..end].split('.').map_while(|p| p.parse().ok()).collect()
}

/// The numbers after the first `word` in `s` that has some (case
/// ignored): "Intel open-source Mesa driver Mesa 22.0.1".
fn after(s: &str, word: &str) -> Option<Vec<u32>> {
    let lower = s.to_ascii_lowercase();
    let word = word.to_ascii_lowercase();
    lower.match_indices(&word).map(|(at, _)| numbers(s[at + word.len()..].trim_start())).find(|n| !n.is_empty())
}

/// Months from (year, month) to `today`.
fn months(from: (u16, u8), today: (u16, u8)) -> i32 {
    (today.0 as i32 * 12 + today.1 as i32) - (from.0 as i32 * 12 + from.1 as i32)
}

/// Whether `gpu` / `driver` is a Steam Deck's own (LCD or OLED).
pub fn deck_gpu(gpu: &str, driver: &str) -> bool {
    let g = gpu.to_ascii_uppercase();
    g.contains("VANGOGH") || g.contains("CUSTOM GPU 0405") || g.contains("CUSTOM GPU 0932") || driver.to_ascii_lowercase().contains("valve")
}

/// The driver `driver` of the card `gpu`, if it is clearly old on `p`
/// as of `today` (year, month).
pub fn old(gpu: &str, driver: &str, p: Platform, today: (u16, u8)) -> Option<Old> {
    let d = driver.trim();
    let lower = d.to_ascii_lowercase();
    if lower.starts_with("nvidia") {
        if p != Platform::Windows {
            return None;
        }
        let n = numbers(d["nvidia".len()..].trim_start());
        let major = *n.first()?;
        // A Windows driver's branch (r565…), not a Vulkan version.
        if !(200..1000).contains(&major) || n.len() < 2 || major >= 570 {
            return None;
        }
        let year = match major {
            ..418 => 2018,
            ..441 => 2019,
            ..461 => 2020,
            ..497 => 2021,
            ..528 => 2022,
            ..547 => 2023,
            _ => 2024,
        };
        return Some(Old { year, site: "nvidia.com" });
    }
    if lower.starts_with("amd proprietary driver") {
        // Adrenalin 26.11.2 = November 2026. Other numbers (Vulkan's own
        // 2.0.302) say nothing about its age.
        let n = after(d, "amd proprietary driver")?;
        let (y, m) = (*n.first()?, *n.get(1)?);
        if n.len() < 3 || !(17..=60).contains(&y) || !(1..=12).contains(&m) {
            return None;
        }
        let from = (2000 + y as u16, m as u8);
        return (months(from, today) > 12).then_some(Old { year: from.0, site: "amd.com" });
    }
    if lower.contains("mesa") {
        if p != Platform::Linux || deck_gpu(gpu, d) {
            return None;
        }
        let major = *after(d, "mesa ")?.first()?;
        if !(10..100).contains(&major) || major >= 24 {
            return None;
        }
        let site = if gpu.to_ascii_lowercase().contains("intel") { "intel.com" } else { "amd.com" };
        return Some(Old { year: 2000 + major as u16, site });
    }
    if lower.contains("intel") && p == Platform::Windows {
        // The build after "101." (31.0.101.5590, 101.6130) or "100."
        // (before Arc); the newest month a build that low can be from.
        let parts: Vec<&str> = d.split(|c: char| !c.is_ascii_digit()).collect();
        let (arc, b) = parts.windows(2).find_map(|w| {
            ((w[0] == "101" || w[0] == "100") && w[1].len() == 4).then(|| (w[0] == "101", w[1].parse::<u32>().unwrap_or(0)))
        })?;
        let newest = match b {
            _ if !arc => (2021, 6),
            ..4000 => (2022, 12),
            ..5000 => (2023, 9),
            ..5500 => (2024, 4),
            ..6000 => (2024, 8),
            ..6500 => (2025, 1),
            _ => return None,
        };
        return (months(newest, today) > 12).then_some(Old { year: newest.0, site: "intel.com" });
    }
    None
}

/// The card games use and its driver, as a log says it: the system
/// block's "Graphics: … (…, driver X), used for games" line, else the
/// window's "Vulkan presentation: NAME (vendor 10de, driver 560.94.0)"
/// (NVIDIA only: other vendors' numbers there aren't their version).
pub fn from_log(log: &str) -> Option<(String, String)> {
    let used = log.lines().find_map(|l| {
        let rest = l.trim().strip_prefix("Graphics: ")?.strip_suffix(", used for games")?;
        let at = rest.rfind(", driver ")?;
        let driver = rest[at + ", driver ".len()..].strip_suffix(')')?;
        let open = rest[..at].rfind(" (")?;
        Some((rest[..open].to_string(), driver.to_string()))
    });
    used.or_else(|| {
        log.lines().find_map(|l| {
            let rest = &l[l.find("Vulkan presentation: ")? + "Vulkan presentation: ".len()..];
            let at = rest.find(" (vendor 10de, driver ")?;
            let n = numbers(&rest[at + " (vendor 10de, driver ".len()..]);
            (n.len() >= 2).then(|| (rest[..at].to_string(), format!("NVIDIA {}.{:02}", n[0], n[1])))
        })
    })
}

/// The graphics drivers' own files a crash can be inside.
const DRIVER_FILES: [&str; 6] = ["nvoglv64", "nvwgf2umx", "amdvlk64", "atiumd", "igvk", "libvulkan_radeon"];

/// Whether the log says the game crashed inside a graphics driver's file
/// ("host crash … in nvoglv64.dll+0xb301ca").
pub fn crashed_in_driver(log: &str) -> bool {
    log.lines().any(|l| {
        let l = l.to_ascii_lowercase();
        (l.contains("host crash") || l.contains("segmentation fault")) && DRIVER_FILES.iter().any(|f| l.contains(&format!("in {f}")))
    })
}

/// The step for a crash in `log` inside an old driver (the driver named in
/// the log, else the one Homeport found itself).
pub fn crash_step(log: &str, p: Platform, today: (u16, u8)) -> Option<String> {
    if !crashed_in_driver(log) || matches!(p, Platform::Deck { .. }) {
        return None;
    }
    let (gpu, driver) = from_log(log).or_else(crate::sysblock::used_gpu)?;
    old(&gpu, &driver, p, today).map(|o| o.step())
}

/// The notice for this computer's card, once Homeport has looked it up
/// (None: not old, not known yet, or a Steam Deck).
pub fn here() -> Option<String> {
    let p = Platform::here();
    if matches!(p, Platform::Deck { .. }) {
        return None;
    }
    let (gpu, driver) = crate::sysblock::used_gpu()?;
    old(&gpu, &driver, p, today()).map(|o| o.notice())
}

/// This month (UTC).
pub fn today() -> (u16, u8) {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86_400) as i64;
    // Days to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y as u16, m as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: (u16, u8) = (2026, 12);
    const W: Platform = Platform::Windows;
    const L: Platform = Platform::Linux;

    #[test]
    fn nvidia_below_570_on_windows() {
        let o = old("NVIDIA GeForce GTX 1650", "NVIDIA 560.94", W, NOW).unwrap();
        assert_eq!(o, Old { year: 2024, site: "nvidia.com" });
        assert_eq!(o.notice(), "Your graphics driver is from 2024. If a game crashes or looks wrong, update it first (nvidia.com).");
        assert_eq!(old("", "NVIDIA 531.18", W, NOW).map(|o| o.year), Some(2023));
        assert_eq!(old("", "NVIDIA 472.12", W, NOW).map(|o| o.year), Some(2021));
        for new in ["NVIDIA 570.00", "NVIDIA 621.47", "NVIDIA 581.57 (x)"] {
            assert_eq!(old("", new, W, NOW), None, "{new}");
        }
        assert_eq!(old("", "NVIDIA 560.94", L, NOW), None, "Linux: not the Windows rule");
        for odd in ["NVIDIA", "NVIDIA 560", "NVIDIA abc", "NVIDIA 2.0.1", ""] {
            assert_eq!(old("", odd, W, NOW), None, "{odd:?}");
        }
    }

    #[test]
    fn amd_adrenalin_older_than_a_year() {
        assert_eq!(old("", "AMD proprietary driver 26.11.2 (LLPC)", W, NOW), None);
        assert_eq!(old("", "AMD proprietary driver 25.12.1 (AMD proprietary shader compiler)", W, NOW), None, "a year exactly");
        assert_eq!(old("", "AMD proprietary driver 25.11.1 (LLPC)", W, NOW), Some(Old { year: 2025, site: "amd.com" }));
        assert_eq!(old("", "AMD proprietary driver 24.3.1", W, NOW).map(|o| o.year), Some(2024));
        for odd in ["AMD proprietary driver 2.0.302", "AMD proprietary driver", "AMD proprietary driver 24.13.1", "AMD proprietary driver 24.3"] {
            assert_eq!(old("", odd, W, NOW), None, "{odd:?}");
        }
    }

    #[test]
    fn intel_builds_by_their_newest_month() {
        assert_eq!(old("Intel(R) Arc(TM) A770", "Intel Corporation Intel driver", W, NOW), None, "no number: unknown");
        assert_eq!(old("", "Intel Corporation 31.0.101.5590", W, NOW), Some(Old { year: 2024, site: "intel.com" }));
        assert_eq!(old("", "Intel Corporation 101.4502", W, NOW).map(|o| o.year), Some(2023));
        assert_eq!(old("", "Intel Corporation 27.20.100.9168", W, NOW).map(|o| o.year), Some(2021));
        assert_eq!(old("", "Intel Corporation 32.0.101.6979", W, NOW), None);
        assert_eq!(old("", "Intel Corporation 101.6130", W, (2025, 6)), None, "not a year yet then");
    }

    #[test]
    fn mesa_older_than_24_on_linux_never_on_a_deck() {
        assert_eq!(old("AMD Radeon RX 6600 (RADV NAVI23)", "radv Mesa 23.3.6", L, NOW), Some(Old { year: 2023, site: "amd.com" }));
        assert_eq!(old("Intel(R) UHD Graphics 620 (KBL GT2)", "Intel open-source Mesa driver Mesa 22.0.1", L, NOW), Some(Old { year: 2022, site: "intel.com" }));
        for new in ["radv Mesa 24.0.0", "radv Mesa 26.3.3", "llvmpipe Mesa 26.3.3 (LLVM 23.1.8)"] {
            assert_eq!(old("AMD Ryzen Z1 Extreme (RADV PHOENIX)", new, L, NOW), None, "{new}");
        }
        for deck in ["AMD Custom GPU 0405 (RADV VANGOGH)", "AMD Custom GPU 0932 (RADV VANGOGH)", "AMD Custom GPU 0405"] {
            assert_eq!(old(deck, "radv Mesa 23.1.3", L, NOW), None, "{deck}");
        }
        assert_eq!(old("", "radv Mesa 23.1.3 (git-valve)", L, NOW), None, "SteamOS's own");
        assert_eq!(old("", "radv Mesa 23.3.6", W, NOW), None);
        assert_eq!(old("", "radv Mesa", L, NOW), None);
    }

    #[test]
    fn the_card_from_a_log() {
        let log = "Graphics: AMD Radeon(TM) Graphics (built-in, driver AMD proprietary driver 26.11.2 (LLPC))\n\
                   Graphics: NVIDIA GeForce GTX 1650 (discrete, driver NVIDIA 560.94), used for games\n";
        assert_eq!(from_log(log), Some(("NVIDIA GeForce GTX 1650".into(), "NVIDIA 560.94".into())));
        let deck = "Graphics: AMD Custom GPU 0932 (RADV VANGOGH) (built-in, driver radv Mesa 26.2.0-devel (git-71934456bd)), used for games\n";
        assert_eq!(from_log(deck), Some(("AMD Custom GPU 0932 (RADV VANGOGH)".into(), "radv Mesa 26.2.0-devel (git-71934456bd)".into())));
        let window = "[window] Vulkan presentation: NVIDIA GeForce GTX 1650 (vendor 10de, driver 560.94.0), 1280x720, B8G8R8A8_UNORM, 3 images, MAILBOX\n";
        assert_eq!(from_log(window), Some(("NVIDIA GeForce GTX 1650".into(), "NVIDIA 560.94".into())));
        assert_eq!(from_log("[window] Vulkan presentation: AMD Radeon (vendor 1002, driver 2.0.424), 1280x720"), None);
        assert_eq!(from_log("nothing"), None);
    }

    #[test]
    fn a_crash_inside_an_old_driver_gets_a_step() {
        let crash = "swrc: host crash in recompiled code: access violation reading 0x2b154, in nvoglv64.dll+0xb301ca, on thread guest-84\n";
        let card = "Graphics: NVIDIA GeForce GTX 1650 (discrete, driver NVIDIA 560.94), used for games\n";
        assert!(crashed_in_driver(crash));
        assert!(!crashed_in_driver("swrc: host crash in recompiled code: bad access, in f, on thread 1"));
        let step = crash_step(&format!("{card}{crash}"), W, NOW).unwrap();
        assert!(step.starts_with("Your graphics driver is from 2024 and the game crashed inside it") && step.contains("nvidia.com"), "{step}");
        let new = "Graphics: NVIDIA GeForce RTX 3070 (discrete, driver NVIDIA 621.47), used for games\n";
        assert_eq!(crash_step(&format!("{new}{crash}"), W, NOW), None, "a new driver");
        assert_eq!(crash_step(card, W, NOW), None, "no crash in the driver");
        let radv = "Graphics: AMD Radeon RX 6600 (RADV NAVI23) (discrete, driver radv Mesa 23.3.6), used for games\nsegmentation fault in libvulkan_radeon.so\n";
        assert!(crash_step(radv, L, NOW).is_some());
        assert_eq!(crash_step(radv, Platform::Deck { game_mode: true }, NOW), None);
        // The crash's advice puts it first.
        let a = crate::advice::advise("Play", Some(1), &format!("{card}{crash}"), &Default::default(), W);
        assert!(a.steps[0].starts_with("Your graphics driver is from 2024") && a.steps.len() == 4, "{a:?}");
        let a = crate::advice::advise("Play", Some(1), &format!("{new}{crash}"), &Default::default(), W);
        assert!(!a.steps[0].contains("graphics driver"), "{a:?}");
    }

    #[test]
    fn this_month() {
        let (y, m) = today();
        assert!(y >= 2025 && (1..=12).contains(&m));
    }
}
