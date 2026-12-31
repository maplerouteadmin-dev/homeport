//! High-level emulation of the Horizon kernel and services for recompiled
//! Switch software. Loads a module built by `swrc build`, gives it a guest
//! address space and answers its system calls and IPC requests.

#[macro_use]
mod say;

pub mod aarch32;
pub mod audio;
pub mod calltrace;
pub mod cpu;
pub mod crash;
pub mod devices;
pub mod diff;
pub mod display;
pub mod envs;
pub mod fasthash;
pub mod fiber;
pub mod hagi;
pub mod image;
pub mod fontpatch;
pub mod gpu;
pub mod graphics;
pub mod h264;
pub mod headroom;
pub mod hle;
pub mod host;
pub mod input;
pub mod gyro;
pub mod jit;
pub mod ipc;
pub mod kernel;
pub mod abi32;
pub mod acnh_miles;
pub mod amiibo;
pub mod la_jobs;
pub mod latency;
pub mod totk_pick;
pub mod dread;
pub mod options;
pub mod loader;
pub mod logfile;
pub mod memlog;
pub mod memory;
pub mod menu_ui;
pub mod mme;
pub mod mousecam;
pub mod movie;
pub mod net;
#[doc(hidden)]
pub mod not_run;
pub mod nvn;
pub mod panics;
pub mod padslots;
pub mod party;
pub mod playlock;
pub mod present;
pub mod prompts;
pub mod quirks;
pub mod raster;
pub mod result;
pub mod sampler;
pub mod saveinfo;
pub mod savepicker;
pub mod sched;
pub mod session;
pub mod smo;
pub mod stop_signal;
mod sv_plants;
pub mod services;
pub mod shader;
pub mod shaderbar;
pub mod startup;
pub mod stats;
pub mod suspend;
pub mod svc;
pub mod svc32;
pub mod swkbd;
pub mod threads;
pub mod vk32;
pub mod vkhle;
pub mod vk;
pub mod vsync;
pub mod warmshare;

pub use host::{Error, Outcome, Runtime};
pub use loader::LaunchOptions;
pub use services::HostConfig;

/// For a test that needs the process to itself: runs it again in a process
/// of its own and checks it passed there (true: done, return). A process has
/// one guest memory (its map is published process-wide, for the GPU worker
/// and others) and one GPU device, so a test mapping memory at the same time
/// could hide this one's pages (seen as zeros read back, most of all under
/// load). `path` is the test's full name, without the crate.
#[cfg(test)]
pub(crate) fn ran_alone(path: &str) -> bool {
    const CHILD: &str = "SWRC_TEST_ALONE";
    if std::env::var_os(CHILD).is_some() {
        return false;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([path, "--exact", "--test-threads=1", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && text.contains("1 passed"), "{path} in its own process:\n{text}");
    true
}
