//! High-level emulation of the Horizon kernel and services for recompiled
//! Switch software. Loads a module built by `swrc build`, gives it a guest
//! address space and answers its system calls and IPC requests.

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
pub mod fontpatch;
pub mod gpu;
pub mod graphics;
pub mod h264;
pub mod hle;
pub mod host;
pub mod input;
pub mod ipc;
pub mod kernel;
pub mod acnh_miles;
pub mod la_jobs;
pub mod options;
pub mod loader;
pub mod logfile;
pub mod memlog;
pub mod memory;
pub mod menu_ui;
pub mod mme;
pub mod movie;
pub mod net;
pub mod nvn;
pub mod party;
pub mod present;
pub mod prompts;
pub mod quirks;
pub mod raster;
pub mod result;
pub mod saveinfo;
pub mod savepicker;
pub mod sched;
pub mod smo;
pub mod services;
pub mod shader;
pub mod stats;
pub mod svc;
pub mod swkbd;
pub mod threads;
pub mod vk;
pub mod vsync;

pub use host::{Error, Outcome, Runtime};
pub use loader::LaunchOptions;
pub use services::HostConfig;
