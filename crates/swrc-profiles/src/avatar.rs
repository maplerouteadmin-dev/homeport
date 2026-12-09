//! Profile pictures: a few original animal faces, drawn in code on the
//! profile's colour (a disc, as a console's user icons are round). The same
//! picture is drawn by Homeport's Profiles window, the game window's Who's
//! playing? and the console's user image a game asks for.

/// The pictures, in the order a profile cycles through them.
pub const NAMES: [&str; 8] = ["Cat", "Dog", "Bear", "Rabbit", "Frog", "Penguin", "Owl", "Fox"];

/// How many pictures there are.
pub const COUNT: u8 = NAMES.len() as u8;

#[derive(Clone, Copy)]
enum Shape {
    /// Centre and radii (an ellipse; a circle when equal).
    Ellipse(f32, f32, f32, f32),
    Tri([(f32, f32); 3]),
}

use Shape::{Ellipse, Tri};

fn circle(x: f32, y: f32, r: f32) -> Shape {
    Ellipse(x, y, r, r)
}

impl Shape {
    fn contains(self, x: f32, y: f32) -> bool {
        match self {
            Ellipse(cx, cy, rx, ry) => {
                let (dx, dy) = ((x - cx) / rx, (y - cy) / ry);
                dx * dx + dy * dy <= 1.0
            }
            Tri([a, b, c]) => {
                let side = |p: (f32, f32), q: (f32, f32)| (q.0 - p.0) * (y - p.1) - (q.1 - p.1) * (x - p.0);
                let (d1, d2, d3) = (side(a, b), side(b, c), side(c, a));
                let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
                let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
                !(neg && pos)
            }
        }
    }

    /// The same shape mirrored left to right.
    fn mirror(self) -> Shape {
        match self {
            Ellipse(cx, cy, rx, ry) => Ellipse(-cx, cy, rx, ry),
            Tri(p) => Tri(p.map(|(x, y)| (-x, y))),
        }
    }
}

const INK: u32 = 0x262626;
const WHITE: u32 = 0xfafafa;
const PINK: u32 = 0xf2a0b0;
const CREAM: u32 = 0xf6e3c4;
const BEAK: u32 = 0xf0a028;

/// A face's shapes, back to front, in coordinates where the disc is the
/// unit circle (y down). Shapes given for the left side are mirrored too.
fn face(kind: u8) -> Vec<(Shape, u32)> {
    let mut v: Vec<(Shape, u32)> = Vec::new();
    let pair = |v: &mut Vec<(Shape, u32)>, s: Shape, c: u32| {
        v.push((s, c));
        v.push((s.mirror(), c));
    };
    // Eyes with a highlight, at (+-x, y).
    let eyes = |v: &mut Vec<(Shape, u32)>, x: f32, y: f32, r: f32| {
        for s in [-1.0, 1.0] {
            v.push((circle(s * x, y, r), INK));
            v.push((circle(s * x + r * 0.35, y - r * 0.35, r * 0.35), WHITE));
        }
    };
    match kind % COUNT {
        // Cat
        0 => {
            let fur = 0xf0a050;
            pair(&mut v, Tri([(-0.62, -0.05), (-0.5, -0.72), (-0.12, -0.42)]), fur);
            pair(&mut v, Tri([(-0.52, -0.16), (-0.46, -0.56), (-0.24, -0.38)]), PINK);
            v.push((Ellipse(0.0, 0.08, 0.62, 0.52), fur));
            eyes(&mut v, 0.24, 0.02, 0.075);
            v.push((Tri([(-0.07, 0.17), (0.07, 0.17), (0.0, 0.25)]), PINK));
            pair(&mut v, Ellipse(-0.36, 0.24, 0.1, 0.06), 0xf28a7a);
        }
        // Dog
        1 => {
            let fur = 0xc89058;
            v.push((Ellipse(0.0, 0.05, 0.56, 0.56), fur));
            pair(&mut v, Ellipse(-0.56, 0.02, 0.17, 0.36), 0x7a5232);
            v.push((Ellipse(0.0, 0.3, 0.3, 0.22), CREAM));
            v.push((Ellipse(0.0, 0.2, 0.11, 0.075), INK));
            eyes(&mut v, 0.22, -0.06, 0.075);
            v.push((Ellipse(0.0, 0.44, 0.07, 0.06), 0xe86a78));
        }
        // Bear
        2 => {
            let fur = 0x9a6a44;
            pair(&mut v, circle(-0.42, -0.42, 0.19), fur);
            pair(&mut v, circle(-0.42, -0.42, 0.1), 0xd8a878);
            v.push((circle(0.0, 0.06, 0.56), fur));
            v.push((Ellipse(0.0, 0.26, 0.25, 0.19), 0xe0bc90));
            v.push((Ellipse(0.0, 0.17, 0.1, 0.07), INK));
            eyes(&mut v, 0.22, -0.02, 0.07);
        }
        // Rabbit
        3 => {
            let fur = 0xf4f0ec;
            pair(&mut v, Ellipse(-0.2, -0.5, 0.13, 0.4), fur);
            pair(&mut v, Ellipse(-0.2, -0.48, 0.065, 0.3), PINK);
            v.push((Ellipse(0.0, 0.22, 0.52, 0.46), fur));
            eyes(&mut v, 0.22, 0.14, 0.07);
            v.push((Tri([(-0.06, 0.27), (0.06, 0.27), (0.0, 0.34)]), 0xe86a78));
            pair(&mut v, Ellipse(-0.34, 0.34, 0.09, 0.055), PINK);
        }
        // Frog
        4 => {
            let skin = 0x6cc05c;
            pair(&mut v, circle(-0.3, -0.24, 0.21), skin);
            v.push((Ellipse(0.0, 0.16, 0.64, 0.44), skin));
            pair(&mut v, circle(-0.3, -0.24, 0.14), WHITE);
            eyes(&mut v, 0.3, -0.22, 0.075);
            v.push((Ellipse(0.0, 0.3, 0.26, 0.05), 0x2e6a2a));
            v.push((Ellipse(0.0, 0.28, 0.26, 0.05), skin));
            pair(&mut v, Ellipse(-0.42, 0.26, 0.09, 0.055), PINK);
        }
        // Penguin
        5 => {
            v.push((circle(0.0, 0.06, 0.58), 0x2c3644));
            v.push((Ellipse(0.0, 0.16, 0.44, 0.4), WHITE));
            v.push((Ellipse(0.0, -0.22, 0.2, 0.16), 0x2c3644));
            eyes(&mut v, 0.2, 0.04, 0.075);
            v.push((Tri([(-0.1, 0.16), (0.1, 0.16), (0.0, 0.3)]), BEAK));
            pair(&mut v, Ellipse(-0.34, 0.26, 0.09, 0.055), PINK);
        }
        // Owl
        6 => {
            let feathers = 0xa87448;
            pair(&mut v, Tri([(-0.56, -0.12), (-0.5, -0.66), (-0.2, -0.4)]), feathers);
            v.push((Ellipse(0.0, 0.06, 0.58, 0.54), feathers));
            v.push((Ellipse(0.0, 0.3, 0.36, 0.26), 0xe0c49c));
            pair(&mut v, circle(-0.24, -0.04, 0.2), WHITE);
            eyes(&mut v, 0.24, -0.04, 0.1);
            v.push((Tri([(-0.08, 0.1), (0.08, 0.1), (0.0, 0.26)]), BEAK));
        }
        // Fox
        _ => {
            let fur = 0xea7a30;
            pair(&mut v, Tri([(-0.6, -0.1), (-0.52, -0.74), (-0.14, -0.4)]), fur);
            pair(&mut v, Tri([(-0.5, -0.2), (-0.47, -0.58), (-0.25, -0.38)]), 0x5a3020);
            v.push((Ellipse(0.0, 0.04, 0.6, 0.46), fur));
            pair(&mut v, Tri([(-0.6, 0.04), (0.0, 0.18), (0.0, 0.5)]), WHITE);
            v.push((Ellipse(0.0, 0.38, 0.14, 0.12), WHITE));
            v.push((Ellipse(0.0, 0.42, 0.07, 0.05), INK));
            eyes(&mut v, 0.24, -0.02, 0.07);
        }
    }
    v
}

fn lerp(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 0xff) as f32, ((b >> s) & 0xff) as f32);
        ((x + (y - x) * t).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

/// Darker, for what's around the disc.
fn shade(c: u32, f: f32) -> u32 {
    lerp(0, c, f)
}

/// Picture `kind` on `colour`, as `w` x `h` 0RGB pixels: the disc as tall
/// as the picture, in the middle, and around it a darker shade of the
/// colour (a square picture is all disc). 4x4 samples a pixel.
pub fn render(kind: u8, colour: u32, w: usize, h: usize) -> Vec<u32> {
    let shapes = face(kind);
    let colour = colour & 0xff_ffff;
    let around = shade(colour, 0.55);
    let side = w.min(h) as f32;
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    let to_unit = 2.0 / side;
    const N: usize = 4;
    let mut out = Vec::with_capacity(w * h);
    for py in 0..h {
        for px in 0..w {
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for sy in 0..N {
                for sx in 0..N {
                    let x = (px as f32 + (sx as f32 + 0.5) / N as f32 - cx) * to_unit;
                    let y = (py as f32 + (sy as f32 + 0.5) / N as f32 - cy) * to_unit;
                    let c = if x * x + y * y > 1.0 {
                        around
                    } else {
                        // The face is drawn a little smaller than the disc.
                        let (fx, fy) = (x / 0.86, y / 0.86 - 0.04);
                        shapes.iter().rev().find(|(s, _)| s.contains(fx, fy)).map_or(colour, |(_, c)| *c)
                    };
                    r += (c >> 16) & 0xff;
                    g += (c >> 8) & 0xff;
                    b += c & 0xff;
                }
            }
            let n = (N * N) as u32;
            out.push((((r + n / 2) / n) << 16) | (((g + n / 2) / n) << 8) | ((b + n / 2) / n));
        }
    }
    out
}

/// The picture as the console's user image: a 256x256 JPEG (what games
/// ask the account service for; every console user has one).
pub fn jpeg(kind: u8, colour: u32) -> Vec<u8> {
    const S: usize = 256;
    let px = render(kind, colour, S, S);
    let rgb: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    let mut out = Vec::new();
    let enc = jpeg_encoder::Encoder::new(&mut out, 90);
    match enc.encode(&rgb, S as u16, S as u16, jpeg_encoder::ColorType::Rgb) {
        Ok(()) => out,
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_picture_draws_its_face_on_the_colour() {
        for k in 0..COUNT {
            let px = render(k, 0x2f7fd8, 64, 64);
            assert_eq!(px.len(), 64 * 64);
            // The disc's edge is the colour, its middle is the face.
            assert_eq!(px[32 * 64 + 2], 0x2f7fd8, "picture {k}");
            assert_ne!(px[32 * 64 + 32], 0x2f7fd8, "picture {k}");
            // Different pictures look different.
            if k > 0 {
                assert_ne!(px, render(k - 1, 0x2f7fd8, 64, 64));
            }
        }
        let j = jpeg(3, 0xd84f86);
        assert_eq!(&j[..2], &[0xff, 0xd8]);
        assert!(j.len() > 1000 && j.len() < 64 * 1024, "{}", j.len());
        // Wide: darker beside the disc.
        let wide = render(0, 0x2f7fd8, 160, 90);
        assert_eq!(wide[45 * 160], shade(0x2f7fd8, 0.55));
    }

    /// Writes avatars.bmp (every picture) to look at:
    /// cargo test -p swrc-profiles avatar -- --ignored --nocapture
    #[test]
    #[ignore]
    fn preview() {
        let (s, n) = (128usize, COUNT as usize);
        let mut img = vec![0u32; s * n * s];
        for k in 0..n {
            let px = render(k as u8, crate::COLOURS[k], s, s);
            for y in 0..s {
                img[y * s * n + k * s..y * s * n + k * s + s].copy_from_slice(&px[y * s..y * s + s]);
            }
        }
        let (w, h) = (s * n, s);
        let mut f = Vec::new();
        let size = 54 + w * h * 4;
        f.extend_from_slice(b"BM");
        f.extend_from_slice(&(size as u32).to_le_bytes());
        f.extend_from_slice(&[0; 4]);
        f.extend_from_slice(&54u32.to_le_bytes());
        f.extend_from_slice(&40u32.to_le_bytes());
        f.extend_from_slice(&(w as i32).to_le_bytes());
        f.extend_from_slice(&(-(h as i32)).to_le_bytes());
        f.extend_from_slice(&1u16.to_le_bytes());
        f.extend_from_slice(&32u16.to_le_bytes());
        f.extend_from_slice(&[0; 24]);
        for p in &img {
            f.extend_from_slice(&p.to_le_bytes());
        }
        let out = std::env::temp_dir().join("avatars.bmp");
        std::fs::write(&out, f).unwrap();
        println!("{}", out.display());
    }
}
