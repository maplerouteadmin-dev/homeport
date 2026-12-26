//! Sends everything the program prints to a file: for launches with no
//! console to read (from Steam, Big Picture or a Steam Deck's Game Mode).
//! On Windows the console window Steam would open is closed too.

use std::path::Path;

/// Points stdout and stderr at `path` (a new file; the one before is kept
/// as `<name>.1.log`, and that one as `<name>.2.log`).
pub fn log_to_file(path: &Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    swrc_profiles::rotate_log(path);
    std::fs::File::create(path)?;
    // At the end of the file, wherever that is: Homeport cuts the middle out
    // of one that grows long.
    redirect(std::fs::OpenOptions::new().append(true).open(path)?)
}

/// Keeps the log this process writes from growing without end, also when the
/// Homeport that started it is gone: `log` (--log), or the file Homeport sent
/// the output to (SWRC_LOG_FILE).
pub fn keep_short(log: Option<&Path>) {
    let Some(path) = log.map(Path::to_path_buf).or_else(|| std::env::var_os("SWRC_LOG_FILE").map(Into::into)) else { return };
    // A later program of its title: the first one, which waits for it, does it.
    if std::env::var_os("SWRC_PROGRAMS_BASE").is_some() {
        return;
    }
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(10));
            swrc_profiles::cut_log(&path, swrc_profiles::LOG_MOST);
        }
    });
}

#[cfg(unix)]
fn redirect(file: std::fs::File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    for target in [1, 2] {
        if unsafe { libc::dup2(file.as_raw_fd(), target) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(windows)]
fn redirect(file: std::fs::File) -> std::io::Result<()> {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::System::Console::{FreeConsole, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
    // Rust looks the handles up on every write, so both now go to the file.
    let h = file.into_raw_handle();
    unsafe {
        SetStdHandle(STD_OUTPUT_HANDLE, h as _);
        SetStdHandle(STD_ERROR_HANDLE, h as _);
        // The console Windows made for this launch is not needed.
        FreeConsole();
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn redirect(_file: std::fs::File) -> std::io::Result<()> {
    Ok(())
}
