//! `println!`, `eprintln!` and `eprint!` for `swrc`. While it plays a game
//! (`playing`), words that can't be written (whoever read them is gone, the
//! disk is full) are lost instead of stopping the game. In its other work
//! they stop it, as the standard ones do: preparing a game doesn't go on
//! unseen once Homeport is gone.

use std::sync::atomic::{AtomicBool, Ordering};

static PLAYING: AtomicBool = AtomicBool::new(false);

/// From here on `swrc` plays a game.
pub fn playing() {
    PLAYING.store(true, Ordering::Relaxed);
}

pub fn check(r: std::io::Result<()>) {
    if let Err(e) = r
        && !PLAYING.load(Ordering::Relaxed)
    {
        panic!("failed printing: {e}");
    }
}

macro_rules! eprint {
    ($($t:tt)*) => { $crate::say::check(::std::io::Write::write_fmt(&mut ::std::io::stderr(), ::std::format_args!($($t)*))) };
}

macro_rules! eprintln {
    () => { eprint!("\n") };
    ($($t:tt)*) => { eprint!("{}\n", ::std::format_args!($($t)*)) };
}

macro_rules! println {
    () => { println!("") };
    ($($t:tt)*) => {
        $crate::say::check(::std::io::Write::write_fmt(&mut ::std::io::stdout(), ::std::format_args!("{}\n", ::std::format_args!($($t)*))))
    };
}
