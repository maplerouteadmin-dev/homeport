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
pub const CONSENT: u32 = 3;
/// The report's format (`v`).
pub const FORMAT: u8 = 1;
/// Where the server takes reports.
pub const PATH: &str = "/v1/stats";
/// The largest report the server reads.
pub const MAX_BYTES: usize = 2048;

/// Where the server takes a log the player chose to send ("Send the log").
pub const LOG_PATH: &str = "/v1/stats/log";
/// The largest log upload the server reads (the report, the log, JSON's
/// escapes).
pub const MAX_LOG_BYTES: usize = 3 * crate::scrub::MAX_LOG + MAX_BYTES;

/// "Send the log": the report of what failed and the end of the log, as the
/// player saw it before sending (scrubbed: `crate::scrub`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogUpload {
    pub report: Report,
    pub log: String,
}

impl LogUpload {
    /// One off the wire: a report as `Report::parse` takes it, a log of at
    /// most `scrub::MAX_LOG` bytes.
    pub fn parse(body: &[u8]) -> Result<LogUpload, &'static str> {
        if body.len() > MAX_LOG_BYTES {
            return Err("too large");
        }
        let u: LogUpload = serde_json::from_slice(body).map_err(|_| "not a log upload")?;
        Report::parse(serde_json::to_string(&u.report).unwrap_or_default().as_bytes())?;
        if u.log.len() > crate::scrub::MAX_LOG || u.log.trim().is_empty() {
            return Err("no log, or too long");
        }
        Ok(u)
    }
}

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
    // (An apostrophe for "dump can't be opened": 0.4.4 sends it, and the
    // server refused it until 0.4.6's.)
    let plain = t.len() <= 48 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b" .-'".contains(&b));
    if plain { Ok(t) } else { Err(D::Error::custom("not a plain word")) }
}

words!(System { Windows = "windows", Linux = "linux", SteamDeck = "steam deck" });

words!(Mode { Docked = "docked", Handheld = "handheld" });

words!(
    /// The operating system, or the Linux distribution (os-release's ID);
    /// one not in the list is "other". From consent 3 on.
    OsName {
        Windows = "windows",
        SteamOs = "steamos",
        Ubuntu = "ubuntu",
        Debian = "debian",
        Fedora = "fedora",
        Arch = "arch",
        Bazzite = "bazzite",
        CachyOs = "cachyos",
        Mint = "linuxmint",
        Pop = "pop",
        Manjaro = "manjaro",
        EndeavourOs = "endeavouros",
        OpenSuse = "opensuse",
        NixOs = "nixos",
        Nobara = "nobara",
        Zorin = "zorin",
        Gentoo = "gentoo",
        ChimeraOs = "chimeraos",
        Elementary = "elementary",
        Kde = "neon",
        Other = "other",
    }
);

impl OsName {
    /// os-release's ID (or one of its ID_LIKE words).
    pub fn of(id: &str) -> OsName {
        let id = id.trim().trim_matches('"').to_ascii_lowercase();
        let id = match id.as_str() {
            "opensuse-tumbleweed" | "opensuse-leap" | "suse" => "opensuse",
            "archlinux" => "arch",
            "fedora-asahi-remix" => "fedora",
            other => other,
        };
        Self::ALL.iter().copied().find(|o| o.text() == id && *o != OsName::Other).unwrap_or(OsName::Other)
    }
}

/// The system's version: Windows' build number (26100), a distribution's
/// version (24.04, SteamOS 3.7) and Linux's own (6.11). From consent 3 on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Os {
    pub name: OsName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub major: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minor: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_major: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_minor: Option<u16>,
}

impl Os {
    fn rounded(self) -> Os {
        let small = |n: Option<u16>| n.map(|n| n.min(9999));
        Os {
            major: small(self.major),
            minor: small(self.minor),
            build: self.build.map(|b| b.min(999_999)),
            kernel_major: small(self.kernel_major),
            kernel_minor: small(self.kernel_minor),
            ..self
        }
    }

    /// "1.2.3" or "24.04": the first two numbers.
    pub fn two_numbers(text: &str) -> (Option<u16>, Option<u16>) {
        let mut n = text.trim().trim_matches('"').split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).map(|p| p.parse::<u16>().ok());
        (n.next().flatten(), n.next().flatten())
    }
}

words!(
    /// The C compiler a build used (`swrc build` says "Compiler: clang 19.1").
    CompilerKind { Clang = "clang", ClangCl = "clang-cl", Gcc = "gcc", Msvc = "msvc", Other = "other" }
);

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
    /// Out of memory (the system said so when the game ended).
    OutOfMemory = "out of memory",
    /// Homeport closed the game before graphics memory ran out (Steam Deck).
    GraphicsMemory = "graphics memory full",
    /// The graphics driver said the GPU was lost (a driver crash or reset).
    /// Before this, such a stop was sent as "homeport stopped".
    GpuLost = "graphics card lost",
    /// The program aborted (a failed check, a broken heap).
    Aborted = "aborted",
    Unknown = "unknown",
});

/// How many guest return addresses a crash report holds.
pub const TRACE: usize = 6;

words!(
    /// Whose code a crash was in.
    Place { Game = "game", Homeport = "homeport", Other = "other" }
);

words!(
    /// For a crash that isn't the game's: which part of Homeport was at work
    /// (coarse, from the place in Homeport's own code or the thread's job).
    Part {
        Graphics = "graphics",
        Sound = "sound",
        /// Before the game's first picture, in no part named here.
        Startup = "startup",
        Files = "files",
        Input = "input",
        Other = "other",
    }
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
        /// Prepare refused the game or its update (Homeport's own check
        /// before the steps, or swrc's in the disk space and extract steps).
        Version = "version check",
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
        /// The disk space step: the drive is too small for this game
        /// (found before anything is written; "disk full" is a write that
        /// failed).
        NotEnoughSpace = "not enough space",
        /// The game's file (or its update or DLC) isn't there, or can't be
        /// opened: a card or drive not mounted, a file moved.
        DumpNotFound = "dump can't be opened",
        /// The fonts step: no console firmware where Homeport looked (or a
        /// folder without its files).
        NoFirmware = "firmware not found",
        /// The firmware's files open, but none has the fonts.
        NoFonts = "fonts not in firmware",
        /// A font archive of the firmware that couldn't be read.
        FirmwareUnreadable = "firmware unreadable",
        /// The fonts (or system data) couldn't be written to the game's folder.
        CopyFailed = "copy failed",
        /// The version check: a supported game with an update Homeport
        /// doesn't prepare (the report's game has its version number).
        WrongUpdate = "wrong update",
        /// The version check: the game without the update it needs.
        MissingUpdate = "missing update",
        /// The version check: the right version number, but another build
        /// of the game's code.
        WrongBuild = "wrong build",
        /// The dump's contents don't check out (hashes, damaged or cut-short
        /// files): a bad copy or download.
        DumpDamaged = "dump damaged",
        /// A file of another kind or another game where the game (or its
        /// update or DLC) was chosen.
        WrongFile = "wrong file",
        /// The drive couldn't read a file (a read error, a failing card).
        Unreadable = "file unreadable",
        /// The game's folder (or a file in it) couldn't be written: read-only
        /// or not allowed.
        NoWriteAccess = "no write access",
        /// A step's own program (swrc) crashed.
        HomeportCrashed = "homeport crashed",
        /// The C compiler crashed (not an error in the code it was given).
        CompilerCrashed = "compiler crashed",
        /// Installing the C compiler failed.
        CompilerSetup = "compiler setup failed",
        /// Ended by something else on the computer (a signal, the session
        /// ending), not by Homeport or the player.
        Killed = "stopped from outside",
        /// The player pressed Cancel.
        Cancelled = "cancelled",
        Other = "other",
    }
);

words!(
    /// What the system said, where it tells more than the reason: a fixed
    /// list (no number or text of the program's own).
    Code {
        AccessViolation = "access violation",
        StackOverflow = "stack overflow",
        IllegalInstruction = "illegal instruction",
        Division = "division fault",
        Abort = "abort",
        HeapCorruption = "heap corruption",
        Panic = "panic",
        Sigkill = "sigkill",
        Sigterm = "sigterm",
        Sighup = "sighup",
        Sigint = "sigint",
        CtrlC = "ctrl c",
        NoMemory = "no memory status",
        Crc = "crc error",
        Io = "io error",
        CutShort = "file cut short",
        Denied = "access denied",
        ReadOnly = "read-only drive",
        Exit1 = "exit 1",
        Exit2 = "exit 2",
        // The part of Windows' automatic compiler setup (Microsoft's C++
        // Build Tools) that failed, from 0.4.10 on: swrc says it on its
        // "Compiler setup reason:" line (swrc_recomp::compile::SETUP_REASON)
        // with these same words.
        /// Microsoft's installer was still running after 90 minutes.
        SetupWaited = "setup installer still running",
        /// The installer (or winget, or PowerShell) couldn't be started.
        SetupNoStart = "setup installer didn't start",
        /// Microsoft's installer couldn't be downloaded.
        SetupDownload = "setup download failed",
        /// The downloaded installer wasn't signed by Microsoft.
        SetupUnsigned = "setup installer not signed",
        /// Windows' prompt was answered No, or the installer was closed.
        SetupDeclined = "setup declined",
        /// Another installer was running.
        SetupBusy = "setup another installer",
        /// The installer couldn't download its files.
        SetupNetwork = "setup installer offline",
        /// The drive filled up.
        SetupDisk = "setup drive full",
        /// Installed, Windows needs a restart.
        SetupRestart = "setup restart needed",
        /// The installer stopped with another error (its code is `exit`).
        SetupInstaller = "setup installer failed",
        /// The installer finished, and the compiler still lacks the C
        /// library / Windows SDK headers.
        SetupNoSdk = "setup no windows sdk",
        /// The installer finished, and the compiler still doesn't work.
        SetupNoEffect = "setup still not working",
    }
);

/// A processor's maker, class and series: never the exact model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Cpu {
    SteamDeck,
    /// Ryzen Z1, Z2 (other handhelds).
    RyzenZ,
    RyzenAi,
    /// Ryzen AI Max (Strix Halo: the big built-in graphics).
    RyzenAiMax,
    Threadripper,
    /// Class (3, 5, 7, 9) and thousands (5: the 5000 series).
    Ryzen(u8, u8),
    /// Class and hundreds, for three-digit names (2: the 200 series).
    RyzenHundreds(u8, u8),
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
        let mut v = vec![Cpu::SteamDeck, Cpu::RyzenZ, Cpu::RyzenAi, Cpu::RyzenAiMax, Cpu::Threadripper, Cpu::OtherAmd, Cpu::CoreUltra, Cpu::OtherIntel, Cpu::Other];
        for c in CLASSES {
            v.extend((1..=9).map(|s| Cpu::Ryzen(c, s)));
            v.extend((1..=9).map(|h| Cpu::RyzenHundreds(c, h)));
            v.extend((4..=14).map(|g| Cpu::Core(c, g)));
        }
        v
    }

    fn text(self) -> String {
        match self {
            Cpu::SteamDeck => "Steam Deck".into(),
            Cpu::RyzenZ => "AMD Ryzen Z".into(),
            Cpu::RyzenAi => "AMD Ryzen AI".into(),
            Cpu::RyzenAiMax => "AMD Ryzen AI Max".into(),
            Cpu::Threadripper => "AMD Threadripper".into(),
            Cpu::Ryzen(c, s) => format!("AMD Ryzen {c} {s}000"),
            Cpu::RyzenHundreds(c, h) => format!("AMD Ryzen {c} {h}00"),
            Cpu::OtherAmd => "other AMD".into(),
            Cpu::Core(c, g) => format!("Intel Core i{c} gen {g}"),
            Cpu::CoreUltra => "Intel Core Ultra".into(),
            Cpu::OtherIntel => "other Intel".into(),
            Cpu::Other => "other".into(),
        }
    }

    /// The entry for the name a processor gives itself (as cpuid and
    /// /proc/cpuinfo's "model name" say it; some, like the Ryzen AI Max's
    /// "AMD RYZEN AI MAX+ 395", in capitals).
    pub fn of(name: &str) -> Cpu {
        let known = |c: Cpu| Some(c).filter(|c| Cpu::all().contains(c));
        let up = name.to_ascii_uppercase();
        // The first number after `after` (in capitals), and how many digits
        // it has.
        let number = |after: &str| -> Option<(u32, usize)> {
            let at = up.find(after)? + after.len();
            let rest = up[at..].trim_start_matches(|c: char| !c.is_ascii_digit());
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            Some((digits.parse().ok()?, digits.len()))
        };
        if up.contains("AMD CUSTOM APU") {
            return Cpu::SteamDeck;
        }
        if up.contains("AMD") {
            if up.contains("THREADRIPPER") {
                return Cpu::Threadripper;
            }
            if up.contains("RYZEN AI MAX") {
                return Cpu::RyzenAiMax;
            }
            if up.contains("RYZEN AI") {
                return Cpu::RyzenAi;
            }
            if up.contains("RYZEN Z") {
                return Cpu::RyzenZ;
            }
            return CLASSES
                .iter()
                .find_map(|c| {
                    let (n, len) = number(&format!("RYZEN {c} "))?;
                    match len {
                        4 => known(Cpu::Ryzen(*c, (n / 1000) as u8)),
                        // Ryzen 7 260: the 200 series.
                        3 => known(Cpu::RyzenHundreds(*c, (n / 100) as u8)),
                        _ => None,
                    }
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
                    let (n, len) = number(&format!(" I{c}-"))?;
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
    // More desktop cards (the plain RX 6700 and 7700 among them).
    "Radeon RX 550", "Radeon RX 560", "Radeon RX Vega 56", "Radeon RX Vega 64", "Radeon VII", "Radeon RX 5500", "Radeon RX 6500",
    "Radeon RX 6700", "Radeon RX 6750 GRE", "Radeon RX 7650 GRE", "Radeon RX 7700", "Radeon RX 9060", "Radeon RX 9070 GRE",
    // Laptop Radeons (named so: no "Laptop" in them).
    "Radeon RX 5500M", "Radeon RX 5600M", "Radeon RX 6500M", "Radeon RX 6550M", "Radeon RX 6600M", "Radeon RX 6650M", "Radeon RX 6700M",
    "Radeon RX 6800M", "Radeon RX 6850M XT", "Radeon RX 6600S", "Radeon RX 6700S", "Radeon RX 6800S", "Radeon RX 7600M", "Radeon RX 7600M XT",
    "Radeon RX 7600S", "Radeon RX 7700S", "Radeon RX 7800M", "Radeon RX 7900M",
    // Built-in Radeons: laptops, desktop APUs, Strix Halo (8060S).
    "Radeon 610M", "Radeon 660M", "Radeon 740M", "Radeon 760M", "Radeon 840M", "Radeon 860M", "Radeon 880M", "Radeon 8040S",
    "Radeon 8050S", "Radeon 8060S", "Radeon Vega 3", "Radeon Vega 6", "Radeon Vega 7", "Radeon Vega 8", "Radeon Vega 10", "Radeon Vega 11",
    // Intel, as Mesa's driver names them too.
    "Arc A310", "Arc A530M", "Arc A550M", "Arc A730M", "Arc A770M", "Arc 130V", "Arc 140V", "Arc Graphics",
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
        // "(TM)" on Windows, "(tm)" in Mesa's names ("Intel(R) Arc(tm) A770
        // Graphics (DG2)").
        let plain = ["(TM)", "(tm)", "(R)", "(r)"].iter().fold(name.to_owned(), |n, mark| n.replace(mark, ""));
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

/// A game and update of the supported table. A game or update the table
/// doesn't have (from consent 2 on): its title ID and version number, and
/// nothing else about it. "other": no game (an old report, or none known).
/// Of a collection, the collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Game {
    title: u64,
    /// A version in the table.
    version: Option<u32>,
    /// The version number when the table doesn't have it (or the game).
    number: Option<u32>,
}

impl Game {
    pub const OTHER: Game = Game { title: 0, version: None, number: None };

    /// `version`: u32::MAX when it isn't known yet.
    pub fn of(title: u64, version: u32) -> Game {
        let number = (version != u32::MAX).then_some(version);
        if title == 0 {
            return Game::OTHER;
        }
        match Self::listed(title).and_then(|t| t.shown(version)) {
            Some(_) => Game { title, version: Some(version), number: None },
            None => Game { title, version: None, number },
        }
    }

    fn listed(title: u64) -> Option<&'static support::Tested> {
        support::tested(title).filter(|_| support::is_supported(title))
    }

    /// The name in the table, for people; else the title ID.
    pub fn name(self) -> String {
        match (self.title, Self::listed(self.title).and_then(|_| support::name(self.title))) {
            (0, _) => "Other game".into(),
            (_, Some(n)) => n.into(),
            (t, None) => format!("Unsupported game {t:016x}"),
        }
    }

    /// The update as players know it; else its number.
    pub fn update(self) -> String {
        if let Some(s) = self.version.and_then(|v| Self::listed(self.title)?.shown(v)) {
            return s.into();
        }
        match (self.number, Self::listed(self.title).is_some()) {
            // The game alone, where it needs an update.
            (Some(0), true) => "1.0.0 (no update)".into(),
            (Some(n), true) => format!("unsupported v{n}"),
            (Some(n), false) => format!("v{n}"),
            (None, _) => "other".into(),
        }
    }
}

#[derive(Serialize)]
struct GameOut {
    id: String,
    update: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GameIn {
    #[serde(deserialize_with = "word")]
    id: String,
    #[serde(deserialize_with = "word")]
    update: String,
    #[serde(default)]
    version: Option<u32>,
}

impl Serialize for Game {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let id = if self.title == 0 { "other".into() } else { format!("{:016x}", self.title) };
        let update = match self.version.and_then(|v| Self::listed(self.title)?.shown(v)) {
            Some(s) => s.into(),
            None => "other".into(),
        };
        GameOut { id, update, version: self.number }.serialize(s)
    }
}

impl<'de> Deserialize<'de> for Game {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let g = GameIn::deserialize(d)?;
        if g.id == "other" {
            return match (g.update.as_str(), g.version) {
                ("other", None) => Ok(Game::OTHER),
                _ => Err(D::Error::custom("no game, but a version")),
            };
        }
        // Only a title ID: 16 hex digits, as Homeport writes them.
        let hex = g.id.len() == 16 && g.id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        let Some(title) = u64::from_str_radix(&g.id, 16).ok().filter(|t| hex && *t != 0) else { return Err(D::Error::custom("not a title ID")) };
        // A number only for a version the sender's table doesn't have.
        if g.version.is_some() && g.update != "other" {
            return Err(D::Error::custom("an update and a version"));
        }
        // An update this program's table doesn't have yet (a newer
        // Homeport's): not known, the word not kept.
        let version = Self::listed(title).and_then(|t| t.allowed().into_iter().find(|(_, shown)| *shown == g.update)).map(|(n, _)| n);
        Ok(Game { title, version, number: if version.is_some() { None } else { g.version } })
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
    /// A crash in the game's code: the guest return addresses that led
    /// there (the game's own code, as numbers). From consent 3 on.
    #[serde(default, skip_serializing_if = "no_trace")]
    pub trace: [Option<Address>; TRACE],
    /// Not the game's crash: which part of Homeport failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<Part>,
}

fn no_trace(t: &[Option<Address>; TRACE]) -> bool {
    t.iter().all(Option::is_none)
}

impl Crash {
    pub fn new(kind: CrashKind, place: Place, address: Option<u64>) -> Crash {
        // Someone else's program (a driver): only that it was one.
        let address = address.filter(|a| place != Place::Other && *a < MAX_ADDRESS).map(Address);
        Crash { kind, place, address, trace: [None; TRACE], part: None }
    }

    /// With the part of Homeport that failed (not for a crash in the game).
    pub fn with_part(self, part: Option<Part>) -> Crash {
        Crash { part: part.filter(|_| self.place != Place::Game), ..self }
    }

    /// With the game's return addresses (only for a crash in the game).
    pub fn with_trace(self, trace: &[u64]) -> Crash {
        let mut t = [None; TRACE];
        if self.place == Place::Game {
            for (slot, a) in t.iter_mut().zip(trace.iter().filter(|a| **a != 0 && **a < MAX_ADDRESS)) {
                *slot = Some(Address(*a));
            }
        }
        Crash { trace: t, ..self }
    }

    /// The kind of crash without its trace (the server's list of kinds seen).
    pub fn kind_only(self) -> Crash {
        Crash { trace: [None; TRACE], ..self }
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
    /// How far the start got (from 0.4.11): where a player who closed the
    /// window before the first picture gave up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<Start>,
}

words!(
    /// The stages of a game's start, in order (`swrc_runtime::startup`).
    StartStage {
        /// The game's code and files loading (no window yet).
        Loading = "loading",
        Window = "window",
        /// Vulkan being set up.
        Graphics = "graphics setup",
        GraphicsReady = "graphics ready",
        /// The first play's graphics work: shaders read, translated and
        /// built before the game can draw.
        ShaderStep = "shader step",
        FirstPicture = "first picture",
    }
);

/// How far a session's start got.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    /// The furthest stage.
    pub stage: StartStage,
    /// Seconds from the start to the first picture, or without one to the
    /// end.
    pub s: u32,
    /// Of them, in the shader step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shader_step_s: Option<u32>,
}

/// Start-up seconds as sent: exact to 20, then to 5, then to 10 (at most
/// 600).
fn start_secs(s: u32) -> u32 {
    match s.min(600) {
        n if n <= 20 => n,
        n if n < 60 => nearest(n, 5),
        n => nearest(n, 10),
    }
}

impl Start {
    fn rounded(self) -> Start {
        Start { s: start_secs(self.s), shader_step_s: self.shader_step_s.map(start_secs), ..self }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    /// 0: under a minute, 1: one to two (from 0.4.6; before, 0 was under
    /// two, or under three); else to the nearest 5, at most 240.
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
    /// Not enough space: what the game needed and the drive had, GB
    /// (rounded: `Failure::rounded`). From consent 2 on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub need_gb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_gb: Option<u32>,
    /// What the system said (a word of `Code`). From 0.4.6 on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<Code>,
    // From consent 3 on: what helps to find out why.
    /// The step's exit code (on Linux a signal is 128 plus its number).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<i32>,
    /// The C compiler of a build, and its main version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiler: Option<CompilerKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiler_major: Option<u16>,
    /// Free memory when it failed, and the least there was during the step
    /// (whole GB).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_free_gb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_low_gb: Option<u32>,
    /// The most memory the step's own program used (whole GB, up): with
    /// "out of memory (sigkill)", how far past the computer's memory it went.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_peak_gb: Option<u32>,
    /// Free space on the drive of the game's folder (rounded as `free_gb`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_free_gb: Option<u32>,
    /// A build: the number of the converted-code file that failed
    /// (swrc_funcs_<n>.c; never its name or folder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<u32>,
}

impl Failure {
    pub fn new(step: Step, error: PrepareError) -> Failure {
        Failure {
            step,
            error,
            need_gb: None,
            free_gb: None,
            code: None,
            exit: None,
            compiler: None,
            compiler_major: None,
            memory_free_gb: None,
            memory_low_gb: None,
            step_peak_gb: None,
            disk_free_gb: None,
            file: None,
        }
    }

    /// Sizes only with "not enough space"; whole GB up to 20, then 5s.
    fn rounded(self) -> Failure {
        let gb = |g: Option<u32>| g.filter(|_| self.error == PrepareError::NotEnoughSpace).map(|g| if g <= 20 { g } else { nearest(g.min(4000), 5) });
        let disk = |g: Option<u32>| g.map(|g| if g <= 20 { g } else { nearest(g.min(4000), 5) });
        Failure {
            need_gb: gb(self.need_gb),
            free_gb: gb(self.free_gb),
            compiler_major: self.compiler_major.map(|m| m.min(999)),
            memory_free_gb: self.memory_free_gb.map(|m| m.min(512)),
            memory_low_gb: self.memory_low_gb.map(|m| m.min(512)),
            step_peak_gb: self.step_peak_gb.map(|m| m.min(512)),
            disk_free_gb: disk(self.disk_free_gb),
            file: self.file.map(|f| f.min(99_999)),
            ..self
        }
    }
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
    /// From consent 3 on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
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
            start: self.start.map(Start::rounded),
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
                minutes: if s.minutes < 2 { s.minutes } else { nearest(s.minutes, 5).min(240) },
                run: s.run.rounded(),
                crash: s.crash.filter(|_| s.end == End::Crashed).map(|c| {
                    let trace: Vec<u64> = c.trace.iter().flatten().map(|a| a.0).collect();
                    Crash::new(c.kind, c.place, c.address.map(|a| a.0)).with_trace(&trace).with_part(c.part)
                }),
                ..s
            }),
            prepare: self.prepare.map(|p| Prepare {
                minutes: if p.minutes <= 30 { p.minutes } else { nearest(p.minutes, 5).min(600) },
                failed: p.failed.filter(|_| !p.ok).map(Failure::rounded),
                ..p
            }),
            os: self.os.map(Os::rounded),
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
            os: Some(match system {
                System::Windows => Os { name: OsName::Windows, major: Some(10), minor: Some(0), build: Some(26100), kernel_major: None, kernel_minor: None },
                System::SteamDeck => Os { name: OsName::SteamOs, major: Some(3), minor: Some(7), build: None, kernel_major: Some(6), kernel_minor: Some(11) },
                System::Linux => Os { name: OsName::Ubuntu, major: Some(24), minor: Some(4), build: None, kernel_major: Some(6), kernel_minor: Some(8) },
            }),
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
                    start: Some(Start { stage: StartStage::FirstPicture, s: 9, shader_step_s: Some(4) }),
                },
                end: End::Crashed,
                crash: Some(Crash::new(CrashKind::BadMemory, Place::Game, Some(0x800_1234)).with_trace(&[0x800_5678, 0x801_0abc, 0x80a_0010])),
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
        let Report { v, homeport, system, cpu, memory_gb, game, os, session, prepare } = example();
        let _: (u8, Version, System, Cpu, u32, Game, Option<Os>, Option<Session>, Option<Prepare>) = (v, homeport, system, cpu, memory_gb, game, os, session, prepare);
        no_text::<Failure>();
        no_text::<Os>();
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
        // A game not in the table, and an update not in it: their numbers.
        assert_eq!(Game::of(0x0100_dead_beef_0000, 0).name(), "Unsupported game 0100deadbeef0000");
        assert_eq!(Game::of(0x01008db008c2c000, 77).update(), "unsupported v77");
        assert_eq!(Game::of(0x01004a4010fea000, 0).update(), "1.0.0 (no update)");
    }

    #[test]
    fn an_unsupported_game_sends_its_title_id_and_version_only() {
        let game_json = |g: Game| {
            let json = Report { game: g, ..example() }.to_json();
            let at = json.find("\"game\":").unwrap();
            (json[at..json[at..].find('}').unwrap() + at + 1].to_owned(), json)
        };
        let back = |json: &str| Report::parse(json.as_bytes()).map(|r| r.game);
        // Not in the table.
        let g = Game::of(0x0100_dead_beef_0000, 65536);
        let (part, json) = game_json(g);
        assert_eq!(part, r#""game":{"id":"0100deadbeef0000","update":"other","version":65536}"#);
        assert_eq!(back(&json), Ok(g));
        assert_eq!((g.name(), g.update()), ("Unsupported game 0100deadbeef0000".to_owned(), "v65536".to_owned()));
        // A supported game, a version not in the table.
        let g = Game::of(0x01008db008c2c000, 77);
        let (part, json) = game_json(g);
        assert_eq!(part, r#""game":{"id":"01008db008c2c000","update":"other","version":77}"#);
        assert_eq!(back(&json), Ok(g));
        assert_eq!((g.name(), g.update()), ("Pokémon Shield".to_owned(), "unsupported v77".to_owned()));
        // A version not known yet: only the title ID.
        let g = Game::of(0x0100_dead_beef_0000, u32::MAX);
        let (part, json) = game_json(g);
        assert_eq!(part, r#""game":{"id":"0100deadbeef0000","update":"other"}"#);
        assert_eq!(back(&json), Ok(g));
        assert_eq!(g.update(), "other");
        // A supported version: as before, no number.
        let (part, _) = game_json(Game::of(0x01008db008c2c000, 458752));
        assert_eq!(part, r#""game":{"id":"01008db008c2c000","update":"1.3.2"}"#);
        // No game: as before.
        let (part, json) = game_json(Game::OTHER);
        assert_eq!(part, r#""game":{"id":"other","update":"other"}"#);
        assert_eq!(back(&json), Ok(Game::OTHER));
        // Anything else is refused: only 16 hex digits and a number.
        let (_, good) = game_json(Game::of(0x0100_dead_beef_0000, 65536));
        let refused = |from: &str, to: &str| {
            assert!(good.contains(from), "{from}");
            let bad = good.replacen(from, to, 1);
            assert!(Report::parse(bad.as_bytes()).is_err(), "{bad}");
        };
        refused("0100deadbeef0000", "0100DEADBEEF0000");
        refused("0100deadbeef0000", "0100deadbeef000");
        refused("0100deadbeef0000", "0100deadbeef00000");
        refused("0100deadbeef0000", "0100deadbeefzzzz");
        refused("0100deadbeef0000", "0000000000000000");
        refused("0100deadbeef0000", "zebedee");
        refused("\"version\":65536", "\"version\":\"65536\"");
        refused("\"version\":65536", "\"version\":-1");
        refused("\"version\":65536", "\"version\":1.5");
        refused("\"version\":65536", "\"version\":4294967296");
        refused("\"version\":65536", "\"version\":65536,\"name\":\"zebedee\"");
        refused("\"update\":\"other\",\"version\":65536", "\"update\":\"1.3.2\",\"version\":65536");
        refused("\"id\":\"0100deadbeef0000\"", "\"id\":\"other\"");
        // A report of 0.4.3 (no version, "other" for a game it doesn't know)
        // is read as before.
        let old = r#"{"v":1,"homeport":"0.4.3","system":"windows","cpu":"other","memory_gb":16,"game":{"id":"other","update":"other"},"prepare":{"minutes":0,"ok":false,"failed":{"step":"extract","error":"not supported"}}}"#;
        assert_eq!(back(old), Ok(Game::OTHER));
        let old = r#"{"v":1,"homeport":"0.4.3","system":"windows","cpu":"other","memory_gb":16,"game":{"id":"01008db008c2c000","update":"1.3.2"},"prepare":{"minutes":3,"ok":true}}"#;
        assert_eq!(back(old), Ok(Game::of(0x01008db008c2c000, 458752)));
        // An update a newer Homeport knows and this table doesn't: not kept.
        let newer = old.replace("1.3.2", "9.9.9");
        let g = back(&newer).unwrap();
        assert_eq!((g.name(), g.update()), ("Pokémon Shield".to_owned(), "other".to_owned()));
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
            (0x1002, "AMD Radeon RX 6600M", "Radeon RX 6600M"),
            (0x1002, "AMD Radeon Pro W6800", "other AMD"),
            (0x1002, "AMD Custom GPU 0405 (RADV VANGOGH)", "Steam Deck"),
            (0x1002, "AMD Radeon(TM) Graphics", "Radeon Graphics"),
            (0x8086, "Intel(R) Arc(TM) A770 Graphics", "Arc A770"),
            (0x10005, "llvmpipe (LLVM 17.0.6, 256 bits)", "other"),
        ] {
            assert_eq!(Gpu::of(vendor, name).to_string(), want, "{name}");
        }
        let _ = Cpu::here();
    }

    /// The names a Linux computer gives: /proc/cpuinfo's "model name" (the
    /// same words as cpuid's) and Mesa's Vulkan drivers ("(RADV <chip>)",
    /// "(tm)" in small letters).
    #[test]
    fn linux_names_find_their_place_too() {
        for (name, want) in [
            ("AMD Ryzen 7 5800X3D 8-Core Processor", "AMD Ryzen 7 5000"),
            ("AMD Ryzen 7 7800X3D 8-Core Processor", "AMD Ryzen 7 7000"),
            ("AMD Ryzen 9 9950X 16-Core Processor", "AMD Ryzen 9 9000"),
            ("AMD Ryzen 7 9800X3D 8-Core Processor", "AMD Ryzen 7 9000"),
            ("AMD Ryzen 5 8600G w/ Radeon 760M Graphics", "AMD Ryzen 5 8000"),
            ("AMD Ryzen 7 8845HS w/ Radeon 780M Graphics", "AMD Ryzen 7 8000"),
            ("AMD Ryzen 5 7600 6-Core Processor", "AMD Ryzen 5 7000"),
            ("AMD Ryzen 7 260 w/ Radeon 780M Graphics", "AMD Ryzen 7 200"),
            ("AMD RYZEN AI MAX+ 395 w/ Radeon 8060S", "AMD Ryzen AI Max"),
            ("AMD Ryzen AI 9 HX 370 w/ Radeon 890M", "AMD Ryzen AI"),
            ("AMD Ryzen Threadripper PRO 7995WX 96-Cores", "AMD Threadripper"),
            ("AMD Athlon Silver 3050U with Radeon Graphics", "other AMD"),
            ("13th Gen Intel(R) Core(TM) i5-13600K", "Intel Core i5 gen 13"),
        ] {
            assert_eq!(Cpu::of(name).to_string(), want, "{name}");
        }
        for (vendor, name, want) in [
            (0x1002, "AMD Radeon RX 6800 (RADV NAVI21)", "Radeon RX 6800"),
            (0x1002, "AMD Radeon RX 6700 (RADV NAVI22)", "Radeon RX 6700"),
            (0x1002, "AMD Radeon RX 7900 XTX (RADV NAVI31)", "Radeon RX 7900 XTX"),
            (0x1002, "AMD Radeon RX 9070 XT (RADV GFX1201)", "Radeon RX 9070 XT"),
            (0x1002, "AMD Radeon RX 6800 XT (RADV NAVI21, LLVM 15.0.7)", "Radeon RX 6800 XT"),
            (0x1002, "AMD Radeon Graphics (RADV RAPHAEL_MENDOCINO)", "Radeon Graphics"),
            (0x1002, "AMD Radeon 780M Graphics (RADV PHOENIX)", "Radeon 780M"),
            (0x1002, "AMD Radeon 760M Graphics (RADV PHOENIX)", "Radeon 760M"),
            (0x1002, "AMD Radeon 8060S Graphics (RADV GFX1151)", "Radeon 8060S"),
            (0x1002, "AMD Radeon Vega 8 Graphics (RADV RAVEN)", "Radeon Vega 8"),
            (0x1002, "AMD Radeon RX 7600S (RADV NAVI33)", "Radeon RX 7600S"),
            (0x1002, "AMD Custom GPU 0932 (RADV VANGOGH)", "Steam Deck"),
            (0x1002, "AMD Unknown (RADV GFX1200)", "other AMD"),
            (0x10de, "NVIDIA GeForce RTX 3060", "GeForce RTX 3060"),
            (0x10de, "NVIDIA GeForce RTX 4060 Laptop GPU", "GeForce RTX 4060 Laptop"),
            (0x8086, "Intel(R) Arc(tm) A770 Graphics (DG2)", "Arc A770"),
            (0x8086, "Intel(R) UHD Graphics 770 (ADL-S GT1)", "UHD Graphics"),
            (0x8086, "Intel(R) Iris(R) Xe Graphics (TGL GT2)", "Iris Xe Graphics"),
            (0x8086, "Intel(R) Graphics (RPL-P)", "other Intel"),
        ] {
            assert_eq!(Gpu::of(vendor, name).to_string(), want, "{name}");
        }
        assert!(CARDS.len() < 255, "a card's place is a u8");
        let mut names = CARDS.to_vec();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), CARDS.len(), "a card listed twice");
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
        let p = Report { session: None, prepare: Some(Prepare { minutes: 47, ok: false, failed: Some(Failure::new(Step::Build, PrepareError::Disk)) }), ..r };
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
    fn exact_reasons_and_codes_are_words_of_the_lists() {
        let f = |step, error, code| Report { session: None, prepare: Some(Prepare { minutes: 4, ok: false, failed: Some(Failure { code, ..Failure::new(step, error) }) }), ..example() };
        let r = f(Step::Recompile, PrepareError::Memory, Some(Code::Sigkill));
        let json = r.to_json();
        assert!(json.contains(r#""failed":{"step":"recompile","error":"out of memory","code":"sigkill"}"#), "{json}");
        assert_eq!(Report::parse(json.as_bytes()), Ok(r));
        for e in PrepareError::ALL {
            let r = f(Step::Version, *e, None);
            assert_eq!(Report::parse(r.to_json().as_bytes()), Ok(r), "{e:?}");
        }
        for c in Code::ALL {
            let r = f(Step::Build, PrepareError::HomeportCrashed, Some(*c));
            assert_eq!(Report::parse(r.to_json().as_bytes()), Ok(r), "{c:?}");
        }
        // 0.4.4's reports (no code) still read; a code or reason not in the
        // lists doesn't.
        let old = f(Step::Space, PrepareError::NotSupported, None).to_json();
        assert!(!old.contains("code") && Report::parse(old.as_bytes()).is_ok());
        assert!(Report::parse(json.replace("sigkill", "sig 9").as_bytes()).is_err());
        assert!(Report::parse(json.replace("sigkill", "C:/Users/zebedee").as_bytes()).is_err());
        assert!(Report::parse(json.replace("\"code\":\"sigkill\"", "\"code\":9").as_bytes()).is_err());
        // Each word is short and plain (the server's word check).
        for t in PrepareError::ALL.iter().map(|e| e.text()).chain(Code::ALL.iter().map(|c| c.text())).chain(Step::ALL.iter().map(|s| s.text())).chain(CrashKind::ALL.iter().map(|k| k.text())) {
            assert!(t.len() <= 48 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b" .-'".contains(&b)), "{t}");
        }
    }

    #[test]
    fn a_log_upload_is_a_report_and_a_short_log() {
        let u = LogUpload { report: example(), log: "── Build ──\nerror: x\n".into() };
        let json = serde_json::to_string(&u).unwrap();
        assert_eq!(LogUpload::parse(json.as_bytes()), Ok(u.clone()));
        let long = LogUpload { log: "x".repeat(crate::scrub::MAX_LOG + 1), ..u.clone() };
        assert!(LogUpload::parse(serde_json::to_string(&long).unwrap().as_bytes()).is_err());
        assert!(LogUpload::parse(json.replace("\"log\"", "\"name\"").as_bytes()).is_err());
        assert!(LogUpload::parse(json.replace("\"memory_gb\":32", "\"memory_gb\":31").as_bytes()).is_err());
        assert!(LogUpload::parse(serde_json::to_string(&LogUpload { log: " \n".into(), ..u }).unwrap().as_bytes()).is_err());
    }

    /// Consent 3: what helps find out why, as numbers and words of lists.
    #[test]
    fn technical_details_are_numbers_and_listed_words() {
        let f = Failure {
            exit: Some(137),
            compiler: Some(CompilerKind::Clang),
            compiler_major: Some(19),
            memory_free_gb: Some(1),
            memory_low_gb: Some(0),
            step_peak_gb: Some(13),
            disk_free_gb: Some(123),
            file: Some(41),
            code: Some(Code::Sigkill),
            ..Failure::new(Step::Build, PrepareError::Memory)
        };
        let r = Report { session: None, prepare: Some(Prepare { minutes: 30, ok: false, failed: Some(f) }), ..example() };
        let json = r.to_json();
        assert!(json.contains(r#""exit":137,"compiler":"clang","compiler_major":19,"memory_free_gb":1,"memory_low_gb":0,"step_peak_gb":13,"disk_free_gb":125,"file":41"#), "{json}");
        assert!(json.contains(r#""os":{"name":"windows","major":10,"minor":0,"build":26100}"#), "{json}");
        let back = Report::parse(json.as_bytes()).unwrap();
        assert_eq!(back.prepare.unwrap().failed.unwrap().disk_free_gb, Some(125));
        assert!(Report::parse(json.replace(r#""compiler":"clang""#, r#""compiler":"zebedee-cc""#).as_bytes()).is_err());
        assert!(Report::parse(json.replace(r#""disk_free_gb":125"#, r#""disk_free_gb":123"#).as_bytes()).is_err(), "unrounded");
        // A game crash's trace: the game's addresses only, at most six.
        let ex = Report::example(Version(0, 4, 5), System::Linux, Cpu::Other, 16);
        let json = ex.to_json();
        assert!(json.contains(r#""address":"8001234","trace":["8005678","8010abc","80a0010",null,null,null]"#), "{json}");
        assert_eq!(Report::parse(json.as_bytes()), Ok(ex));
        assert_eq!(Crash::new(CrashKind::BadMemory, Place::Homeport, Some(5)).with_trace(&[1, 2]).trace, [None; TRACE]);
        assert_eq!(Crash::new(CrashKind::BadMemory, Place::Game, Some(5)).with_trace(&[1, 2, 3, 4, 5, 6, 7, 8]).trace[5], Some(Address(6)));
        // Which part of Homeport failed: only for a crash that isn't the game's.
        let c = Crash::new(CrashKind::GpuLost, Place::Other, None).with_part(Some(Part::Graphics));
        let t = serde_json::to_string(&c).unwrap();
        assert_eq!(t, r#"{"kind":"graphics card lost","in":"other","part":"graphics"}"#);
        assert_eq!(serde_json::from_str::<Crash>(&t).unwrap(), c);
        assert_eq!(Crash::new(CrashKind::BadMemory, Place::Game, Some(5)).with_part(Some(Part::Sound)).part, None);
        assert!(serde_json::from_str::<Crash>(r#"{"kind":"homeport stopped","in":"homeport","part":"zebedee"}"#).is_err());
        assert!(!serde_json::to_string(&Crash::new(CrashKind::Homeport, Place::Homeport, None)).unwrap().contains("part"));
        // ... and it is in the report as sent (rounded keeps it).
        let mut r = Report::example(Version(0, 4, 21), System::Windows, Cpu::Other, 16);
        r.session.as_mut().unwrap().crash = Some(Crash::new(CrashKind::GpuLost, Place::Other, None).with_part(Some(Part::Graphics)));
        let json = r.to_json();
        assert!(json.contains(r#""crash":{"kind":"graphics card lost","in":"other","part":"graphics"}"#), "{json}");
        assert_eq!(Report::parse(json.as_bytes()).unwrap().session.unwrap().crash.unwrap().part, Some(Part::Graphics));
        // os-release's IDs.
        assert_eq!((OsName::of("steamos"), OsName::of("\"opensuse-tumbleweed\""), OsName::of("zebedeeOS"), OsName::of("other")), (OsName::SteamOs, OsName::OpenSuse, OsName::Other, OsName::Other));
        assert_eq!(Os::two_numbers("\"24.04\""), (Some(24), Some(4)));
        assert_eq!(Os::two_numbers("6.11.11-valve12-1-neptune"), (Some(6), Some(11)));
        // A 0.4.4 report (consent 2) still reads.
        let mut old = example();
        old.os = None;
        old.session.as_mut().unwrap().crash = Some(Crash::new(CrashKind::BadMemory, Place::Game, Some(0x800_1234)));
        let json = old.to_json();
        assert!(!json.contains("trace") && !json.contains("\"os\""), "{json}");
        assert_eq!(Report::parse(json.as_bytes()), Ok(old));
    }

    #[test]
    fn a_drive_too_small_says_how_much_roughly() {
        let p = |error, need, free| {
            let r = Report { session: None, prepare: Some(Prepare { minutes: 0, ok: false, failed: Some(Failure { need_gb: need, free_gb: free, ..Failure::new(Step::Space, error) }) }), ..example() };
            let r = Report::parse(r.to_json().as_bytes()).unwrap();
            let f = r.prepare.unwrap().failed.unwrap();
            (f.need_gb, f.free_gb)
        };
        assert_eq!(p(PrepareError::NotEnoughSpace, Some(43), Some(12)), (Some(45), Some(12)));
        assert_eq!(p(PrepareError::NotEnoughSpace, Some(9000), Some(22)), (Some(4000), Some(20)));
        // Only for that error.
        assert_eq!(p(PrepareError::Disk, Some(43), Some(12)), (None, None));
        let good = Report { session: None, prepare: Some(Prepare { minutes: 0, ok: false, failed: Some(Failure { need_gb: Some(45), free_gb: Some(12), ..Failure::new(Step::Space, PrepareError::NotEnoughSpace) }) }), ..example() }.to_json();
        assert!(good.contains(r#""need_gb":45,"free_gb":12"#), "{good}");
        assert!(Report::parse(good.replace("\"need_gb\":45", "\"need_gb\":43").as_bytes()).is_err());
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
        // Short sessions: under a minute, one to two; two is no bucket.
        let short = |m: u32| {
            let mut r = example();
            r.session.as_mut().unwrap().minutes = m;
            r.rounded().session.unwrap().minutes
        };
        assert_eq!([0, 1, 2, 3, 7].map(short), [0, 1, 0, 5, 5]);
        // Rounding again changes nothing, whatever the number.
        for n in 0..40_000 {
            let mut r = example();
            r.memory_gb = n;
            let s = r.session.as_mut().unwrap();
            (s.minutes, s.run.freezes, s.run.longest_freeze_ms, s.run.shaders_made) = (n, n, n, n);
            (s.run.gpu_memory_mb, s.run.first_picture_s, s.run.scale_percent) = (Some(n), Some(n), Some(n.min(65535) as u16));
            s.run.start = Some(Start { stage: StartStage::ShaderStep, s: n, shader_step_s: Some(n) });
            let r = r.rounded();
            assert_eq!(r.rounded(), r, "{n}");
        }
    }

    #[test]
    fn the_start_is_sent_as_a_word_and_coarse_seconds() {
        let mut r = example();
        r.session.as_mut().unwrap().run.start = Some(Start { stage: StartStage::ShaderStep, s: 47, shader_step_s: Some(33) });
        let json = r.to_json();
        assert!(json.contains(r#""start":{"stage":"shader step","s":45,"shader_step_s":35}"#), "{json}");
        let back = Report::parse(json.as_bytes()).expect("taken");
        assert_eq!(back.session.unwrap().run.start.unwrap().stage, StartStage::ShaderStep);
        // Without one (before 0.4.11), as before.
        r.session.as_mut().unwrap().run.start = None;
        assert!(!r.to_json().contains("start"));
        assert_eq!(start_secs(9999), 600);
        for w in StartStage::ALL {
            assert_eq!(serde_json::from_str::<StartStage>(&format!("\"{}\"", w.text())).unwrap(), *w);
        }
    }
}
