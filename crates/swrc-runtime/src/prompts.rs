//! Button prompts in the controller's own style. The title's prompt icons
//! (button_icon_A_00 ... in its layout archives) are 42x42 BC5 textures: the
//! green channel is the icon's outline (a disc), the red channel is 1 for its
//! fill and 0 where the symbol is cut out; the title picks the colours. When
//! one of them is uploaded, an icon of the same kind is drawn for the button
//! of the player's controller that the Switch button is mapped to (Xbox
//! letters, PlayStation shapes) and uploaded instead.
//!
//! The icons are drawn here from strokes; nothing of Microsoft's or Sony's
//! artwork is copied.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// How the title's button prompts look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PromptStyle {
    /// From the controller's name: Xbox, PlayStation or (Nintendo pads, and
    /// with no pad) the title's own.
    #[default]
    Auto,
    /// The title's own (Nintendo) icons.
    Switch,
    Xbox,
    PlayStation,
}

impl PromptStyle {
    pub fn next(self, forward: bool) -> PromptStyle {
        let all = [PromptStyle::Auto, PromptStyle::Switch, PromptStyle::Xbox, PromptStyle::PlayStation];
        let i = all.iter().position(|s| *s == self).unwrap_or(0);
        all[(i + if forward { 1 } else { all.len() - 1 }) % all.len()]
    }
    pub fn label(self) -> &'static str {
        match self {
            PromptStyle::Auto => "Auto",
            PromptStyle::Switch => "Nintendo Switch",
            PromptStyle::Xbox => "Xbox",
            PromptStyle::PlayStation => "PlayStation",
        }
    }
    /// The style for a controller named `name` (Auto resolved).
    pub fn resolve(self, name: Option<&str>) -> PromptStyle {
        if self != PromptStyle::Auto {
            return self;
        }
        let Some(n) = name.map(str::to_ascii_lowercase) else {
            return PromptStyle::Switch;
        };
        if ["nintendo", "pro controller", "joy-con", "joycon", "switch"].iter().any(|k| n.contains(k)) {
            PromptStyle::Switch
        } else if ["dualsense", "dualshock", "playstation", "ps4", "ps5", "ps3", "sony"]
            .iter()
            .any(|k| n.contains(k))
            || n == "wireless controller"
        {
            PromptStyle::PlayStation
        } else {
            PromptStyle::Xbox
        }
    }
}

/// The title's prompt icons, by the FNV-1a 64 hash of their texture data as
/// the title stores it (block-linear, level 0). Found in every layout
/// archive with the same contents.
pub const ICONS: [(u64, Icon); 19] = [
    (0xbcc6_b534_8e10_a19f, Icon::A),
    (0x82c0_0865_43aa_377f, Icon::B),
    (0x5d9b_e88a_42cc_11fe, Icon::X),
    (0x505c_a4c8_cde8_66be, Icon::Y),
    (0x5222_88ff_5842_f49b, Icon::L),
    (0xc24b_ad5f_7730_ba19, Icon::R),
    (0xc7c9_490b_8d8a_39bd, Icon::Plus),
    (0x641a_4bf2_ff78_a2db, Icon::Minus),
    (0xf035_dd99_5b02_eb71, Icon::Stick),
    (0x67fc_33fb_4013_0f79, Icon::StickL),
    (0x0018_d7d1_9388_af9e, Icon::StickR),
    (0x55b3_26a5_e6a8_f38e, Icon::Capture),
    // Pokémon: Let's Go, Pikachu! and Eevee!: 28x28; A, B, X, Y and + are
    // ASTC 4x4 (white and alpha), the others BC5 as above.
    (0xdae3_2087_c4a8_62f8, Icon::A),
    (0x73b8_cf8a_4429_540d, Icon::B),
    (0x6939_0676_a714_25b5, Icon::X),
    (0xe64d_7a68_4815_ae5f, Icon::Y),
    (0x0716_6e0a_be5e_34fc, Icon::R),
    (0xbd2f_dc84_3f6d_a4b5, Icon::Plus),
    (0xb941_1a4d_aab0_1fac, Icon::Minus),
];

/// A prompt icon of the title.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    A,
    B,
    X,
    Y,
    L,
    R,
    Plus,
    Minus,
    Stick,
    StickL,
    StickR,
    Capture,
}

impl Icon {
    /// The Switch buttons with icons that change (sticks and capture stay).
    pub const BUTTONS: [Icon; 8] = [Icon::A, Icon::B, Icon::X, Icon::Y, Icon::L, Icon::R, Icon::Plus, Icon::Minus];

    fn index(self) -> Option<usize> {
        Self::BUTTONS.iter().position(|i| *i == self)
    }
}

/// What to draw for a Switch button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    /// Xbox face buttons, bumpers, triggers, Menu, View, stick clicks.
    XboxA,
    XboxB,
    XboxX,
    XboxY,
    Lb,
    Rb,
    Lt,
    Rt,
    Menu,
    View,
    Ls,
    Rs,
    /// PlayStation shapes and buttons.
    Cross,
    Circle,
    Square,
    Triangle,
    L1,
    R1,
    L2,
    R2,
    Options,
    Create,
    L3,
    R3,
}

/// The glyph for a controller button in `style` (None: keep the title's).
pub fn glyph(style: PromptStyle, button: gilrs::Button) -> Option<Glyph> {
    use gilrs::Button as G;
    let xbox = match style {
        PromptStyle::Xbox => true,
        PromptStyle::PlayStation => false,
        _ => return None,
    };
    let (x, p) = match button {
        G::South => (Glyph::XboxA, Glyph::Cross),
        G::East => (Glyph::XboxB, Glyph::Circle),
        G::West => (Glyph::XboxX, Glyph::Square),
        G::North => (Glyph::XboxY, Glyph::Triangle),
        G::LeftTrigger => (Glyph::Lb, Glyph::L1),
        G::RightTrigger => (Glyph::Rb, Glyph::R1),
        G::LeftTrigger2 => (Glyph::Lt, Glyph::L2),
        G::RightTrigger2 => (Glyph::Rt, Glyph::R2),
        G::Start => (Glyph::Menu, Glyph::Options),
        G::Select => (Glyph::View, Glyph::Create),
        G::LeftThumb => (Glyph::Ls, Glyph::L3),
        G::RightThumb => (Glyph::Rs, Glyph::R3),
        _ => return None,
    };
    Some(if xbox { x } else { p })
}

/// The glyphs in use, by Icon::BUTTONS, and a generation that changes with
/// them (uploaded icons are redrawn then).
static GLYPHS: Mutex<[Option<Glyph>; 8]> = Mutex::new([None; 8]);
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Sets the glyph of each Switch button (Icon::BUTTONS order).
pub fn set(glyphs: [Option<Glyph>; 8]) {
    let mut g = GLYPHS.lock().unwrap();
    if *g != glyphs {
        *g = glyphs;
        GENERATION.fetch_add(1, Ordering::SeqCst);
    }
}

pub fn generation() -> u64 {
    // SWRC_PROMPTS=xbox|ps (tests, headless runs without a controller):
    // that style on the standard mapping (bottom confirms, top = menu).
    static ENV: std::sync::Once = std::sync::Once::new();
    ENV.call_once(|| {
        let style = match crate::envs::var("SWRC_PROMPTS") {
            Some("xbox") => PromptStyle::Xbox,
            Some("ps") => PromptStyle::PlayStation,
            _ => return,
        };
        let layout = crate::devices::Layout::Standard;
        let bits = [
            crate::input::button::A,
            crate::input::button::B,
            crate::input::button::X,
            crate::input::button::Y,
            crate::input::button::L,
            crate::input::button::R,
            crate::input::button::PLUS,
            crate::input::button::MINUS,
        ];
        set(bits.map(|bit| glyph(style, crate::devices::default_binding(layout, bit))));
    });
    GENERATION.load(Ordering::SeqCst)
}

/// The icon whose texture data hashes to `hash`, for 42x42 / 60x60 BC5.
pub fn icon_of(data: &[u8]) -> Option<Icon> {
    let h = fnv(data);
    ICONS.iter().find(|(k, _)| *k == h).map(|(_, i)| *i)
}

/// The glyph currently drawn for `icon`, if it is replaced.
pub fn glyph_for(icon: Icon) -> Option<Glyph> {
    icon.index().and_then(|i| GLYPHS.lock().unwrap()[i])
}

pub fn fnv(data: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in data {
        h = (h ^ *b as u64).wrapping_mul(0x100_0000_01b3);
    }
    h
}

// ---- Drawing ----------------------------------------------------------

/// A stroke: a polyline, in the icon's unit square ([-1, 1], y down).
type Stroke = &'static [(f32, f32)];

/// Character strokes in a box of [-0.5, 0.5] x [-0.5, 0.5].
fn char_strokes(c: char) -> Vec<Vec<(f32, f32)>> {
    let arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32| -> Vec<(f32, f32)> {
        (0..=12)
            .map(|i| {
                let a = (a0 + (a1 - a0) * i as f32 / 12.0).to_radians();
                (cx + r * a.cos(), cy + r * a.sin())
            })
            .collect()
    };
    let p = |v: &[(f32, f32)]| v.to_vec();
    match c {
        'A' => vec![p(&[(-0.36, 0.48), (0.0, -0.48), (0.36, 0.48)]), p(&[(-0.21, 0.14), (0.21, 0.14)])],
        'B' => {
            let mut top = vec![(-0.3, 0.0), (0.06, 0.0)];
            top.extend(arc(0.06, -0.24, 0.24, 90.0, -90.0));
            top.push((-0.3, -0.48));
            let mut bot = vec![(-0.3, 0.0), (0.1, 0.0)];
            bot.extend(arc(0.1, 0.24, 0.24, -90.0, 90.0));
            bot.push((-0.3, 0.48));
            vec![p(&[(-0.3, -0.48), (-0.3, 0.48)]), top, bot]
        }
        'X' => vec![p(&[(-0.34, -0.48), (0.34, 0.48)]), p(&[(0.34, -0.48), (-0.34, 0.48)])],
        'Y' => vec![
            p(&[(-0.36, -0.48), (0.0, 0.02)]),
            p(&[(0.36, -0.48), (0.0, 0.02)]),
            p(&[(0.0, 0.02), (0.0, 0.48)]),
        ],
        'L' => vec![p(&[(-0.26, -0.48), (-0.26, 0.48), (0.3, 0.48)])],
        'R' => {
            let mut top = vec![(-0.28, 0.02), (0.06, 0.02)];
            top.extend(arc(0.06, -0.23, 0.25, 90.0, -90.0));
            top.push((-0.28, -0.48));
            vec![p(&[(-0.28, -0.48), (-0.28, 0.48)]), top, p(&[(0.0, 0.02), (0.32, 0.48)])]
        }
        'T' => vec![p(&[(-0.34, -0.48), (0.34, -0.48)]), p(&[(0.0, -0.48), (0.0, 0.48)])],
        'S' => {
            let mut s = arc(0.0, -0.24, 0.24, -20.0, -270.0);
            s.extend(arc(0.0, 0.24, 0.24, -90.0, 160.0));
            vec![s]
        }
        '1' => vec![p(&[(-0.16, -0.32), (0.04, -0.48), (0.04, 0.48)])],
        '2' => {
            let mut s = arc(0.0, -0.2, 0.26, 200.0, 360.0 + 30.0);
            s.extend([(-0.3, 0.48), (0.32, 0.48)]);
            vec![s]
        }
        '3' => vec![arc(0.0, -0.24, 0.24, 200.0, 450.0), arc(0.0, 0.24, 0.24, 270.0, 520.0)],
        _ => vec![],
    }
}

/// The strokes (in the unit square) and their half width for a glyph.
fn glyph_strokes(g: Glyph) -> (Vec<Vec<(f32, f32)>>, f32) {
    let text = |s: &str| -> Vec<Vec<(f32, f32)>> {
        let n = s.chars().count() as f32;
        let scale = if n > 1.0 { 0.66 } else { 1.0 };
        let mut out = Vec::new();
        for (i, c) in s.chars().enumerate() {
            let dx = (i as f32 - (n - 1.0) / 2.0) * 0.56;
            for st in char_strokes(c) {
                out.push(st.iter().map(|(x, y)| (x * scale + dx, y * scale)).collect());
            }
        }
        out
    };
    let shape = |v: &[Stroke]| v.iter().map(|s| s.to_vec()).collect::<Vec<_>>();
    let ring = |r: f32| -> Vec<Vec<(f32, f32)>> {
        vec![
            (0..=40)
                .map(|i| {
                    let a = (i as f32 / 40.0) * std::f32::consts::TAU;
                    (r * a.cos(), r * a.sin())
                })
                .collect(),
        ]
    };
    match g {
        Glyph::XboxA => (text("A"), 0.085),
        Glyph::XboxB => (text("B"), 0.085),
        Glyph::XboxX => (text("X"), 0.085),
        Glyph::XboxY => (text("Y"), 0.085),
        Glyph::Lb => (text("LB"), 0.07),
        Glyph::Rb => (text("RB"), 0.07),
        Glyph::Lt => (text("LT"), 0.07),
        Glyph::Rt => (text("RT"), 0.07),
        Glyph::Ls => (text("LS"), 0.07),
        Glyph::Rs => (text("RS"), 0.07),
        Glyph::L1 => (text("L1"), 0.07),
        Glyph::R1 => (text("R1"), 0.07),
        Glyph::L2 => (text("L2"), 0.07),
        Glyph::R2 => (text("R2"), 0.07),
        Glyph::L3 => (text("L3"), 0.07),
        Glyph::R3 => (text("R3"), 0.07),
        Glyph::Cross => (shape(&[&[(-0.36, -0.36), (0.36, 0.36)], &[(0.36, -0.36), (-0.36, 0.36)]]), 0.08),
        Glyph::Circle => (ring(0.4), 0.08),
        Glyph::Square => (shape(&[&[(-0.36, -0.36), (0.36, -0.36), (0.36, 0.36), (-0.36, 0.36), (-0.36, -0.36)]]), 0.075),
        Glyph::Triangle => (shape(&[&[(0.0, -0.44), (0.42, 0.3), (-0.42, 0.3), (0.0, -0.44)]]), 0.075),
        // Three lines (Xbox Menu, PlayStation Options).
        Glyph::Menu | Glyph::Options => (
            shape(&[&[(-0.38, -0.26), (0.38, -0.26)], &[(-0.38, 0.0), (0.38, 0.0)], &[(-0.38, 0.26), (0.38, 0.26)]]),
            0.07,
        ),
        // Two overlapping windows (Xbox View).
        Glyph::View => (
            shape(&[
                &[(-0.42, -0.3), (0.14, -0.3), (0.14, 0.12), (-0.42, 0.12), (-0.42, -0.3)],
                &[(-0.14, 0.12), (-0.14, 0.3), (0.42, 0.3), (0.42, -0.12), (0.14, -0.12)],
            ]),
            0.06,
        ),
        // A rounded bar with rays (PlayStation Create).
        Glyph::Create => (
            shape(&[
                &[(-0.12, -0.05), (-0.12, 0.42), (0.12, 0.42), (0.12, -0.05), (-0.12, -0.05)],
                &[(0.0, -0.42), (0.0, -0.2)],
                &[(-0.3, -0.32), (-0.18, -0.16)],
                &[(0.3, -0.32), (0.18, -0.16)],
            ]),
            0.06,
        ),
    }
}

fn segment_distance(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (px, py) = (p.0 - a.0, p.1 - a.1);
    let (bx, by) = (b.0 - a.0, b.1 - a.1);
    let len = bx * bx + by * by;
    let t = if len > 0.0 { ((px * bx + py * by) / len).clamp(0.0, 1.0) } else { 0.0 };
    let (dx, dy) = (px - bx * t, py - by * t);
    (dx * dx + dy * dy).sqrt()
}

/// The icon as two coverage maps of `size` x `size`: the outline (a disc;
/// green) and the fill, 0 where the glyph is (red).
pub fn draw(g: Glyph, size: usize) -> (Vec<u8>, Vec<u8>) {
    let (strokes, half) = glyph_strokes(g);
    // The symbol inside a disc of radius 0.95, scaled to 0.72 of it.
    let inner = 0.72;
    let mut red = vec![0u8; size * size];
    let mut green = vec![0u8; size * size];
    const SS: usize = 4;
    for y in 0..size {
        for x in 0..size {
            let (mut disc, mut sym) = (0u32, 0u32);
            for sy in 0..SS {
                for sx in 0..SS {
                    let u = ((x as f32 + (sx as f32 + 0.5) / SS as f32) / size as f32) * 2.0 - 1.0;
                    let v = ((y as f32 + (sy as f32 + 0.5) / SS as f32) / size as f32) * 2.0 - 1.0;
                    if u * u + v * v <= 0.95 * 0.95 {
                        disc += 1;
                        let q = (u / inner, v / inner);
                        let on = strokes
                            .iter()
                            .any(|s| s.windows(2).any(|w| segment_distance(q, w[0], w[1]) <= half / inner * 0.9));
                        if on {
                            sym += 1;
                        }
                    }
                }
            }
            let n = (SS * SS) as u32;
            green[y * size + x] = (disc * 255 / n) as u8;
            // Fill where the disc is, minus the glyph; outside the disc the
            // fill does not matter (keep it 1 as the title's icons do).
            red[y * size + x] = match (sym * 255).checked_div(disc) {
                Some(v) => (255 - v) as u8,
                None => 255,
            };
        }
    }
    (red, green)
}

/// One BC4 block (4x4 values) at its best two endpoints and eight levels.
fn bc4_block(v: &[u8; 16]) -> [u8; 8] {
    let (lo, hi) = (*v.iter().min().unwrap(), *v.iter().max().unwrap());
    let mut out = [0u8; 8];
    if lo == hi {
        out[0] = hi;
        out[1] = lo;
        return out;
    }
    // e0 > e1: eight levels from e0 down to e1.
    out[0] = hi;
    out[1] = lo;
    let level = |i: u32| -> f32 {
        match i {
            0 => hi as f32,
            1 => lo as f32,
            i => ((8 - i) as f32 * hi as f32 + (i - 1) as f32 * lo as f32) / 7.0,
        }
    };
    let mut bits = 0u64;
    for (k, &x) in v.iter().enumerate() {
        let idx = (0..8u32)
            .min_by(|a, b| (level(*a) - x as f32).abs().total_cmp(&(level(*b) - x as f32).abs()))
            .unwrap();
        bits |= (idx as u64) << (3 * k);
    }
    out[2..8].copy_from_slice(&bits.to_le_bytes()[..6]);
    out
}

/// Two channels of `size` x `size` as BC5 blocks, rows of blocks tightly
/// packed (as Surface::unpack lays them out).
pub fn bc5(red: &[u8], green: &[u8], size: usize) -> Vec<u8> {
    let blocks = size.div_ceil(4);
    let mut out = Vec::with_capacity(blocks * blocks * 16);
    let at = |ch: &[u8], x: usize, y: usize| ch[y.min(size - 1) * size + x.min(size - 1)];
    for by in 0..blocks {
        for bx in 0..blocks {
            for ch in [red, green] {
                let mut v = [0u8; 16];
                for (k, item) in v.iter_mut().enumerate() {
                    *item = at(ch, bx * 4 + k % 4, by * 4 + k / 4);
                }
                out.extend_from_slice(&bc4_block(&v));
            }
        }
    }
    out
}

/// One ASTC 4x4 block of brightness and alpha: a weight for each texel and
/// channel (two planes, four levels) between endpoints of their own.
fn astc_block(l: &[u8; 16], a: &[u8; 16]) -> [u8; 16] {
    let ends = |v: &[u8; 16]| (*v.iter().min().unwrap(), *v.iter().max().unwrap());
    let ((l0, l1), (a0, a1)) = (ends(l), ends(a));
    // Block mode: a 4x4 grid of 2-bit weights in two planes (0x442); one
    // partition; colour endpoint mode 4 (brightness and alpha, direct).
    let mut bits = 0x442u128 | 4 << 13;
    for (i, e) in [l0, l1, a0, a1].into_iter().enumerate() {
        bits |= (e as u128) << (17 + 8 * i);
    }
    // The second plane is alpha's.
    bits |= 3 << 62;
    let weight = |v: u8, (lo, hi): (u8, u8)| if hi == lo { 0 } else { ((v - lo) as u32 * 6 + (hi - lo) as u32) / (2 * (hi - lo) as u32) };
    // Weights are read from the block's last bit down.
    for k in 0..16 {
        for (plane, w) in [weight(l[k], (l0, l1)), weight(a[k], (a0, a1))].into_iter().enumerate() {
            let at = 127 - (k * 4 + plane * 2);
            bits |= ((w & 1) as u128) << at | ((w >> 1) as u128) << (at - 1);
        }
    }
    bits.to_le_bytes()
}

/// The fill and outline of `size` x `size` as ASTC 4x4 blocks (brightness
/// and alpha), rows of blocks tightly packed.
pub fn astc(fill: &[u8], outline: &[u8], size: usize) -> Vec<u8> {
    let blocks = size.div_ceil(4);
    let mut out = Vec::with_capacity(blocks * blocks * 16);
    for by in 0..blocks {
        for bx in 0..blocks {
            let cell = |ch: &[u8]| -> [u8; 16] {
                std::array::from_fn(|k| ch[(by * 4 + k / 4).min(size - 1) * size + (bx * 4 + k % 4).min(size - 1)])
            };
            out.extend_from_slice(&astc_block(&cell(fill), &cell(outline)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn astc_icons_decode_to_what_was_drawn() {
        let (fill, outline) = draw(Glyph::XboxB, 28);
        let mut rgba = vec![0u8; 28 * 28 * 4];
        crate::vk::astc::decode_image(&astc(&fill, &outline, 28), 28, 28, 4, 4, false, &mut rgba);
        for (i, p) in rgba.as_chunks::<4>().0.iter().enumerate() {
            // Four levels a block: at most a sixth of the range off.
            assert!(p[0].abs_diff(fill[i]) <= 45 && p[0] == p[1] && p[1] == p[2], "brightness at {i}: {p:?} for {}", fill[i]);
            assert!(p[3].abs_diff(outline[i]) <= 45, "alpha at {i}: {p:?} for {}", outline[i]);
        }
    }

    /// SWRC_ASTC_PREVIEW=file: 28x28 ASTC blocks (rows tightly packed) as a
    /// PGM pair beside it, to look at a title's own icon.
    #[test]
    fn astc_preview() {
        let Some(file) = std::env::var_os("SWRC_ASTC_PREVIEW") else { return };
        let mut rgba = vec![0u8; 28 * 28 * 4];
        crate::vk::astc::decode_image(&std::fs::read(&file).unwrap(), 28, 28, 4, 4, false, &mut rgba);
        std::fs::write(std::path::Path::new(&file).with_extension("rgba"), &rgba).unwrap();
    }

    #[test]
    fn bc4_round_trips_flat_and_two_level_blocks() {
        let flat = [77u8; 16];
        let b = bc4_block(&flat);
        assert_eq!((b[0], b[1]), (77, 77));
        let mut two = [0u8; 16];
        two[5] = 255;
        let b = bc4_block(&two);
        assert_eq!((b[0], b[1]), (255, 0));
        let bits = u64::from_le_bytes([b[2], b[3], b[4], b[5], b[6], b[7], 0, 0]);
        assert_eq!((bits >> 15) & 7, 0, "texel 5 is the top endpoint");
        assert_eq!(bits & 7, 1, "texel 0 is the bottom endpoint");
    }

    #[test]
    fn icons_cut_their_glyph_out_of_a_disc() {
        for g in [Glyph::XboxA, Glyph::Cross, Glyph::Rb, Glyph::Menu] {
            let (red, green) = draw(g, 42);
            assert_eq!(green[0], 0, "corner outside the disc");
            assert_eq!(green[21 * 42 + 21], 255, "centre inside");
            assert!(red.iter().zip(&green).any(|(r, g)| *g == 255 && *r == 0), "{g:?} draws something");
        }
    }

    /// SWRC_PROMPT_PREVIEW=dir: every glyph as a PGM pair (fill, outline).
    #[test]
    fn preview() {
        let Some(dir) = std::env::var_os("SWRC_PROMPT_PREVIEW") else { return };
        use Glyph::*;
        for g in [
            XboxA, XboxB, XboxX, XboxY, Lb, Rb, Lt, Rt, Ls, Rs, Menu, View, Cross, Circle, Square, Triangle, L1, R1, L2, R2, L3, R3, Options, Create,
        ] {
            let (red, green) = draw(g, 84);
            let mut pgm = "P5 84 84 255
"
            .to_string()
            .into_bytes();
            // As the title shows them: a light disc, the glyph dark.
            pgm.extend(red.iter().zip(&green).map(|(r, g)| ((*r as u32 * 200 / 255 + 30) * *g as u32 / 255) as u8));
            std::fs::write(std::path::Path::new(&dir).join(format!("{g:?}.pgm")), pgm).unwrap();
        }
    }

    #[test]
    fn styles_follow_the_controller() {
        assert_eq!(PromptStyle::Auto.resolve(Some("Xbox Wireless Controller")), PromptStyle::Xbox);
        assert_eq!(PromptStyle::Auto.resolve(Some("DualSense Wireless Controller")), PromptStyle::PlayStation);
        assert_eq!(PromptStyle::Auto.resolve(Some("Nintendo Switch Pro Controller")), PromptStyle::Switch);
        assert_eq!(PromptStyle::Auto.resolve(None), PromptStyle::Switch);
        assert_eq!(glyph(PromptStyle::Xbox, gilrs::Button::East), Some(Glyph::XboxB));
        assert_eq!(glyph(PromptStyle::PlayStation, gilrs::Button::East), Some(Glyph::Circle));
        assert_eq!(glyph(PromptStyle::Switch, gilrs::Button::East), None);
    }
}
