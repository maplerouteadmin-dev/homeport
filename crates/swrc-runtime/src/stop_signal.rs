//! Asked to stop from outside: SIGTERM, SIGINT or SIGHUP (Linux: Steam's
//! "Exit game" sends SIGTERM to the game's process group, then SIGKILL a
//! while later), or on Windows the console's Ctrl+C, Ctrl+Break or close.
//! Without this the process ended at once, and games that write their save
//! to disk only when they exit (Kingdom Hearts Re:Chain of Memories keeps
//! it in memory for up to ten minutes) lost it. The host polls `count` and
//! closes the game as closing its window does.

use std::sync::atomic::{AtomicU32, Ordering};

static COUNT: AtomicU32 = AtomicU32::new(0);

/// How many stop requests came from outside so far.
pub fn count() -> u32 {
    COUNT.load(Ordering::SeqCst)
}

#[cfg(unix)]
extern "C" fn on_signal(_sig: libc::c_int) {
    // Async-signal-safe: an atomic add only.
    COUNT.fetch_add(1, Ordering::SeqCst);
}

#[cfg(windows)]
unsafe extern "system" fn on_console(kind: u32) -> windows_sys::Win32::Foundation::BOOL {
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT};
    match kind {
        CTRL_C_EVENT | CTRL_BREAK_EVENT => {
            COUNT.fetch_add(1, Ordering::SeqCst);
            1
        }
        CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => {
            COUNT.fetch_add(1, Ordering::SeqCst);
            // The process ends when this returns: the game gets the time
            // the system allows (the host ends the process sooner when
            // the game is done).
            std::thread::sleep(std::time::Duration::from_secs(20));
            1
        }
        _ => 0,
    }
}

/// Installs the handlers (once, before the game starts).
pub fn install() {
    #[cfg(unix)]
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_signal as *const () as usize;
            sa.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(sig, &sa, std::ptr::null_mut());
        }
    }
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(on_console), 1);
    }
}

/// Passes a stop request on to a child process (the next program of a
/// multi-program title, which plays the game while this one waits).
pub fn forward(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
    // Windows: a child shares this console and gets its events itself.
    #[cfg(not(unix))]
    let _ = pid;
}
