//! `set` and `set:sys` settings services (subset).

use super::{Ctx, Reply, Service, unknown, write_out};
use crate::ipc::Request;

/// FirmwareVersion (0x100 bytes) for the configured HOS version.
pub fn firmware_version(hos: u32) -> Vec<u8> {
    let (major, minor, micro) = ((hos >> 16) as u8, (hos >> 8) as u8, hos as u8);
    let mut v = vec![0u8; 0x100];
    v[0] = major;
    v[1] = minor;
    v[2] = micro;
    v[8..10].copy_from_slice(b"NX");
    let display = format!("{major}.{minor}.{micro}");
    v[0x68..0x68 + display.len()].copy_from_slice(display.as_bytes());
    let title = format!("NintendoSDK Firmware for NX {display}");
    v[0x80..0x80 + title.len()].copy_from_slice(title.as_bytes());
    v
}

pub struct SetSys;

impl Service for SetSys {
    fn name(&self) -> &str {
        "set:sys"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // GetFirmwareVersion / GetFirmwareVersion2 -> out buffer (0x100)
            3 | 4 => match write_out(ctx, req, 0, &firmware_version(ctx.hos_version)) {
                Ok(_) => Reply::ok(),
                Err(e) => Reply::err(e),
            },
            // GetColorSetId -> u32 (0 = basic white)
            23 => Reply::ok().u32(0),
            c => unknown(ctx, "set:sys", c),
        }
    }
}

pub struct Set;

/// The system's languages (swrc_profiles::language). Firmware before 4.0.0
/// listed the first 15 (GetAvailableLanguageCodes).
pub use swrc_profiles::language::{LANGUAGES, desired_language, friendly, region_for, region_name};
const LEGACY_LANGUAGES: usize = 15;

pub fn language_code(name: &str) -> u64 {
    let mut b = [0u8; 8];
    b[..name.len()].copy_from_slice(name.as_bytes());
    u64::from_le_bytes(b)
}

impl Service for Set {
    fn name(&self) -> &str {
        "set"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // GetLanguageCode
            0 => Reply::ok().u64(language_code(system_language())),
            // GetAvailableLanguageCodes / GetAvailableLanguageCodes2 -> buffer of u64, count
            1 | 5 => {
                let n = if req.cmd == 1 { LEGACY_LANGUAGES } else { LANGUAGES.len() };
                let codes: Vec<u8> = LANGUAGES[..n].iter().flat_map(|l| language_code(l).to_le_bytes()).collect();
                let written = write_out(ctx, req, 0, &codes).unwrap_or(0);
                Reply::ok().u32((written / 8) as u32)
            }
            // MakeLanguageCode(language index) -> u64
            2 => match LANGUAGES.get(req.arg_u32(0) as usize) {
                Some(l) => Reply::ok().u64(language_code(l)),
                None => Reply::err(crate::result::OUT_OF_RANGE),
            },
            // GetAvailableLanguageCodeCount / Count2
            3 => Reply::ok().u32(LEGACY_LANGUAGES as u32),
            6 => Reply::ok().u32(LANGUAGES.len() as u32),
            // GetRegionCode -> u32 (1 = USA; follows the system language,
            // region_for)
            4 => Reply::ok().u32(region_for(system_language())),
            c => unknown(ctx, "set", c),
        }
    }
}

// ------------------------------------------------------------ the language

/// The system language the player chose (Homeport's setting, `swrc run
/// --language`, or SWRC_LANGUAGE): an index into LANGUAGES. English (US)
/// unless chosen.
static SYSTEM: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

/// Sets the system language by its code ("fr", "en-GB", ...; case and `_`
/// for `-` don't matter). Err: not one of the console's.
pub fn set_system_language(code: &str) -> Result<&'static str, String> {
    let l = swrc_profiles::language::known(code).ok_or_else(|| format!("unknown language {code:?} (one of: {})", LANGUAGES.join(", ")))?;
    let i = LANGUAGES.iter().position(|x| *x == l).unwrap_or(1);
    SYSTEM.store(i, std::sync::atomic::Ordering::Relaxed);
    Ok(l)
}

pub fn system_language() -> &'static str {
    LANGUAGES[SYSTEM.load(std::sync::atomic::Ordering::Relaxed).min(LANGUAGES.len() - 1)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_by_code() {
        assert_eq!(set_system_language("EN_gb"), Ok("en-GB"));
        assert_eq!(system_language(), "en-GB");
        assert!(set_system_language("xx").is_err());
        assert_eq!(system_language(), "en-GB");
        set_system_language("en-US").unwrap();
        assert_eq!(language_code(system_language()), u64::from_le_bytes(*b"en-US\0\0\0"));
    }
}
