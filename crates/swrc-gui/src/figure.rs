//! A little picture for each amiibo on the amiibo page. In order: the
//! player's own picture beside the dump (Blathers.png next to
//! Blathers.bin), the toy's picture from AmiiboAPI when the player allows
//! it (amiibopics.rs; cached, never shipped with Homeport), else our own
//! figure drawn here: a toy on a round stand, lit from the upper left with
//! a soft shadow, in its series' colours, with its initials on it (cards
//! stand in the base as a card). That last one is all code: no Nintendo
//! artwork.

#[allow(unused_imports)]
use crate::i18n::{t, tr};
use eframe::egui::{self, Color32, Pos2, Rect, Shape, Stroke, Vec2, pos2, vec2};
use std::path::{Path, PathBuf};

/// What our own figure is drawn from.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub series: u8,
    /// 0 figure, 1 card, 2 yarn, 3 band, 4 block.
    pub kind: u8,
    pub initials: String,
}

/// The colours of a series: the backdrop, the figure, the stand.
fn palette(series: u8) -> (Color32, Color32, Color32) {
    let c = Color32::from_rgb;
    match series {
        // Super Smash Bros.: red on charcoal, a silver stand.
        0x00 => (c(0x3a, 0x1e, 0x24), c(0xe2, 0x3d, 0x3d), c(0xc9, 0xcf, 0xd8)),
        // Super Mario Bros. and 8-bit Mario: red and gold on blue.
        0x01 | 0x06 => (c(0x24, 0x3d, 0x7a), c(0xe5, 0x2b, 0x25), c(0xf2, 0xc1, 0x3a)),
        // Chibi-Robo!: silver.
        0x02 => (c(0x2a, 0x34, 0x44), c(0xc8, 0xd0, 0xdc), c(0xe8, 0x9a, 0x3a)),
        // Yoshi's Woolly World: green wool.
        0x03 => (c(0x1f, 0x3d, 0x2a), c(0x6b, 0xc4, 0x5a), c(0xf4, 0xf0, 0xe0)),
        // Splatoon: ink pink on purple, a lime stand.
        0x04 => (c(0x2d, 0x1a, 0x45), c(0xf0, 0x3c, 0xa8), c(0xb8, 0xf0, 0x3a)),
        // Animal Crossing: leaf green, a sandy stand.
        0x05 => (c(0x1c, 0x45, 0x3a), c(0x5f, 0xc2, 0x6a), c(0xf1, 0xdc, 0xa7)),
        // The Legend of Zelda: gold on deep green.
        0x09 => (c(0x17, 0x33, 0x2c), c(0xd8, 0xb0, 0x3c), c(0x6e, 0x8c, 0x5a)),
        // Kirby: pink on sky blue.
        0x0c | 0x1e => (c(0x26, 0x40, 0x6e), c(0xf6, 0x92, 0xb8), c(0xf2, 0xd2, 0x4a)),
        // Pokémon: yellow, a red stand.
        0x0d => (c(0x1e, 0x2e, 0x55), c(0xf6, 0xcc, 0x2c), c(0xe2, 0x3d, 0x3d)),
        // Pikmin: leaf green, a red stand.
        0x11 => (c(0x1d, 0x3a, 0x26), c(0x8c, 0xd0, 0x4a), c(0xd8, 0x44, 0x3a)),
        // Fire Emblem: royal blue and gold.
        0x12 => (c(0x18, 0x22, 0x48), c(0x3c, 0x6c, 0xd8), c(0xd8, 0xb4, 0x5a)),
        // Metroid: orange on dark teal.
        0x13 => (c(0x14, 0x2e, 0x34), c(0xec, 0x74, 0x24), c(0x58, 0xc8, 0x5a)),
        // Mega Man: blue.
        0x15 => (c(0x16, 0x2a, 0x4a), c(0x3c, 0x9c, 0xf0), c(0x8c, 0xd8, 0xf8)),
        // Monster Hunter: amber on brown.
        0x0f | 0x18 => (c(0x33, 0x24, 0x18), c(0xd8, 0x8c, 0x3c), c(0x9c, 0x8c, 0x74)),
        // Donkey Kong: brown and red.
        0x1a => (c(0x2a, 0x1e, 0x14), c(0xa8, 0x6a, 0x3a), c(0xd8, 0x3a, 0x30)),
        // Others: Homeport's teal and sand.
        _ => (c(0x16, 0x2c, 0x40), c(0x2e, 0xc4, 0xb6), c(0xff, 0xd1, 0x66)),
    }
}

/// Initials for a name: the first and last words' first letters, or one
/// word's first.
pub fn initials(name: &str) -> String {
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let first = |w: &str| w.chars().next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
    match words.as_slice() {
        [] => "?".into(),
        [one] => first(one),
        [a, .., b] => format!("{}{}", first(a), first(b)),
    }
}

/// `by` > 0 toward white, < 0 toward black.
fn shade(c: Color32, by: f32) -> Color32 {
    let t = by.abs().min(1.0);
    let to = if by > 0.0 { 255.0 } else { 0.0 };
    let m = |v: u8| (v as f32 + (to - v as f32) * t).round() as u8;
    Color32::from_rgb(m(c.r()), m(c.g()), m(c.b()))
}

fn alpha(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a.clamp(0.0, 1.0) * 255.0) as u8)
}

/// A filled shape with a colour per point (a fan from the first point).
fn fan(points: &[(Pos2, Color32)]) -> Shape {
    let mut m = egui::Mesh::default();
    for (p, c) in points {
        m.colored_vertex(*p, *c);
    }
    for i in 1..points.len().saturating_sub(1) {
        m.add_triangle(0, i as u32, i as u32 + 1);
    }
    Shape::mesh(m)
}

/// Points along an ellipse from angle a0 to a1.
fn arc(c: Pos2, r: Vec2, a0: f32, a1: f32, n: usize) -> Vec<Pos2> {
    (0..=n)
        .map(|i| {
            let a = a0 + (a1 - a0) * i as f32 / n as f32;
            c + vec2(a.cos() * r.x, a.sin() * r.y)
        })
        .collect()
}

/// A shaded ball: dark at its rim, lit toward `light`, a small shine.
fn ball(shapes: &mut Vec<Shape>, c: Pos2, r: f32, colour: Color32, light: Vec2) {
    let steps = 8;
    for i in 0..steps {
        let t = i as f32 / steps as f32;
        shapes.push(Shape::circle_filled(c + light * r * 0.42 * t, r * (1.0 - 0.8 * t), shade(colour, -0.3 + 0.6 * t)));
    }
    shapes.push(Shape::circle_filled(c + light * r * 0.52, r * 0.13, alpha(Color32::WHITE, 0.8)));
}

/// Our own figure in `rect`. `sway` (-1..1) turns it a little (the one
/// selected rocks gently).
pub fn draw(p: &egui::Painter, rect: Rect, look: &Look, sway: f32) {
    let (back, body, stand) = palette(look.series);
    let (w, h) = (rect.width(), rect.height());
    let radius = (w * 0.14).round() as u8;
    // Backdrop: the series' colour, a spotlight from above, darker below.
    p.add(Shape::rect_filled(rect, radius, back));
    let clip = p.with_clip_rect(rect.shrink(1.0).intersect(p.clip_rect()));
    let spot = pos2(rect.center().x - w * 0.12, rect.top() + h * 0.28);
    for i in 0..10 {
        let t = i as f32 / 10.0;
        clip.add(Shape::circle_filled(spot, w * (0.95 - 0.7 * t), alpha(shade(back, 0.5), 0.07)));
    }
    let floor = Rect::from_min_max(pos2(rect.left(), rect.top() + h * 0.72), rect.max);
    clip.add(Shape::rect_filled(floor, egui::CornerRadius { nw: 0, ne: 0, sw: radius, se: radius }, alpha(Color32::BLACK, 0.18)));

    let mut s: Vec<Shape> = Vec::new();
    let light = vec2(-0.55 + 0.35 * sway, -0.8).normalized();
    let cx = rect.center().x + sway * w * 0.025;
    // The stand: a disc with a side, on a soft shadow.
    let base_y = rect.top() + h * 0.80;
    let rx = w * 0.36 * (1.0 - 0.04 * sway.abs());
    let ry = rx * 0.30;
    let side = h * 0.055;
    for i in 0..6 {
        let t = i as f32 / 6.0;
        s.push(Shape::ellipse_filled(pos2(cx + w * 0.05, base_y + side + ry * 0.35), vec2(rx * (1.32 - 0.3 * t), ry * (1.5 - 0.4 * t)), alpha(Color32::BLACK, 0.06)));
    }
    let top = arc(pos2(cx, base_y), vec2(rx, ry), 0.0, std::f32::consts::PI, 24);
    let bottom = arc(pos2(cx, base_y + side), vec2(rx, ry), 0.0, std::f32::consts::PI, 24);
    let mut m = egui::Mesh::default();
    for (i, (a, b)) in top.iter().zip(&bottom).enumerate() {
        // Lit on the left, in shade on the right.
        let lit = -0.12 - 0.4 * (1.0 - i as f32 / 24.0);
        m.colored_vertex(*a, shade(stand, lit));
        m.colored_vertex(*b, shade(stand, lit - 0.18));
    }
    for i in 0..24u32 {
        m.add_triangle(2 * i, 2 * i + 1, 2 * i + 2);
        m.add_triangle(2 * i + 1, 2 * i + 3, 2 * i + 2);
    }
    s.push(Shape::mesh(m));
    // Its top, lit from the upper left.
    let mut face: Vec<(Pos2, Color32)> = vec![(pos2(cx - rx * 0.25, base_y - ry * 0.2), shade(stand, 0.25))];
    for (i, q) in arc(pos2(cx, base_y), vec2(rx, ry), 0.0, std::f32::consts::TAU, 40).into_iter().enumerate() {
        let a = i as f32 / 40.0 * std::f32::consts::TAU;
        face.push((q, shade(stand, 0.05 - 0.12 * (a.cos() * 0.6 - a.sin() * 0.4))));
    }
    s.push(fan(&face));
    s.push(Shape::ellipse_stroke(pos2(cx, base_y), vec2(rx, ry), Stroke::new(1.0_f32, alpha(Color32::WHITE, 0.35))));

    let feet = pos2(cx, base_y - ry * 0.15);
    if look.kind == 1 {
        // A card standing in the stand, a little turned.
        let (cw, ch) = (w * 0.46, h * 0.52);
        let lean = sway * cw * 0.08;
        let near = 1.0 + 0.05 * sway;
        let bl = pos2(feet.x - cw / 2.0, feet.y);
        let br = pos2(feet.x + cw / 2.0 * near, feet.y + 1.0);
        let tl = pos2(bl.x + lean + cw * 0.04, feet.y - ch);
        let tr = pos2(br.x + lean - cw * 0.02, feet.y - ch * near);
        let off = vec2(5.0, 4.0);
        s.push(Shape::convex_polygon(vec![tl + off, tr + off, br + vec2(5.0, 0.0), bl + vec2(5.0, 0.0)], alpha(Color32::BLACK, 0.22), Stroke::NONE));
        s.push(Shape::convex_polygon(vec![tl, tr, br, bl], Color32::from_rgb(0xf4, 0xf4, 0xf0), Stroke::NONE));
        let inset = |a: Pos2, b: Pos2| a + (b - a) * 0.08;
        let (itl, itr, ibr, ibl) = (inset(tl, br), inset(tr, bl), inset(br, tl), inset(bl, tr));
        s.push(fan(&[(itl, shade(body, 0.35)), (itr, shade(body, 0.1)), (ibr, shade(body, -0.3)), (ibl, shade(body, -0.05))]));
        // A shine across it.
        let shine = 0.3 + 0.25 * sway;
        let lerp = |a: Pos2, b: Pos2, t: f32| a + (b - a) * t;
        s.push(Shape::convex_polygon(
            vec![lerp(itl, itr, shine), lerp(itl, itr, shine + 0.18), lerp(ibl, ibr, shine - 0.12), lerp(ibl, ibr, shine - 0.3)],
            alpha(Color32::WHITE, 0.16),
            Stroke::NONE,
        ));
        let centre = pos2((itl.x + itr.x + ibl.x + ibr.x) / 4.0, (itl.y + ibl.y) / 2.0);
        p.extend(s);
        letters(p, centre, &look.initials, w * 0.2);
        return;
    }
    // A figure: a rounded body and a head, shaded like a toy.
    let (bw, bh) = (w * 0.58, h * 0.27);
    let neck = feet.y - bh;
    // A dome on straight sides, a little wider at the foot.
    let mut outline: Vec<Pos2> = vec![pos2(feet.x - bw * 0.46, feet.y)];
    outline.extend(arc(pos2(feet.x, neck + bh * 0.45), vec2(bw * 0.42, bh * 0.45), std::f32::consts::PI, std::f32::consts::TAU, 20));
    outline.push(pos2(feet.x + bw * 0.46, feet.y));
    let mut pts: Vec<(Pos2, Color32)> = vec![(pos2(feet.x + light.x * bw * 0.2, neck + bh * 0.45), shade(body, 0.2))];
    for (i, q) in outline.iter().enumerate() {
        let side = (i as f32 / (outline.len() - 1) as f32 - 0.5) * 2.0;
        pts.push((*q, shade(body, -0.05 + 0.3 * side * light.x)));
    }
    // Closed along the foot.
    pts.push(pts[1]);
    s.push(Shape::ellipse_filled(pos2(feet.x + w * 0.04, feet.y + ry * 0.1), vec2(bw * 0.6, ry * 0.45), alpha(Color32::BLACK, 0.25)));
    s.push(fan(&pts));
    // A rim of light down the lit side.
    s.push(Shape::line(outline.iter().take(outline.len() / 2).copied().collect(), Stroke::new(1.2_f32, alpha(Color32::WHITE, 0.35))));
    let head_r = w * 0.18;
    let head = pos2(feet.x + sway * w * 0.01, neck - head_r * 0.55);
    s.push(Shape::circle_filled(head + vec2(3.0, 3.0), head_r, alpha(Color32::BLACK, 0.2)));
    ball(&mut s, head, head_r, shade(body, 0.12), light);
    p.extend(s);
    letters(p, pos2(feet.x, neck + bh * 0.62), &look.initials, w * 0.2);
}

/// The initials, white with a soft drop shadow.
fn letters(p: &egui::Painter, at: Pos2, text: &str, size: f32) {
    let font = crate::look::bold(size);
    p.text(at + vec2(1.0, 1.5), egui::Align2::CENTER_CENTER, tr(text), font.clone(), alpha(Color32::BLACK, 0.45));
    p.text(at, egui::Align2::CENTER_CENTER, tr(text), font, Color32::WHITE);
}

/// The player's own picture for a dump: the same name with .png, .jpg,
/// .jpeg or .webp, beside it.
pub fn own_picture(dump: &Path) -> Option<PathBuf> {
    let stem = dump.file_stem()?.to_string_lossy().to_lowercase();
    std::fs::read_dir(dump.parent()?).ok()?.flatten().map(|e| e.path()).find(|p| {
        p.is_file()
            && p.file_stem().is_some_and(|s| s.to_string_lossy().to_lowercase() == stem)
            && p.extension().is_some_and(|x| ["png", "jpg", "jpeg", "webp"].iter().any(|e| x.eq_ignore_ascii_case(e)))
    })
}

/// Reads a picture (at most 20 MB) as a small image for the card.
pub fn load_picture(path: &Path) -> Option<egui::ColorImage> {
    if std::fs::metadata(path).ok()?.len() > 20 << 20 {
        return None;
    }
    let img = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?;
    let img = small(img).to_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()))
}

/// At most 256 pixels across (never made bigger).
pub fn small(img: image::DynamicImage) -> image::DynamicImage {
    if img.width() > 256 || img.height() > 256 { img.thumbnail(256, 256) } else { img }
}

/// A picture in the card's frame. `fill`: cut to fill it (a photo);
/// else the whole picture on the series' backdrop with a soft floor
/// shadow (a toy's picture with a clear background).
pub fn draw_picture(ui: &mut egui::Ui, rect: Rect, tex: &egui::TextureHandle, series: u8, fill: bool) {
    let [tw, th] = tex.size().map(|v| v as f32);
    let radius = (rect.width() * 0.14).round() as u8;
    if fill {
        let (want, have) = (rect.width() / rect.height(), tw / th);
        let uv = if have > want {
            let f = want / have;
            Rect::from_min_max(pos2(0.5 - f / 2.0, 0.0), pos2(0.5 + f / 2.0, 1.0))
        } else {
            let f = have / want;
            Rect::from_min_max(pos2(0.0, 0.5 - f / 2.0), pos2(1.0, 0.5 + f / 2.0))
        };
        egui::Image::from_texture(tex).uv(uv).corner_radius(radius).paint_at(ui, rect);
    } else {
        let (back, _, _) = palette(series);
        let p = ui.painter();
        p.rect_filled(rect, radius, back);
        let clip = p.with_clip_rect(rect.shrink(1.0).intersect(p.clip_rect()));
        for i in 0..10 {
            let t = i as f32 / 10.0;
            clip.circle_filled(pos2(rect.center().x, rect.top() + rect.height() * 0.3), rect.width() * (0.95 - 0.7 * t), alpha(shade(back, 0.5), 0.07));
        }
        let inner = rect.shrink(rect.width() * 0.08);
        let scale = (inner.width() / tw).min(inner.height() / th);
        let size = vec2(tw, th) * scale;
        let at = Rect::from_min_size(pos2(inner.center().x - size.x / 2.0, inner.bottom() - size.y), size);
        p.add(Shape::ellipse_filled(pos2(at.center().x + 2.0, at.bottom() - 1.0), vec2(size.x * 0.42, rect.height() * 0.04), alpha(Color32::BLACK, 0.3)));
        egui::Image::from_texture(tex).paint_at(ui, at);
    }
    ui.painter().rect_stroke(rect, radius, Stroke::new(1.0_f32, alpha(Color32::WHITE, 0.25)), egui::StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_of_names() {
        assert_eq!(initials("Blathers"), "B");
        assert_eq!(initials("K.K. Slider"), "KS");
        assert_eq!(initials("Mr. Game & Watch"), "MW");
        assert_eq!(initials("Étoile"), "É");
        assert_eq!(initials(""), "?");
    }

    #[test]
    fn finds_the_players_own_picture() {
        let d = std::env::temp_dir().join(format!("homeport-figure-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("Blathers.bin"), [0u8; 540]).unwrap();
        assert_eq!(own_picture(&d.join("Blathers.bin")), None);
        std::fs::write(d.join("blathers.txt"), "x").unwrap();
        assert_eq!(own_picture(&d.join("Blathers.bin")), None);
        image::RgbaImage::from_pixel(40, 20, image::Rgba([10, 200, 30, 255])).save(d.join("Blathers.PNG")).unwrap();
        let p = own_picture(&d.join("Blathers.bin")).unwrap();
        assert_eq!(load_picture(&p).unwrap().size, [40, 20]);
        assert!(load_picture(&d.join("Blathers.bin")).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// Our own figures, big, for looking at them (HOMEPORT_PICTURES=folder).
#[cfg(all(test, windows))]
#[test]
#[ignore]
fn picture_of_figures() {
    let out = PathBuf::from(std::env::var_os("HOMEPORT_PICTURES").expect("HOMEPORT_PICTURES=folder"));
    let mut stage = crate::pictures::Stage::new((1000, 300), 1.0);
    crate::look::install(&stage.ctx);
    let looks = [(0x05, 0, "Blathers"), (0x05, 1, "K.K. Slider"), (0x00, 0, "Mario"), (0x09, 0, "Link"), (0x04, 0, "Inkling"), (0x0d, 0, "Pikachu")];
    let p = stage
        .frame(vec![], true, &mut |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for (i, (series, kind, name)) in looks.iter().enumerate() {
                    let r = Rect::from_min_size(pos2(20.0 + i as f32 * 160.0, 40.0), vec2(150.0, 188.0));
                    draw(ui.painter(), r, &Look { series: *series, kind: *kind, initials: initials(name) }, if i == 2 { 0.7 } else { 0.0 });
                }
            });
        })
        .1
        .unwrap();
    p.save(out.join("amiibo_figures_big.png")).unwrap();
}
