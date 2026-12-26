//! Tests that cannot run here (no homebrew test program, no C compiler, no
//! GPU) say so loudly instead of passing quietly.
//!
//! Cargo still counts such a test as passed, so each one also appends a line
//! to the file named by `SWRC_NOT_RUN_LOG` (tools/gate.sh sets it and takes
//! the test out of the passed count). With `SWRC_REQUIRE_HOMEBREW=1` a missing
//! homebrew program or C compiler fails the test instead.

use std::io::Write;

/// Why a test could not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    /// tests/homebrew/<name> has not been built with devkitPro.
    Homebrew,
    /// No C compiler for the recompiled module.
    CCompiler,
    /// No usable Vulkan device (or the device lacks a feature the test needs).
    Gpu,
}

impl Missing {
    pub fn label(self) -> &'static str {
        match self {
            Missing::Homebrew => "homebrew",
            Missing::CCompiler => "c-compiler",
            Missing::Gpu => "gpu",
        }
    }
}

/// Reports the current test as NOT RUN (see the module comment). Panics
/// instead when `SWRC_REQUIRE_HOMEBREW=1` and the missing piece is a homebrew
/// program or the C compiler.
pub fn not_run(missing: Missing, why: &str) {
    let test = std::thread::current().name().unwrap_or("?").to_string();
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let why = why.replace(['\t', '\n', '\r'], " ");
    eprintln!("NOT RUN ({}): {test}: {why}", missing.label());
    if let Some(path) = std::env::var_os("SWRC_NOT_RUN_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "NOT RUN\t{exe}\t{test}\t{}\t{why}", missing.label());
        }
    }
    if missing != Missing::Gpu && std::env::var("SWRC_REQUIRE_HOMEBREW").as_deref() == Ok("1") {
        panic!("NOT RUN ({}) but SWRC_REQUIRE_HOMEBREW=1: {why}", missing.label());
    }
}
