//! Soft, toy-like profile pictures drawn entirely in software. Coordinates
//! are centred on the picture and run from -1 to 1.

/// The pictures, in the order a profile cycles through them. Keep the first
/// eight in this order: saved profiles use these numbers.
pub const NAMES: [&str; 9] = ["Cat", "Dog", "Bear", "Rabbit", "Frog", "Penguin", "Owl", "Fox", "Hero"];
pub const HERO: u8 = 8;
pub const COUNT: u8 = NAMES.len() as u8;

// look: body 0, hair style 1..2, hair colour 3..5, skin tone 6..8.
pub const DEFAULT_LOOK: u32 = (2 << 3) | (2 << 6);
pub const BODY_NAMES: [&str; 2] = ["Boy", "Girl"];
pub const HAIR_COLOUR_NAMES: [&str; 6] = ["Black", "Chestnut", "Brown", "Blond", "Copper", "Blue"];
pub const SKIN_NAMES: [&str; 5] = ["Light", "Warm", "Tan", "Brown", "Deep"];

pub fn look_body(look: u32) -> u8 { (look & 1) as u8 }
pub fn look_hair(look: u32) -> u8 { ((look >> 1) & 3) as u8 % 3 }
pub fn look_hair_colour(look: u32) -> u8 { ((look >> 3) & 7) as u8 % 6 }
pub fn look_skin(look: u32) -> u8 { ((look >> 6) & 7) as u8 % 5 }

pub fn normalise_look(look: u32) -> u32 {
    look_body(look) as u32
        | ((look_hair(look) as u32) << 1)
        | ((look_hair_colour(look) as u32) << 3)
        | ((look_skin(look) as u32) << 6)
}

pub fn with_look_body(look: u32, body: u8) -> u32 {
    normalise_look((look & !1) | (body as u32 % 2))
}
pub fn with_look_hair(look: u32, hair: u8) -> u32 {
    normalise_look((look & !(3 << 1)) | ((hair as u32 % 3) << 1))
}
pub fn with_look_hair_colour(look: u32, colour: u8) -> u32 {
    normalise_look((look & !(7 << 3)) | ((colour as u32 % 6) << 3))
}
pub fn with_look_skin(look: u32, skin: u8) -> u32 {
    normalise_look((look & !(7 << 6)) | ((skin as u32 % 5) << 6))
}

#[derive(Clone, Copy)]
enum Shape {
    Ellipse(f32, f32, f32, f32),
    Tri([(f32, f32); 3]),
}

use Shape::{Ellipse, Tri};

fn circle(x: f32, y: f32, r: f32) -> Shape { Ellipse(x, y, r, r) }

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
                !(d1 < 0.0 || d2 < 0.0 || d3 < 0.0) || !(d1 > 0.0 || d2 > 0.0 || d3 > 0.0)
            }
        }
    }

    fn mirror(self) -> Shape {
        match self {
            Ellipse(cx, cy, rx, ry) => Ellipse(-cx, cy, rx, ry),
            Tri(p) => Tri(p.map(|(x, y)| (-x, y))),
        }
    }

    fn grow(self, by: f32) -> Shape {
        match self {
            Ellipse(cx, cy, rx, ry) => Ellipse(cx, cy, rx + by, ry + by),
            Tri(p) => {
                let c = ((p[0].0 + p[1].0 + p[2].0) / 3.0, (p[0].1 + p[1].1 + p[2].1) / 3.0);
                Tri(p.map(|(x, y)| {
                    let d = ((x - c.0).powi(2) + (y - c.1).powi(2)).sqrt().max(0.01);
                    (x + (x - c.0) * by / d, y + (y - c.1) * by / d)
                }))
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Layer { shape: Shape, top: u32, bottom: u32 }

const INK: u32 = 0x40383a;
const EYE: u32 = 0x28252b;
const WHITE: u32 = 0xfffcf5;
const PINK: u32 = 0xf49aaa;
const CREAM: u32 = 0xffe8c8;
const BEAK: u32 = 0xf4a536;

fn lerp(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 0xff) as f32, ((b >> s) & 0xff) as f32);
        ((x + (y - x) * t.clamp(0.0, 1.0)).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

fn shade(c: u32, f: f32) -> u32 { lerp(0, c, f) }
fn light(c: u32, f: f32) -> u32 { lerp(c, 0xff_ffff, f) }

impl Layer {
    fn colour(self, y: f32) -> u32 {
        lerp(self.top, self.bottom, ((y + 0.75) / 1.5).clamp(0.0, 1.0))
    }
}

fn fill(v: &mut Vec<Layer>, shape: Shape, colour: u32) {
    v.push(Layer { shape, top: light(colour, 0.12), bottom: shade(colour, 0.9) });
}
fn solid(v: &mut Vec<Layer>, shape: Shape, colour: u32) {
    v.push(Layer { shape, top: colour, bottom: colour });
}
fn outlined(v: &mut Vec<Layer>, shape: Shape, colour: u32) {
    solid(v, shape.grow(0.027), INK);
    fill(v, shape, colour);
}
fn pair(v: &mut Vec<Layer>, shape: Shape, colour: u32, outline: bool) {
    if outline {
        outlined(v, shape, colour);
        outlined(v, shape.mirror(), colour);
    } else {
        fill(v, shape, colour);
        fill(v, shape.mirror(), colour);
    }
}
fn eyes(v: &mut Vec<Layer>, x: f32, y: f32, rx: f32, ry: f32) {
    for side in [-1.0, 1.0] {
        solid(v, Ellipse(side * x, y, rx + 0.018, ry + 0.018), INK);
        fill(v, Ellipse(side * x, y, rx, ry), EYE);
        solid(v, circle(side * x - rx * 0.28, y - ry * 0.3, rx * 0.35), WHITE);
        solid(v, circle(side * x + rx * 0.28, y + ry * 0.22, rx * 0.14), light(EYE, 0.35));
    }
}
fn cheeks(v: &mut Vec<Layer>, x: f32, y: f32, rx: f32) {
    pair(v, Ellipse(-x, y, rx, rx * 0.52), PINK, false);
}

fn animal(kind: u8) -> Vec<Layer> {
    let mut v = Vec::new();
    match kind {
        0 => {
            let fur = 0xf1a452;
            pair(&mut v, Tri([(-0.59, -0.05), (-0.48, -0.69), (-0.12, -0.43)]), fur, true);
            pair(&mut v, Tri([(-0.49, -0.18), (-0.44, -0.54), (-0.24, -0.39)]), PINK, false);
            outlined(&mut v, Ellipse(0.0, 0.08, 0.62, 0.54), fur);
            eyes(&mut v, 0.23, -0.01, 0.09, 0.12);
            solid(&mut v, Tri([(-0.075, 0.18), (0.075, 0.18), (0.0, 0.26)]), 0xd96f80);
            cheeks(&mut v, 0.39, 0.25, 0.1);
            solid(&mut v, Ellipse(0.0, 0.31, 0.1, 0.025), shade(fur, 0.6));
        }
        1 => {
            let fur = 0xc99159;
            pair(&mut v, Ellipse(-0.51, 0.02, 0.2, 0.4), 0x765039, true);
            outlined(&mut v, Ellipse(0.0, 0.04, 0.58, 0.57), fur);
            outlined(&mut v, Ellipse(0.0, 0.28, 0.32, 0.24), CREAM);
            eyes(&mut v, 0.23, -0.08, 0.09, 0.12);
            solid(&mut v, Ellipse(0.0, 0.18, 0.12, 0.085), EYE);
            solid(&mut v, Ellipse(-0.03, 0.15, 0.035, 0.025), WHITE);
            solid(&mut v, Ellipse(0.0, 0.42, 0.08, 0.055), 0xe97682);
        }
        2 => {
            let fur = 0x9d6b48;
            pair(&mut v, circle(-0.43, -0.4, 0.22), fur, true);
            pair(&mut v, circle(-0.43, -0.4, 0.115), 0xd9aa7d, false);
            outlined(&mut v, circle(0.0, 0.08, 0.59), fur);
            eyes(&mut v, 0.23, -0.06, 0.085, 0.115);
            outlined(&mut v, Ellipse(0.0, 0.26, 0.27, 0.21), 0xe3bd91);
            solid(&mut v, Ellipse(0.0, 0.17, 0.11, 0.075), EYE);
            solid(&mut v, Ellipse(-0.03, 0.15, 0.03, 0.022), WHITE);
            solid(&mut v, Ellipse(0.0, 0.36, 0.1, 0.025), shade(fur, 0.55));
        }
        3 => {
            let fur = 0xf7f0e9;
            pair(&mut v, Ellipse(-0.2, -0.49, 0.15, 0.42), fur, true);
            pair(&mut v, Ellipse(-0.2, -0.49, 0.073, 0.31), PINK, false);
            outlined(&mut v, Ellipse(0.0, 0.2, 0.55, 0.49), fur);
            eyes(&mut v, 0.22, 0.09, 0.085, 0.12);
            solid(&mut v, Tri([(-0.065, 0.25), (0.065, 0.25), (0.0, 0.33)]), 0xdf7483);
            cheeks(&mut v, 0.37, 0.31, 0.105);
            solid(&mut v, Ellipse(0.0, 0.4, 0.09, 0.023), 0x9b6a69);
        }
        4 => {
            let skin = 0x69bf66;
            pair(&mut v, circle(-0.31, -0.25, 0.23), skin, true);
            outlined(&mut v, Ellipse(0.0, 0.17, 0.65, 0.46), skin);
            pair(&mut v, circle(-0.31, -0.25, 0.155), WHITE, false);
            eyes(&mut v, 0.31, -0.24, 0.075, 0.105);
            cheeks(&mut v, 0.43, 0.25, 0.1);
            solid(&mut v, Ellipse(0.0, 0.31, 0.25, 0.045), shade(skin, 0.55));
            fill(&mut v, Ellipse(0.0, 0.285, 0.22, 0.035), light(skin, 0.04));
        }
        5 => {
            outlined(&mut v, circle(0.0, 0.05, 0.61), 0x354354);
            outlined(&mut v, Ellipse(0.0, 0.18, 0.45, 0.43), WHITE);
            fill(&mut v, Ellipse(0.0, -0.22, 0.23, 0.18), 0x354354);
            eyes(&mut v, 0.2, 0.0, 0.08, 0.11);
            solid(&mut v, Tri([(-0.105, 0.15), (0.105, 0.15), (0.0, 0.29)]), BEAK);
            cheeks(&mut v, 0.34, 0.25, 0.09);
        }
        6 => {
            let feathers = 0xa97850;
            pair(&mut v, Tri([(-0.58, -0.1), (-0.49, -0.65), (-0.18, -0.4)]), feathers, true);
            outlined(&mut v, Ellipse(0.0, 0.07, 0.6, 0.56), feathers);
            pair(&mut v, circle(-0.24, -0.05, 0.215), WHITE, true);
            eyes(&mut v, 0.24, -0.05, 0.095, 0.125);
            fill(&mut v, Ellipse(0.0, 0.35, 0.38, 0.25), 0xe2c49a);
            solid(&mut v, Tri([(-0.085, 0.1), (0.085, 0.1), (0.0, 0.25)]), BEAK);
        }
        _ => {
            let fur = 0xec7d35;
            pair(&mut v, Tri([(-0.61, -0.08), (-0.51, -0.71), (-0.12, -0.41)]), fur, true);
            pair(&mut v, Tri([(-0.51, -0.19), (-0.46, -0.56), (-0.24, -0.39)]), 0x633b32, false);
            outlined(&mut v, Ellipse(0.0, 0.06, 0.61, 0.49), fur);
            pair(&mut v, Tri([(-0.57, 0.08), (0.0, 0.16), (0.0, 0.5)]), WHITE, false);
            eyes(&mut v, 0.24, -0.04, 0.085, 0.115);
            fill(&mut v, Ellipse(0.0, 0.36, 0.16, 0.13), WHITE);
            solid(&mut v, Ellipse(0.0, 0.39, 0.075, 0.055), EYE);
            solid(&mut v, Ellipse(-0.02, 0.37, 0.022, 0.017), WHITE);
        }
    }
    v
}

fn hero(colour: u32, look: u32) -> Vec<Layer> {
    let look = normalise_look(look);
    let body = look_body(look);
    let style = look_hair(look);
    let hair = [0x302b31, 0x5b382b, 0x81522f, 0xe6bd63, 0xb95b38, 0x55749b][look_hair_colour(look) as usize];
    let skin = [0xffdfc4, 0xf2c59f, 0xc98f63, 0x936044, 0x5c3b32][look_skin(look) as usize];
    let mut v = Vec::new();

    let hair_shadow = shade(hair, 0.67);
    let hair_highlight = light(hair, 0.27);

    // Hair behind the face establishes the silhouette first. Each body has
    // three deliberately different outlines, readable even in the 26px icon.
    match (body, style) {
        // Short, tousled hair with a crown of soft spikes.
        (0, 0) => {
            outlined(&mut v, Tri([(-0.48, -0.36), (-0.39, -0.69), (-0.18, -0.5)]), hair);
            outlined(&mut v, Tri([(-0.25, -0.51), (-0.08, -0.78), (0.06, -0.51)]), hair);
            outlined(&mut v, Tri([(0.0, -0.52), (0.19, -0.75), (0.29, -0.47)]), hair);
            outlined(&mut v, Tri([(0.2, -0.48), (0.47, -0.66), (0.48, -0.34)]), hair);
            outlined(&mut v, Ellipse(0.0, -0.12, 0.56, 0.55), hair_shadow);
        }
        // Side-swept hair has a low, asymmetric outer contour.
        (0, 1) => {
            outlined(&mut v, Ellipse(-0.04, -0.13, 0.57, 0.57), hair_shadow);
            outlined(&mut v, Tri([(0.3, -0.42), (0.61, -0.27), (0.43, -0.08)]), hair);
            outlined(&mut v, Tri([(-0.45, -0.1), (-0.61, 0.14), (-0.4, 0.2)]), hair);
        }
        // A compact, floppy adventurer cap with a few visible hair tufts.
        (0, _) => {
            outlined(&mut v, Ellipse(0.0, -0.12, 0.54, 0.53), hair_shadow);
            outlined(&mut v, Tri([(-0.42, -0.2), (-0.58, 0.05), (-0.35, 0.1)]), hair);
            outlined(&mut v, Tri([(0.32, -0.2), (0.55, -0.02), (0.35, 0.09)]), hair);
        }
        // A neat bob cups the jaw and ends in two rounded points.
        (1, 0) => {
            outlined(&mut v, Ellipse(0.0, -0.08, 0.59, 0.61), hair_shadow);
            pair(&mut v, Ellipse(-0.49, 0.22, 0.14, 0.3), hair, true);
        }
        // Long hair falls behind the shoulders and below the face.
        (1, 1) => {
            outlined(&mut v, Ellipse(0.0, 0.05, 0.6, 0.74), hair_shadow);
            pair(&mut v, Ellipse(-0.49, 0.31, 0.16, 0.43), hair, true);
        }
        // Twin buns make a wide, unmistakable silhouette.
        _ => {
            pair(&mut v, circle(-0.48, -0.42, 0.21), hair, true);
            pair(&mut v, circle(-0.52, -0.42, 0.095), hair_highlight, false);
            outlined(&mut v, Ellipse(0.0, -0.11, 0.55, 0.55), hair_shadow);
        }
    }

    // Rounded shoulders, tunic and hands fill the lower third of the disc.
    outlined(&mut v, Ellipse(0.0, 0.72, 0.43, 0.39), shade(colour, 0.72));
    pair(&mut v, circle(-0.37, 0.62, 0.16), colour, true);
    outlined(&mut v, Ellipse(0.0, 0.65, 0.36, 0.35), colour);
    solid(&mut v, Tri([(-0.15, 0.38), (0.15, 0.38), (0.0, 0.55)]), CREAM);
    solid(&mut v, Tri([(-0.1, 0.4), (0.1, 0.4), (0.0, 0.51)]), shade(colour, 0.73));
    solid(&mut v, Ellipse(0.0, 0.77, 0.355, 0.045), shade(colour, 0.48));
    outlined(&mut v, Ellipse(0.0, 0.77, 0.055, 0.06), 0xe7bd69);
    pair(&mut v, circle(-0.43, 0.68, 0.105), skin, true);

    // The head is about three fifths of the figure, with ears tucked under it.
    pair(&mut v, Ellipse(-0.51, -0.03, 0.105, 0.15), skin, true);
    outlined(&mut v, Ellipse(0.0, -0.08, 0.515, 0.555), skin);

    // Foreground locks, fringe and cap overlap the forehead and frame the face.
    match (body, style) {
        (0, 0) => {
            pair(&mut v, Ellipse(-0.46, -0.08, 0.105, 0.25), hair_shadow, false);
            fill(&mut v, Ellipse(-0.26, -0.49, 0.31, 0.17), hair);
            fill(&mut v, Ellipse(0.2, -0.48, 0.32, 0.18), hair);
            solid(&mut v, Tri([(-0.1, -0.47), (0.02, -0.27), (0.14, -0.5)]), hair);
            fill(&mut v, Ellipse(-0.25, -0.55, 0.17, 0.06), hair_highlight);
        }
        (0, 1) => {
            fill(&mut v, Ellipse(-0.15, -0.5, 0.39, 0.18), hair);
            fill(&mut v, Ellipse(0.23, -0.38, 0.34, 0.2), hair);
            solid(&mut v, Tri([(-0.11, -0.46), (0.24, -0.19), (0.4, -0.43)]), hair);
            fill(&mut v, Ellipse(-0.24, -0.55, 0.18, 0.055), hair_highlight);
            fill(&mut v, Ellipse(0.46, -0.06, 0.105, 0.23), hair_shadow);
        }
        (0, _) => {
            pair(&mut v, Ellipse(-0.43, -0.07, 0.105, 0.22), hair_shadow, false);
            fill(&mut v, Ellipse(-0.25, -0.39, 0.22, 0.11), hair);
            fill(&mut v, Ellipse(0.13, -0.4, 0.25, 0.12), hair);
            solid(&mut v, Tri([(-0.04, -0.4), (0.06, -0.23), (0.16, -0.41)]), hair);
            outlined(&mut v, Ellipse(-0.06, -0.61, 0.45, 0.22), colour);
            outlined(&mut v, Ellipse(0.28, -0.57, 0.25, 0.17), colour);
            fill(&mut v, Ellipse(-0.07, -0.48, 0.5, 0.09), shade(colour, 0.78));
            fill(&mut v, Ellipse(-0.23, -0.68, 0.17, 0.05), light(colour, 0.28));
        }
        (1, 0) => {
            pair(&mut v, Ellipse(-0.45, -0.02, 0.12, 0.29), hair_shadow, false);
            fill(&mut v, Ellipse(0.0, -0.5, 0.48, 0.18), hair);
            pair(&mut v, Ellipse(-0.22, -0.4, 0.23, 0.16), hair, false);
            solid(&mut v, Tri([(-0.07, -0.43), (0.0, -0.25), (0.09, -0.44)]), hair);
            fill(&mut v, Ellipse(-0.24, -0.56, 0.16, 0.05), hair_highlight);
        }
        (1, 1) => {
            pair(&mut v, Ellipse(-0.46, 0.05, 0.115, 0.35), hair_shadow, false);
            fill(&mut v, Ellipse(-0.18, -0.5, 0.36, 0.18), hair);
            fill(&mut v, Ellipse(0.27, -0.45, 0.28, 0.17), hair);
            solid(&mut v, Tri([(-0.02, -0.46), (0.12, -0.25), (0.22, -0.46)]), hair);
            fill(&mut v, Ellipse(-0.24, -0.57, 0.17, 0.05), hair_highlight);
        }
        _ => {
            pair(&mut v, Ellipse(-0.44, -0.04, 0.105, 0.25), hair_shadow, false);
            fill(&mut v, Ellipse(0.0, -0.5, 0.47, 0.17), hair);
            pair(&mut v, Ellipse(-0.23, -0.4, 0.22, 0.15), hair, false);
            solid(&mut v, Tri([(-0.06, -0.43), (0.02, -0.25), (0.1, -0.44)]), hair);
            fill(&mut v, Ellipse(-0.23, -0.56, 0.16, 0.05), hair_highlight);
        }
    }

    eyes(&mut v, 0.2, -0.06, 0.09, 0.135);
    cheeks(&mut v, 0.36, 0.15, 0.09);
    solid(&mut v, Ellipse(0.0, 0.08, 0.027, 0.02), shade(skin, 0.7));
    solid(&mut v, Ellipse(0.0, 0.22, 0.095, 0.032), 0x94565f);
    fill(&mut v, Ellipse(0.0, 0.205, 0.075, 0.021), skin);
    v
}

fn layers(kind: u8, colour: u32, look: u32) -> Vec<Layer> {
    if kind % COUNT == HERO { hero(colour, look) } else { animal(kind % COUNT) }
}

/// Picture `kind` with the default character look, as `w` x `h` 0RGB pixels.
pub fn render(kind: u8, colour: u32, w: usize, h: usize) -> Vec<u32> {
    render_look(kind, colour, DEFAULT_LOOK, w, h)
}

/// Picture `kind` with a packed character `look`. Animals ignore `look`.
/// Four-by-four sampling keeps edges smooth even in the 26-pixel GUI icon.
pub fn render_look(kind: u8, colour: u32, look: u32, w: usize, h: usize) -> Vec<u32> {
    if w == 0 || h == 0 { return Vec::new(); }
    let colour = colour & 0xff_ffff;
    let layers = layers(kind, colour, look);
    let around = shade(colour, 0.58);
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
                        let t = ((y + 1.0) / 2.0).clamp(0.0, 1.0);
                        let mut bg = lerp(light(colour, 0.3), shade(colour, 0.88), t);
                        let glow = (((x + 0.38) / 0.5).powi(2) + ((y + 0.48) / 0.38).powi(2)).sqrt();
                        if glow < 1.0 { bg = light(bg, (1.0 - glow) * 0.13); }
                        let (fx, fy) = (x / 0.88, y / 0.88 - 0.025);
                        layers.iter().rev().find(|l| l.shape.contains(fx, fy)).map_or(bg, |l| l.colour(fy))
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

/// The default-look picture as the console's 256x256 JPEG user image.
pub fn jpeg(kind: u8, colour: u32) -> Vec<u8> { jpeg_look(kind, colour, DEFAULT_LOOK) }

/// The customised picture as the console's 256x256 JPEG user image.
pub fn jpeg_look(kind: u8, colour: u32, look: u32) -> Vec<u8> {
    const S: usize = 256;
    let px = render_look(kind, colour, look, S, S);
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
    fn every_picture_and_size_renders() {
        for &(w, h) in &[(26, 26), (64, 64), (256, 256), (160, 90)] {
            for kind in 0..COUNT {
                let px = render(kind, 0x2f7fd8, w, h);
                assert_eq!(px.len(), w * h, "picture {kind} at {w}x{h}");
            }
        }
        assert!(render(0, 0, 0, 10).is_empty());
        assert_eq!(render(HERO, 0xd84f86, 64, 64), render_look(HERO, 0xd84f86, DEFAULT_LOOK, 64, 64));
        assert_ne!(render_look(HERO, 0xd84f86, DEFAULT_LOOK, 64, 64), render_look(HERO, 0xd84f86, with_look_body(DEFAULT_LOOK, 1), 64, 64));
        let j = jpeg_look(HERO, 0xd84f86, DEFAULT_LOOK);
        assert_eq!(&j[..2], &[0xff, 0xd8]);
        assert!(j.len() > 1000 && j.len() < 64 * 1024, "{}", j.len());
        assert_eq!(render(0, 0x2f7fd8, 160, 90)[45 * 160], shade(0x2f7fd8, 0.58));
    }

    /// AVATAR_PREVIEW_DIR=... cargo test --release -p swrc-profiles preview -- --ignored --nocapture
    #[test]
    #[ignore]
    fn preview() {
        use image::{Rgb, RgbImage};
        let dir = std::env::var_os("AVATAR_PREVIEW_DIR").map(std::path::PathBuf::from).expect("set AVATAR_PREVIEW_DIR");
        std::fs::create_dir_all(&dir).unwrap();
        let looks = [
            with_look_hair(DEFAULT_LOOK, 0),
            with_look_hair(with_look_hair_colour(DEFAULT_LOOK, 1), 1),
            with_look_hair(with_look_hair_colour(DEFAULT_LOOK, 3), 2),
            with_look_body(with_look_hair(with_look_hair_colour(DEFAULT_LOOK, 4), 0), 1),
            with_look_body(with_look_hair(with_look_hair_colour(DEFAULT_LOOK, 0), 1), 1),
            with_look_body(with_look_hair(with_look_hair_colour(DEFAULT_LOOK, 2), 2), 1),
        ];
        for size in [26usize, 64, 256] {
            let count = 8 + looks.len();
            let mut image = RgbImage::new((size * count) as u32, size as u32);
            for item in 0..count {
                let px = if item < 8 {
                    render(item as u8, crate::COLOURS[item % crate::COLOURS.len()], size, size)
                } else {
                    render_look(HERO, crate::COLOURS[item % crate::COLOURS.len()], looks[item - 8], size, size)
                };
                for y in 0..size {
                    for x in 0..size {
                        let p = px[y * size + x];
                        image.put_pixel((item * size + x) as u32, y as u32, Rgb([(p >> 16) as u8, (p >> 8) as u8, p as u8]));
                    }
                }
            }
            let path = dir.join(format!("avatars-{size}.png"));
            image.save(&path).unwrap();
            println!("{}", path.display());
        }
    }
}
