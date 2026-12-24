//! Game stats: what a report holds, for the players who said yes (asked by
//! Homeport, `swrc-gui`'s `gamestats`; received by `swrc-server`'s
//! `gamestats`). docs/privacy-stats.md is the same list in plain words.
//!
//! A report is built from numbers and from words in fixed lists here, never
//! from text that is cleaned: no type in this file that is sent can hold a
//! text (`Report` is `Copy` and has no `&str`), so a name, a path or a
//! folder can't be in one. Text from outside (a graphics card's name) only
//! picks an entry of a list; what isn't in the list is "other".
//!
//! Numbers are rounded (`Report::rounded`) and the server refuses one that
//! isn't: a processor's series, not its model; memory in four sizes.
//! There's no id of a player, computer or session, and no time.

use crate::support;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

/// The version of what players are asked to agree to. Raise it when a
/// report gets a new kind of data: everyone who said yes is asked again
/// before anything more is sent.
pub const CONSENT: u32 = 1;
/// The report's format (`v`).
pub const FORMAT: u8 = 1;
/// Where the server takes reports.
pub const PATH: &str = "/v1/stats";
/// The largest report the server reads.
pub const MAX_BYTES: usize = 2048;

/// A list of words: sent as one of them, and nothing else is read back.
macro_rules! words {
    ($(#[$m:meta])* $name:ident { $($(#[$vm:meta])* $v:ident = $t:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name { $($(#[$vm])* $v),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$v),+];
            pub fn text(self) -> &'static str {
                match self { $($name::$v => $t),+ }
            }
        }
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(self.text())
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let t = word(d)?;
                Self::ALL.iter().copied().find(|v| v.text() == t).ok_or_else(|| D::Error::custom("not a known word"))
            }
        }
    };
}

/// A short plain word off the wire. The errors never repeat what was sent.
fn word<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let t = String::deserialize(d)?;
    let plain = t.len() <= 48 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b" .-".contains(&b));
    if plain { Ok(t) } else { Err(D::Error::custom("not a plain word")) }
}

words!(System { Windows = "windows", Linux = "linux", SteamDeck = "steam deck" });

words!(Mode { Docked = "docked", Handheld = "handheld" });

words!(
    /// How a session ended.
    End { Closed = "closed", Crashed = "crashed", Killed = "killed" }
);

words!(CrashKind {
    BadMemory = "bad memory access",
    BadInstruction = "illegal instruction",
    Division = "division fault",
    StackOverflow = "stack overflow",
    /// The game stopped itself (svcBreak and the like).
    GameStopped = "game stopped itself",
    /// The game jumped to code Prepare didn't find.
    NotPrepared = "code not prepared",
    /// Homeport's own program stopped with an error.
    Homeport = "homeport stopped",
    Unknown = "unknown",
});

words!(
    /// Whose code a crash was in.
    Place { Game = "game", Homeport = "homeport", Other = "other" }
);

words!(
    /// The step of Prepare that failed.
    Step {
        Extract = "extract",
        Recompile = "recompile",
        Build = "build",
        Fonts = "fonts",
        Compiler = "compiler",
        Space = "space",
        Shaders = "shaders",
        Modules = "modules",
        TidyUp = "tidy up",
        Other = "other",
    }
);

words!(
    /// Why it failed: the kinds Homeport tells apart itself.
    PrepareError {
        Disk = "disk full",
        Memory = "out of memory",
        Keys = "keys",
        Dump = "dump",
        NotSupported = "not supported",
        NoCompiler = "no compiler",
        CompilerFailed = "compiler failed",
        Other = "other",
    }
);

/// A processor's maker, class and series: never the exact model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Cpu {
    SteamDeck,
    /// Ryzen Z1, Z2 (other handhelds).
    RyzenZ,
    RyzenAi,
    Threadripper,
    /// Class (3, 5, 7, 9) and thousands (5: the 5000 series).
    Ryzen(u8, u8),
    OtherAmd,
    /// Class (3, 5, 7, 9) and generation.
    Core(u8, u8),
    CoreUltra,
    OtherIntel,
    Other,
}

const CLASSES: [u8; 4] = [3, 5, 7, 9];

impl Cpu {
    pub fn all() -> Vec<Cpu> {
        let mut v = vec![Cpu::SteamDeck, Cpu::RyzenZ, Cpu::RyzenAi, Cpu::Threadripper, Cpu::OtherAmd, Cpu::CoreUltra, Cpu::OtherIntel, Cpu::Other];
        for c in CLASSES {
            v.extend((1..=9).map(|s| Cpu::Ryzen(c, s)));
            v.extend((4..=14).map(|g| Cpu::Core(c, g)));
        }
        v
    }

    fn text(self) -> String {
        match self {
            Cpu::SteamDeck => "Steam Deck".into(),
            Cpu::RyzenZ => "AMD Ryzen Z".into(),
            Cpu::RyzenAi => "AMD Ryzen AI".into(),
            Cpu::Threadripper => "AMD Threadripper".into(),
            Cpu::Ryzen(c, s) => format!("AMD Ryzen {c} {s}000"),
            Cpu::OtherAmd => "other AMD".into(),
            Cpu::Core(c, g) => format!("Intel Core i{c} gen {g}"),
            Cpu::CoreUltra => "Intel Core Ultra".into(),
            Cpu::OtherIntel => "other Intel".into(),
            Cpu::Other => "other".into(),
        }
    }

    /// The entry for the name a processor gives itself.
    pub fn of(name: &str) -> Cpu {
        let known = |c: Cpu| Some(c).filter(|c| Cpu::all().contains(c));
        // The first number after `after`, and how many digits it has.
        let number = |after: &str| -> Option<(u32, usize)> {
            let at = name.find(after)? + after.len();
            let rest = name[at..].trim_start_matches(|c: char| !c.is_ascii_digit());
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            Some((digits.parse().ok()?, digits.len()))
        };
        if name.contains("AMD Custom APU") {
            return Cpu::SteamDeck;
        }
        if name.contains("AMD") {
            if name.contains("Threadripper") {
                return Cpu::Threadripper;
            }
            if name.contains("Ryzen AI") {
                return Cpu::RyzenAi;
            }
            if name.contains("Ryzen Z") {
                return Cpu::RyzenZ;
            }
            return CLASSES
                .iter()
                .find_map(|c| {
                    let (n, len) = number(&format!("Ryzen {c} "))?;
                    known(Cpu::Ryzen(*c, (n / 1000) as u8)).filter(|_| len == 4)
                })
                .unwrap_or(Cpu::OtherAmd);
        }
        if name.contains("Intel") {
            if name.contains("Ultra") {
                return Cpu::CoreUltra;
            }
            return CLASSES
                .iter()
                .find_map(|c| {
                    let (n, len) = number(&format!(" i{c}-"))?;
                    let g = match len {
                        // i7-1065G7: the tenth, in four digits.
                        4 if (1000..1500).contains(&n) => n / 100,
                        4 | 5 => n / 1000,
                        _ => return None,
                    };
                    known(Cpu::Core(*c, g as u8))
                })
                .unwrap_or(Cpu::OtherIntel);
        }
        Cpu::Other
    }

    /// This computer's.
    pub fn here() -> Cpu {
        #[cfg(target_arch = "x86_64")]
        {
            #[allow(unused_unsafe)]
            let ask = |leaf| unsafe { std::arch::x86_64::__cpuid(leaf) };
            if ask(0x8000_0000).eax >= 0x8000_0004 {
                let bytes: Vec<u8> = (0x8000_0002u32..=0x8000_0004)
                    .flat_map(|l| {
                        let r = ask(l);
                        [r.eax, r.ebx, r.ecx, r.edx]
                    })
                    .flat_map(u32::to_le_bytes)
                    .take_while(|b| *b != 0)
                    .collect();
                return Cpu::of(&String::from_utf8_lossy(&bytes));
            }
        }
        #[allow(unreachable_code)]
        Cpu::Other
    }
}

/// The common cards; any other is only its maker's "other".
#[rustfmt::skip]
const CARDS: &[&str] = &[
    "GeForce GTX 960", "GeForce GTX 970", "GeForce GTX 980", "GeForce GTX 980 Ti", "GeForce GTX 1050", "GeForce GTX 1050 Ti",
    "GeForce GTX 1060", "GeForce GTX 1070", "GeForce GTX 1070 Ti", "GeForce GTX 1080", "GeForce GTX 1080 Ti", "GeForce GTX 1650",
    "GeForce GTX 1650 SUPER", "GeForce GTX 1660", "GeForce GTX 1660 SUPER", "GeForce GTX 1660 Ti", "GeForce RTX 2050", "GeForce RTX 2060",
    "GeForce RTX 2060 SUPER", "GeForce RTX 2070", "GeForce RTX 2070 SUPER", "GeForce RTX 2080", "GeForce RTX 2080 SUPER",
    "GeForce RTX 2080 Ti", "GeForce RTX 3050", "GeForce RTX 3050 Ti", "GeForce RTX 3060", "GeForce RTX 3060 Ti", "GeForce RTX 3070",
    "GeForce RTX 3070 Ti", "GeForce RTX 3080", "GeForce RTX 3080 Ti", "GeForce RTX 3090", "GeForce RTX 3090 Ti", "GeForce RTX 4050",
    "GeForce RTX 4060", "GeForce RTX 4060 Ti", "GeForce RTX 4070", "GeForce RTX 4070 SUPER", "GeForce RTX 4070 Ti",
    "GeForce RTX 4070 Ti SUPER", "GeForce RTX 4080", "GeForce RTX 4080 SUPER", "GeForce RTX 4090", "GeForce RTX 5050", "GeForce RTX 5060",
    "GeForce RTX 5060 Ti", "GeForce RTX 5070", "GeForce RTX 5070 Ti", "GeForce RTX 5080", "GeForce RTX 5090", "Radeon RX 470",
    "Radeon RX 480", "Radeon RX 570", "Radeon RX 580", "Radeon RX 590", "Radeon RX 5500 XT", "Radeon RX 5600 XT", "Radeon RX 5700",
    "Radeon RX 5700 XT", "Radeon RX 6400", "Radeon RX 6500 XT", "Radeon RX 6600", "Radeon RX 6600 XT", "Radeon RX 6650 XT",
    "Radeon RX 6700 XT", "Radeon RX 6750 XT", "Radeon RX 6800", "Radeon RX 6800 XT", "Radeon RX 6900 XT", "Radeon RX 6950 XT",
    "Radeon RX 7600", "Radeon RX 7600 XT", "Radeon RX 7700 XT", "Radeon RX 7800 XT", "Radeon RX 7900 GRE", "Radeon RX 7900 XT",
    "Radeon RX 7900 XTX", "Radeon RX 9060 XT", "Radeon RX 9070", "Radeon RX 9070 XT", "Radeon 680M", "Radeon 780M", "Radeon 890M",
    "Radeon Graphics", "Arc A380", "Arc A580", "Arc A750", "Arc A770", "Arc B570", "Arc B580", "Iris Xe Graphics", "UHD Graphics",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Gpu {
    SteamDeck,
    /// Its place in the list, and whether it is the laptop kind.
    Card(u8, bool),
    OtherNvidia,
    OtherAmd,
    OtherIntel,
    Other,
}

impl Gpu {
    pub fn all() -> impl Iterator<Item = Gpu> {
        let cards = (0..CARDS.len() as u8).flat_map(|i| [Gpu::Card(i, false), Gpu::Card(i, true)]);
        [Gpu::SteamDeck, Gpu::OtherNvidia, Gpu::OtherAmd, Gpu::OtherIntel, Gpu::Other].into_iter().chain(cards)
    }

    fn text(self) -> String {
        match self {
            Gpu::SteamDeck => "Steam Deck".into(),
            Gpu::Card(i, laptop) => format!("{}{}", CARDS.get(i as usize).copied().unwrap_or("other"), if laptop { " Laptop" } else { "" }),
            Gpu::OtherNvidia => "other NVIDIA".into(),
            Gpu::OtherAmd => "other AMD".into(),
            Gpu::OtherIntel => "other Intel".into(),
            Gpu::Other => "other".into(),
        }
    }

    /// The entry for the name (and maker's number) the driver gives.
    pub fn of(vendor: u32, name: &str) -> Gpu {
        // The Deck's two chips, as Mesa names them.
        if name.contains("VANGOGH") || name.contains("AMD Custom GPU") {
            return Gpu::SteamDeck;
        }
        let plain = name.replace("(TM)", "").replace("(R)", "");
        let whole = |card: &str| {
            plain.match_indices(card).any(|(at, _)| {
                let next = plain[at + card.len()..].chars().next();
                next.is_none_or(|c| !c.is_ascii_alphanumeric())
            })
        };
        let best = CARDS.iter().enumerate().filter(|(_, c)| whole(c)).max_by_key(|(_, c)| c.len());
        match (best, vendor) {
            (Some((i, _)), _) => Gpu::Card(i as u8, plain.contains("Laptop")),
            (_, 0x10de) => Gpu::OtherNvidia,
            (_, 0x1002) => Gpu::OtherAmd,
            (_, 0x8086) => Gpu::OtherIntel,
            _ => Gpu::Other,
        }
    }
}

/// `Cpu` and `Gpu`: as their words. One this program doesn't know (from a
/// newer Homeport) is read as "other", and not kept.
macro_rules! model {
    ($t:ty, $all:expr, $other:expr) => {
        impl std::fmt::Display for $t {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.text())
            }
        }
        impl Serialize for $t {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(&self.text())
            }
        }
        impl<'de> Deserialize<'de> for $t {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let t = word(d)?;
                Ok($all.into_iter().find(|v| v.text() == t).unwrap_or($other))
            }
        }
    };
}
model!(Cpu, Cpu::all(), Cpu::Other);
model!(Gpu, Gpu::all(), Gpu::Other);

/// Homeport's version, three numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Version(pub u8, pub u8, pub u8);

impl Version {
    /// "0.4.3"; what follows the numbers ("-test") isn't kept.
    pub fn of(text: &str) -> Option<Version> {
        let mut n = text.split('.').map(|p| p.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u8>().ok());
        Some(Version(n.next()??, n.next()??, n.next()??))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

impl Serialize for Version {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let t = word(d)?;
        Version::of(&t).filter(|v| v.to_string() == t).ok_or_else(|| D::Error::custom("not a version"))
    }
}

/// A game and update of the supported table, or "other": which one isn't
/// said. Of a collection, the collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Game {
    title: u64,
    version: Option<u32>,
}

impl Game {
    pub const OTHER: Game = Game { title: 0, version: None };

    pub fn of(title: u64, version: u32) -> Game {
        match support::tested(title).filter(|_| support::is_supported(title)) {
            Some(t) => Game { title, version: t.shown(version).map(|_| version) },
            None => Game::OTHER,
        }
    }

    /// The name in the table, for people.
    pub fn name(self) -> &'static str {
        let id = format!("{:016x}", self.title);
        support::SUPPORTED.iter().find(|(t, _)| *t == id).map_or("Other game", |(_, n)| *n)
    }

    pub fn update(self) -> &'static str {
        self.version.and_then(|v| support::tested(self.title)?.shown(v)).unwrap_or("other")
    }
}

#[derive(Serialize)]
struct GameOut {
    id: String,
    update: &'static str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GameIn {
    #[serde(deserialize_with = "word")]
    id: String,
    #[serde(deserialize_with = "word")]
    update: String,
}

impl Serialize for Game {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let id = if self.title == 0 { "other".into() } else { format!("{:016x}", self.title) };
        GameOut { id, update: self.update() }.serialize(s)
    }
}

impl<'de> Deserialize<'de> for Game {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let g = GameIn::deserialize(d)?;
        // A game or update this program's table doesn't have yet: "other".
        let Some(t) = u64::from_str_radix(&g.id, 16).ok().filter(|_| g.id.len() == 16).and_then(support::tested) else { return Ok(Game::OTHER) };
        let version = t.allowed().into_iter().find(|(_, shown)| *shown == g.update).map(|(n, _)| n);
        Ok(Game { version, ..Game::of(t.title_id, 0) })
    }
}

/// Where in the code: an address inside the game or inside Homeport's own
/// program, as those are on every computer (not where they were loaded).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Address(pub u64);

const MAX_ADDRESS: u64 = 1 << 40;

impl Serialize for Address {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{:x}", self.0))
    }
}

impl<'de> Deserialize<'de> for Address {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let t = word(d)?;
        let a = u64::from_str_radix(&t, 16).ok().filter(|a| *a < MAX_ADDRESS && format!("{a:x}") == t);
        a.map(Address).ok_or_else(|| D::Error::custom("not an address"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Crash {
    pub kind: CrashKind,
    #[serde(rename = "in")]
    pub place: Place,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<Address>,
}

impl Crash {
    pub fn new(kind: CrashKind, place: Place, address: Option<u64>) -> Crash {
        // Someone else's program (a driver): only that it was one.
        let address = address.filter(|a| place != Place::Other && *a < MAX_ADDRESS).map(Address);
        Crash { kind, place, address }
    }
}

/// How a session ran. The game's program writes this in a file on this
/// computer while it plays (`SWRC_SESSION_STATS`); Homeport adds the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Run {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu: Option<Gpu>,
    /// The driver's main version: 566 (NVIDIA), 25 (Mesa).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale_percent: Option<u16>,
    /// The rate the game aims at, and how it did (whole seconds).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub normal_fps: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps_median: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps_p10: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps_lowest: Option<u16>,
    /// Of the time played: below 90% of the normal rate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub below_90_percent: Option<u16>,
    pub freezes: u32,
    pub longest_freeze_ms: u32,
    pub shaders_made: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_memory_mb: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_picture_s: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    pub minutes: u32,
    /// Whether any mod was on (never which, or how many).
    pub mods: bool,
    pub run: Run,
    pub end: End,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crash: Option<Crash>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Failure {
    pub step: Step,
    pub error: PrepareError,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prepare {
    pub minutes: u32,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<Failure>,
}

/// Everything that is sent, once per session or Prepare.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub v: u8,
    pub homeport: Version,
    pub system: System,
    pub cpu: Cpu,
    pub memory_gb: u32,
    pub game: Game,
    /// One of the two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Session>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepare: Option<Prepare>,
}

fn nearest(n: u32, step: u32) -> u32 {
    n.saturating_add(step / 2) / step * step
}

/// Two digits, the rest zeros: 1234 is 1200.
fn two_digits(n: u32) -> u32 {
    let mut step = 1;
    while n / step >= 100 {
        step *= 10;
    }
    n / step * step
}

impl Run {
    fn rounded(self) -> Run {
        let fps = |f: Option<u16>| f.map(|f| f.min(240));
        Run {
            driver: self.driver.map(|d| d.min(9999)),
            scale_percent: self.scale_percent.map(|s| nearest(s as u32, 25).clamp(25, 400) as u16),
            normal_fps: fps(self.normal_fps),
            fps_median: fps(self.fps_median),
            fps_p10: fps(self.fps_p10),
            fps_lowest: fps(self.fps_lowest),
            below_90_percent: self.below_90_percent.map(|p| p.min(100)),
            freezes: two_digits(self.freezes.min(1000)),
            longest_freeze_ms: match self.longest_freeze_ms.min(30_000) {
                n if n < 2000 => nearest(n, 100),
                n => nearest(n, 1000),
            },
            shaders_made: two_digits(self.shaders_made.min(10_000)),
            gpu_memory_mb: self.gpu_memory_mb.map(|m| nearest(m.min(32 << 10), 512)),
            first_picture_s: self.first_picture_s.map(|s| match s.min(300) {
                n if n <= 20 => n,
                n if n < 60 => nearest(n, 5),
                n => nearest(n, 10),
            }),
            ..self
        }
    }
}

impl Report {
    /// The memory class of a computer with `gb` GB: 8, 16, 32 or 64.
    pub fn memory_class(gb: u32) -> u32 {
        match gb {
            0..=11 => 8,
            12..=23 => 16,
            24..=47 => 32,
            _ => 64,
        }
    }

    /// The report as it is sent: every number coarse enough to say little
    /// about whose it is.
    pub fn rounded(self) -> Report {
        Report {
            memory_gb: Self::memory_class(self.memory_gb),
            session: self.session.map(|s| Session {
                minutes: nearest(s.minutes, 5).min(240),
                run: s.run.rounded(),
                crash: s.crash.filter(|_| s.end == End::Crashed).map(|c| Crash::new(c.kind, c.place, c.address.map(|a| a.0))),
                ..s
            }),
            prepare: self.prepare.map(|p| Prepare {
                minutes: if p.minutes <= 30 { p.minutes } else { nearest(p.minutes, 5).min(600) },
                failed: p.failed.filter(|_| !p.ok),
                ..p
            }),
            ..self
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.rounded()).unwrap_or_default()
    }

    /// A report off the wire: only the fields above, only values this
    /// program would send itself.
    pub fn parse(body: &[u8]) -> Result<Report, &'static str> {
        if body.len() > MAX_BYTES {
            return Err("too large");
        }
        let r: Report = serde_json::from_slice(body).map_err(|_| "not a report")?;
        if r.v != FORMAT {
            return Err("another format");
        }
        if r.session.is_some() == r.prepare.is_some() {
            return Err("one session or one Prepare");
        }
        if r.rounded() != r {
            return Err("numbers out of range");
        }
        Ok(r)
    }

    /// The example the question shows: this computer's own kind, a made-up
    /// session of Pokémon Shield.
    pub fn example(homeport: Version, system: System, cpu: Cpu, memory_gb: u32) -> Report {
        let deck = system == System::SteamDeck;
        Report {
            v: FORMAT,
            homeport,
            system,
            cpu,
            memory_gb,
            game: Game::of(0x01008db008c2c000, 458752),
            session: Some(Session {
                minutes: 45,
                mods: false,
                run: Run {
                    gpu: Some(if deck { Gpu::SteamDeck } else { Gpu::of(0x10de, "GeForce RTX 3070") }),
                    driver: Some(if system == System::Windows { 566 } else { 25 }),
                    mode: Some(if deck { Mode::Handheld } else { Mode::Docked }),
                    scale_percent: Some(100),
                    normal_fps: Some(30),
                    fps_median: Some(30),
                    fps_p10: Some(29),
                    fps_lowest: Some(14),
                    below_90_percent: Some(3),
                    freezes: 2,
                    longest_freeze_ms: 600,
                    shaders_made: 12,
                    gpu_memory_mb: Some(2560),
                    first_picture_s: Some(9),
                },
                end: End::Crashed,
                crash: Some(Crash::new(CrashKind::BadMemory, Place::Game, Some(0x800_1234))),
            }),
            prepare: None,
        }
        .rounded()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> Report {
        Report::example(Version(0, 4, 3), System::Windows, Cpu::Ryzen(7, 5), 32)
    }

    /// Fails to compile if a report could hold a `String` (not `Copy`).
    #[test]
    fn a_report_cannot_hold_text() {
        fn no_text<T: Copy + 'static>() {}
        no_text::<Report>();
        // Nor may a borrowed text be added: every field's type is listed.
        let Report { v, homeport, system, cpu, memory_gb, game, session, prepare } = example();
        let _: (u8, Version, System, Cpu, u32, Game, Option<Session>, Option<Prepare>) = (v, homeport, system, cpu, memory_gb, game, session, prepare);
        let Session { minutes, mods, run, end, crash } = session.unwrap();
        let _: (u32, bool, Run, End, Option<Crash>) = (minutes, mods, run, end, crash);
    }

    #[test]
    fn a_hostile_name_picks_other_and_is_never_sent() {
        for bad in ["Zebedee's PC", r"C:\Users\zebedee\NVIDIA", "GeForce RTX 3070zebedee", "AMD Ryzen 7 zebedee", "Intel zebedee i7-zebedee", "RTX\",\"name\":\"zebedee"] {
            let mut r = example();
            r.cpu = Cpu::of(bad);
            r.session.as_mut().unwrap().run.gpu = Some(Gpu::of(0x10de, bad));
            r.homeport = Version::of(&format!("0.4.3-{bad}")).unwrap();
            let json = r.to_json().to_ascii_lowercase();
            assert!(!json.contains("zebedee") && !json.contains("users"), "{json}");
            assert!(json.contains("\"other nvidia\""), "{json}");
        }
        assert_eq!(Version::of("zebedee"), None);
        // A game not in the table, and an update not in it.
        assert_eq!(Game::of(0x0100_dead_beef_0000, 0), Game::OTHER);
        assert_eq!(Game::of(0x01008db008c2c000, 77).update(), "other");
    }

    #[test]
    fn names_find_their_place_in_the_lists() {
        for (name, want) in [
            ("AMD Ryzen 7 5800X3D 8-Core Processor", "AMD Ryzen 7 5000"),
            ("AMD Ryzen 5 PRO 4650U with Radeon Graphics", "AMD Ryzen 5 4000"),
            ("AMD Ryzen Z1 Extreme", "AMD Ryzen Z"),
            ("AMD Ryzen AI 9 HX 370 w/ Radeon 890M", "AMD Ryzen AI"),
            ("AMD Custom APU 0405", "Steam Deck"),
            ("AMD FX(tm)-8350 Eight-Core Processor", "other AMD"),
            ("12th Gen Intel(R) Core(TM) i7-12700K", "Intel Core i7 gen 12"),
            ("Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz", "Intel Core i5 gen 8"),
            ("Intel(R) Core(TM) i7-1065G7 CPU @ 1.30GHz", "Intel Core i7 gen 10"),
            ("Intel(R) Core(TM) Ultra 7 155H", "Intel Core Ultra"),
            ("Intel(R) Xeon(R) CPU E5-2670", "other Intel"),
            ("VirtualApple", "other"),
        ] {
            assert_eq!(Cpu::of(name).to_string(), want, "{name}");
        }
        for (vendor, name, want) in [
            (0x10de, "NVIDIA GeForce RTX 4070 Ti SUPER", "GeForce RTX 4070 Ti SUPER"),
            (0x10de, "NVIDIA GeForce RTX 4070 Laptop GPU", "GeForce RTX 4070 Laptop"),
            (0x10de, "NVIDIA TITAN V", "other NVIDIA"),
            (0x1002, "AMD Radeon RX 6600 XT (RADV NAVI23)", "Radeon RX 6600 XT"),
            (0x1002, "AMD Radeon RX 6600M", "other AMD"),
            (0x1002, "AMD Custom GPU 0405 (RADV VANGOGH)", "Steam Deck"),
            (0x1002, "AMD Radeon(TM) Graphics", "Radeon Graphics"),
            (0x8086, "Intel(R) Arc(TM) A770 Graphics", "Arc A770"),
            (0x10005, "llvmpipe (LLVM 17.0.6, 256 bits)", "other"),
        ] {
            assert_eq!(Gpu::of(vendor, name).to_string(), want, "{name}");
        }
        let _ = Cpu::here();
    }

    #[test]
    fn what_is_sent_is_read_back_and_small() {
        let r = example();
        let json = r.to_json();
        assert!(json.len() < 800, "{}", json.len());
        assert_eq!(Report::parse(json.as_bytes()), Ok(r));
        assert!(json.contains("\"mods\":false") && json.contains(r#""address":"8001234""#));
        // Every word of every list comes back as itself.
        for c in Cpu::all() {
            assert_eq!(serde_json::from_str::<Cpu>(&serde_json::to_string(&c).unwrap()).unwrap(), c);
        }
        for g in Gpu::all() {
            assert_eq!(serde_json::from_str::<Gpu>(&serde_json::to_string(&g).unwrap()).unwrap(), g);
        }
        // Every supported game and version too.
        for t in support::TESTED {
            for (v, _) in t.allowed() {
                let g = Game::of(t.title_id, v);
                assert_ne!(g.update(), "other");
                assert_eq!(serde_json::from_str::<Game>(&serde_json::to_string(&g).unwrap()).unwrap(), g);
            }
        }
        let p = Report { session: None, prepare: Some(Prepare { minutes: 47, ok: false, failed: Some(Failure { step: Step::Build, error: PrepareError::Disk }) }), ..r };
        assert_eq!(Report::parse(p.to_json().as_bytes()), Ok(p.rounded()));
    }

    #[test]
    fn the_server_refuses_everything_else() {
        let good = example().to_json();
        let refused = |from: &str, to: &str| {
            assert!(good.contains(from), "{from}");
            assert!(Report::parse(good.replacen(from, to, 1).as_bytes()).is_err(), "{to}");
        };
        refused("\"v\":1", "\"v\":2");
        refused("\"v\":1", "\"v\":1,\"user\":\"zebedee\"");
        refused("\"mods\":false", "\"mods\":\"No name\"");
        refused("\"minutes\":45", "\"minutes\":46");
        refused("\"minutes\":45", "\"minutes\":-5");
        refused("\"fps_median\":30", "\"fps_median\":999");
        refused("\"freezes\":2", "\"freezes\":2,\"note\":\"hi\"");
        refused("\"end\":\"crashed\"", "\"end\":\"closed\"");
        refused("\"end\":\"crashed\"", "\"end\":\"@everyone\"");
        refused("\"in\":\"game\"", "\"in\":\"other\"");
        refused("8001234", "zebedee");
        refused("8001234", "08001234");
        refused("0.4.3", "0.4.3-zebedee");
        refused("\"memory_gb\":32", "\"memory_gb\":31");
        refused("GeForce RTX 3070", "@everyone <b>");
        assert!(Report::parse(&vec![b' '; MAX_BYTES + 1]).is_err());
        assert!(Report::parse(b"{}").is_err());
        // A plain word a list doesn't have: "other", the word not kept.
        let r = Report::parse(good.replace("GeForce RTX 3070", "GeForce RTX 6070").as_bytes()).unwrap();
        assert_eq!(r.session.unwrap().run.gpu, Some(Gpu::Other));
    }

    #[test]
    fn numbers_are_rounded() {
        let mut r = example();
        r.memory_gb = 31;
        let s = r.session.as_mut().unwrap();
        s.minutes = 1000;
        s.run.shaders_made = 1234;
        s.run.longest_freeze_ms = 7_400;
        s.run.gpu_memory_mb = Some(3000);
        s.run.first_picture_s = Some(23);
        s.run.scale_percent = Some(133);
        let s = r.rounded().session.unwrap();
        assert_eq!((r.rounded().memory_gb, s.minutes, s.run.shaders_made, s.run.longest_freeze_ms), (32, 240, 1200, 7000));
        assert_eq!((s.run.gpu_memory_mb, s.run.first_picture_s, s.run.scale_percent), (Some(3072), Some(25), Some(125)));
        // Rounding again changes nothing, whatever the number.
        for n in 0..40_000 {
            let mut r = example();
            r.memory_gb = n;
            let s = r.session.as_mut().unwrap();
            (s.minutes, s.run.freezes, s.run.longest_freeze_ms, s.run.shaders_made) = (n, n, n, n);
            (s.run.gpu_memory_mb, s.run.first_picture_s, s.run.scale_percent) = (Some(n), Some(n), Some(n.min(65535) as u16));
            let r = r.rounded();
            assert_eq!(r.rounded(), r, "{n}");
        }
    }
}
