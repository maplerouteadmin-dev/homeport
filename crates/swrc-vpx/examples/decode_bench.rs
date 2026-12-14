//! Times the decoder on a title's own movie frames.
//!
//!     decode_bench <frames file> [threads (1)] [vp8|vp9 (vp9)] [passes (1)]
//!
//! The file is what `SWRC_MOVIE_DUMP=<file>` makes swrc write: each
//! compressed frame as a little-endian u32 size and its bytes. With one
//! thread the wall time is the decoder's CPU time. `VPX_SIMD_CAPS=0` in the
//! environment makes libvpx use its C functions, for a before/after.

use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(path) = args.get(1) else {
        eprintln!("usage: decode_bench <frames file> [threads] [vp8|vp9] [passes]");
        std::process::exit(2);
    };
    let threads: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1);
    let codec = match args.get(3).map(String::as_str) {
        Some("vp8") => swrc_vpx::Codec::Vp8,
        _ => swrc_vpx::Codec::Vp9,
    };
    let passes: u32 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(1);

    let bytes = std::fs::read(path).unwrap_or_else(|e| {
        eprintln!("{path}: {e}");
        std::process::exit(1);
    });
    let mut frames = Vec::new();
    let mut at = 0;
    while at + 4 <= bytes.len() {
        let n = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        at += 4;
        frames.push(&bytes[at..(at + n).min(bytes.len())]);
        at += n;
    }
    println!(
        "{} frames, {:.1} MB; libvpx {} using {}; {threads} thread(s)",
        frames.len(),
        bytes.len() as f64 / 1e6,
        swrc_vpx::version(),
        swrc_vpx::simd_level()
    );

    for pass in 0..passes {
        let mut d = swrc_vpx::Decoder::new(codec, threads).expect("decoder");
        let (mut pictures, mut errors, mut w, mut h) = (0u64, 0u64, 0, 0);
        let start = Instant::now();
        for f in &frames {
            if d.decode(f).is_err() {
                errors += 1;
            }
            while let Some(p) = d.next_frame() {
                (w, h) = (p.width, p.height);
                pictures += 1;
            }
        }
        let secs = start.elapsed().as_secs_f64();
        println!(
            "pass {pass}: {pictures} pictures ({w}x{h}) in {secs:.3} s: {:.2} ms/frame, {:.1} fps{}",
            secs * 1e3 / pictures.max(1) as f64,
            pictures as f64 / secs,
            if errors > 0 { format!("; {errors} frames failed") } else { String::new() }
        );
    }
}
