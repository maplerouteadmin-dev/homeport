//! `println!`, `eprintln!` and `eprint!` for the runtime: as the standard
//! ones, but words that can't be written (whoever read them is gone, the
//! disk is full) are lost instead of stopping the game. The standard ones
//! panic then: closing Homeport ended the game it had started.

macro_rules! eprint {
    ($($t:tt)*) => {{
        let _ = ::std::io::Write::write_fmt(&mut ::std::io::stderr(), ::std::format_args!($($t)*));
    }};
}

macro_rules! eprintln {
    () => { eprint!("\n") };
    ($($t:tt)*) => { eprint!("{}\n", ::std::format_args!($($t)*)) };
}

#[allow(unused_macros)]
macro_rules! println {
    () => { println!("") };
    ($($t:tt)*) => {{
        let _ = ::std::io::Write::write_fmt(&mut ::std::io::stdout(), ::std::format_args!("{}\n", ::std::format_args!($($t)*)));
    }};
}

#[cfg(test)]
mod tests {
    /// Both ends of what these print to closed: nothing panics.
    #[test]
    fn a_closed_pipe_does_not_stop_the_game() {
        use std::process::{Command, Stdio};
        const CHILD: &str = "SWRC_TEST_CLOSED_PIPE";
        if let Some(file) = std::env::var_os(CHILD) {
            // Up to here the test harness prints, which needs a reader.
            std::fs::write(std::path::Path::new(&file).with_extension("ready"), b"").unwrap();
            // Its reader is gone by now (the parent makes this file then).
            while !std::path::Path::new(&file).exists() {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            for _ in 0..3 {
                eprintln!("[nvn] presented {} frames", 600);
                eprintln!();
                eprint!("a");
                println!("b {}", 1);
            }
            std::process::exit(7);
        }
        let file = std::env::temp_dir().join(format!("swrc_say_{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["say::tests::a_closed_pipe_does_not_stop_the_game", "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, &file)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let ready = file.with_extension("ready");
        while !ready.exists() && child.try_wait().unwrap().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = std::fs::remove_file(&ready);
        drop((child.stdout.take(), child.stderr.take()));
        std::fs::write(&file, b"").unwrap();
        let code = child.wait().unwrap().code();
        let _ = std::fs::remove_file(&file);
        // (The standard ones end it here with 101.)
        assert_eq!(code, Some(7), "it stopped at a line it couldn't print");
    }
}
