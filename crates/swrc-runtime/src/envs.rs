//! The SWRC_* debugging variables, read once (getenv is slow on Windows and
//! some are checked per draw).

use std::collections::HashMap;
use std::sync::OnceLock;

/// FNV-1a: the names are short and looked up several times per draw.
#[derive(Default)]
struct Fnv(u64);
impl std::hash::Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        let mut h = if self.0 == 0 { 0xcbf2_9ce4_8422_2325 } else { self.0 };
        for b in bytes {
            h = (h ^ *b as u64).wrapping_mul(0x100_0000_01b3);
        }
        self.0 = h;
    }
}

type Map = HashMap<String, String, std::hash::BuildHasherDefault<Fnv>>;

fn all() -> &'static Map {
    static ENV: OnceLock<Map> = OnceLock::new();
    ENV.get_or_init(|| std::env::vars().filter(|(k, _)| k.starts_with("SWRC_")).collect())
}

/// The value of `name`, as it was when first asked.
pub fn var(name: &str) -> Option<&'static str> {
    let m = all();
    if m.is_empty() {
        return None;
    }
    m.get(name).map(String::as_str)
}

/// `name` is set.
pub fn flag(name: &str) -> bool {
    let m = all();
    !m.is_empty() && m.contains_key(name)
}

/// `envs::flag` cached at the call site: one load after the first check
/// (some are checked per draw).
#[macro_export]
macro_rules! env_flag {
    ($name:literal) => {{
        static F: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *F.get_or_init(|| $crate::envs::flag($name))
    }};
}

/// SWRC_AB=<from>:<frames>: for measuring a change inside ONE run (the PC's
/// load moves fps between runs): from presented frame <from> on, the change
/// is on for <frames> frames, off for <frames>, and so on. Without it, or
/// before <from>, `ab()` says on. (Debugging only.)
pub fn ab() -> bool {
    static V: std::sync::OnceLock<Option<(u64, u64)>> = std::sync::OnceLock::new();
    let Some((from, n)) = *V.get_or_init(|| {
        let v = var("SWRC_AB")?;
        let (a, b) = v.split_once(':')?;
        Some((a.trim().parse().ok()?, b.trim().parse::<u64>().ok()?.max(1)))
    }) else {
        return true;
    };
    let f = crate::nvn::presents();
    f < from || ((f - from) / n).is_multiple_of(2)
}
