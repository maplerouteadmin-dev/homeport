//! For the Homeport team's stats channel: next to each failure, what the
//! player was told (in short, as swrc-gui's advice.rs says it) and what
//! most likely fixes it, or what we should do. From the report's fixed
//! words only: nothing a sender writes gets in.

use crate::gamestats::{Code, CrashKind, PrepareError as P, Step};

/// What the player was told, and the likely fix / what we should do.
pub struct Hint {
    pub told: &'static str,
    pub fix: &'static str,
}

const fn h(told: &'static str, fix: &'static str) -> Hint {
    Hint { told, fix }
}

/// A Prepare's failure.
pub fn failure(step: Step, error: P, code: Option<Code>) -> Hint {
    match error {
        P::NotEnoughSpace => h("not enough space (sizes shown); free it or choose another drive", "player: free space. Us: nothing, unless the estimate is off"),
        P::Disk => h("drive filled up mid-step", "player: free space. Us: check if the space estimate is too low for this game"),
        P::Memory if code == Some(Code::Sigkill) => h("out of memory (killed), with memory numbers; close apps, add swap", "player: swap/close apps. Us: if common for this game, cut the step's peak memory"),
        P::Memory => h("out of memory, with memory numbers; close apps, page file/swap", "player: page file/swap. Us: if common for this game, cut the step's peak memory"),
        P::Keys if step == Step::Fonts => h("keys older than the firmware; dump keys again", "player: newer keys"),
        P::Keys => h("keys too old (generation needed vs. had); dump keys again", "player: newer keys"),
        P::Dump => h("dump couldn't be read; copy/dump again", "player: new dump. Us: ask for the log if it plays in an emulator"),
        P::NotSupported => h("game not supported; ask in #game-requests", "us: count the requests for this title id"),
        P::WrongUpdate => h("needs update X, has Y; add the supported update", "player: supported update. Us: consider supporting this version if common"),
        P::MissingUpdate => h("needs update X, has none; dump and add it", "player: add the update"),
        P::WrongBuild => h("version right, build differs; dump again unchanged", "player: clean dump. Us: new revision of the game? check the build id"),
        P::DumpDamaged => h("checksums don't match (where shown); same release? copy again", "player: copy again. Us: if several players, check our reader for this game"),
        P::WrongFile => h("a file isn't what it was chosen as (update as game, other game's DLC...)", "player: choose the right file. Us: GUI could catch it before Prepare"),
        P::DumpNotFound => h("game file can't be opened (named); connect the drive / choose again", "player: drive or file moved"),
        P::Unreadable => h("drive read error (CRC/IO); check the drive, copy elsewhere", "player: failing drive or card"),
        P::NoWriteAccess => h("can't write the games folder; choose another folder / allow access", "player: folder permissions. Us: check the GUI's folder pick"),
        P::CompilerSetup => setup(code),
        P::NoCompiler => h("no C compiler; install steps for the OS", "player: install. Us: if repeated, the setup flow is broken"),
        P::CompilerCrashed => h("compiler crashed (Homeport side); prepare again, send the log", "us: read the log; often memory, else a compiler bug on this file"),
        P::CompilerFailed => h("build failed, cause unknown; prepare again, send the log", "us: bug: the C didn't compile (see the file number)"),
        P::HomeportCrashed => h("Homeport crashed (a bug); prepare again, send the log", "us: bug in swrc at this step; ask for the log"),
        P::Killed => h("stopped from outside; prepare again", "player: nothing needed, unless it repeats"),
        P::NoFirmware => h("no console firmware found for the fonts; install it in an emulator or choose it", "player: firmware"),
        P::NoFonts => h("firmware has no fonts; install the whole firmware", "player: full firmware"),
        P::FirmwareUnreadable => h("firmware can't be read/opened; permissions or reinstall", "player: firmware access. Us: new firmware format?"),
        P::CopyFailed => h("fonts couldn't be copied into the game folder", "player: folder permissions"),
        P::Cancelled => h("(pressed Cancel)", "nothing"),
        P::Other => h("Homeport doesn't know why; asked for the log", "us: unknown failure: read the log, add a reason"),
    }
}

/// Windows' automatic compiler setup failed: by the part that failed
/// (0.4.10 on; before, "exit 1" for all of them).
fn setup(code: Option<Code>) -> Hint {
    use Code as C;
    match code {
        Some(C::SetupDeclined) => h("Windows' prompt was declined; prepare again and choose Yes", "player: allow the prompt"),
        Some(C::SetupBusy | C::SetupWaited) => h("another installer was running; let it finish or restart", "player: wait/restart"),
        Some(C::SetupDownload) => h("installer download failed; check internet/proxy/security program", "player: connection. Us: if many, aka.ms link or proxy issue"),
        Some(C::SetupNetwork) => h("installer couldn't download its files; check internet", "player: connection"),
        Some(C::SetupUnsigned) => h("download not signed by Microsoft; other connection or install by hand", "player: proxy/filter. Us: check the bootstrapper link"),
        Some(C::SetupNoStart) => h("installer didn't start; restart, check security program", "us: read the log (PowerShell's reason); AV or policy?"),
        Some(C::SetupDisk) => h("C: full during the install; free about 7 GB", "player: free space"),
        Some(C::SetupRestart) => h("installed, restart Windows", "player: restart"),
        Some(C::SetupNoSdk) => h("Build Tools there, Windows SDK missing; tick it in VS Installer", "player: add the SDK. Us: could add the SDK component ourselves"),
        Some(C::SetupNoEffect) => h("installer done, compiler still broken; restart, then Repair", "us: read the log (the compiler check's words)"),
        Some(C::SetupInstaller) => h("installer failed (its code); restart, else install by hand", "us: look up the installer's exit code"),
        Some(C::Io | C::Crc | C::ReadOnly | C::Denied) => h("the compiler (or its box) couldn't start: file error; restart, repair", "us: read the log"),
        _ => h("compiler setup failed, no part named (before 0.4.10 / Linux box); install steps", "us: ask for the log"),
    }
}

/// A game's crash.
pub fn crash(kind: CrashKind) -> Hint {
    match kind {
        CrashKind::NotPrepared => h("reached code not prepared; Prepare again", "us: the recompile missed code (check the address)"),
        CrashKind::GraphicsMemory => h("graphics memory nearly full: closed before a freeze", "us: graphics memory use too high on this device"),
        CrashKind::OutOfMemory => h("out of memory while playing", "player: close apps. Us: leak? check the session length"),
        CrashKind::GameStopped => h("the game stopped itself; send the log", "us: a service or check that differs from a Switch"),
        CrashKind::Homeport => h("Homeport stopped with an error; send the log", "us: bug in the runtime"),
        CrashKind::GpuLost => h("the graphics card stopped working (GPU lost); update the driver", "us: a draw the driver can't take; read the log's GPU trail"),
        _ => h("the game crashed; start again, send the log", "us: bug: see the address and trace"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_reason_has_a_short_hint() {
        for e in super::P::ALL {
            let h = super::failure(super::Step::Build, *e, None);
            assert!(!h.told.is_empty() && h.told.len() < 100 && h.fix.len() < 100, "{e:?}");
        }
        // Each part of the compiler setup that can fail has its own words.
        let setup: Vec<&str> = super::Code::ALL.iter().filter(|c| c.text().starts_with("setup ")).map(|c| super::failure(super::Step::Compiler, super::P::CompilerSetup, Some(*c)).told).collect();
        assert!(setup.len() >= 12 && setup.iter().all(|t| t.len() < 100 && !t.contains("no C compiler")), "{setup:?}");
        for k in super::CrashKind::ALL {
            assert!(!super::crash(*k).told.is_empty());
        }
    }
}
