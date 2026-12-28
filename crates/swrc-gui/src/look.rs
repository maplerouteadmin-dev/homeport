//! Homeport's look: the fonts, springs for things that move, each game's
//! colours (taken from its own picture) and the harbour behind it all.

#[allow(unused_imports)]
use crate::i18n::{t, tr};
use eframe::egui::{self, Color32, Pos2, Rect, Vec2, pos2, vec2};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::brand;

/// Bold text: the fonts have no weights of their own in egui.
pub fn bold(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name("bold".into()))
}

pub fn plain(size: f32) -> egui::FontId {
    egui::FontId::proportional(size)
}

/// Bold words for labels and buttons.
pub fn strong(text: impl Into<String>, size: f32) -> egui::RichText {
    egui::RichText::new(tr(text.into())).font(bold(size))
}

/// Rubik (SIL Open Font License, assets/Rubik-OFL.txt), egui's own fonts
/// behind it for symbols.
pub fn fonts() -> egui::FontDefinitions {
    let mut f = egui::FontDefinitions::default();
    let mut add = |name: &str, data: &'static [u8]| {
        f.font_data.insert(name.to_owned(), std::sync::Arc::new(egui::FontData::from_static(data)));
    };
    add("rubik", include_bytes!("../assets/Rubik-Regular.ttf"));
    add("rubik_bold", include_bytes!("../assets/Rubik-Bold.ttf"));
    let rest = f.families[&egui::FontFamily::Proportional].clone();
    let with = |first: &str| std::iter::once(first.to_owned()).chain(rest.iter().cloned()).collect::<Vec<_>>();
    let (a, b) = (with("rubik"), with("rubik_bold"));
    f.families.insert(egui::FontFamily::Proportional, a);
    f.families.insert(egui::FontFamily::Name("bold".into()), b);
    f
}

/// Fonts, sizes, colours and rounding for every widget.
pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.all_styles_mut(|s| {
        use egui::TextStyle as T;
        s.text_styles = [
            (T::Small, plain(12.0)),
            (T::Body, plain(14.0)),
            (T::Button, plain(14.0)),
            (T::Heading, bold(20.0)),
            (T::Monospace, egui::FontId::monospace(13.0)),
        ]
        .into();
        s.spacing.button_padding = vec2(12.0, 6.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.visuals = visuals();
    });
}

fn visuals() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    let round = egui::CornerRadius::same(10);
    v.panel_fill = brand::PANEL;
    v.window_fill = brand::PANEL;
    v.window_corner_radius = egui::CornerRadius::same(20);
    v.window_stroke = egui::Stroke::new(1.0_f32, brand::EDGE);
    v.menu_corner_radius = egui::CornerRadius::same(14);
    v.extreme_bg_color = brand::NAVY;
    v.faint_bg_color = brand::CARD;
    v.selection.bg_fill = brand::TEAL.gamma_multiply(0.6);
    v.hyperlink_color = brand::TEAL;
    v.override_text_color = None;
    for (w, fill, text) in [
        (&mut v.widgets.noninteractive, brand::CARD, brand::TEXT),
        (&mut v.widgets.inactive, brand::BUTTON, brand::TEXT),
        (&mut v.widgets.hovered, brand::BUTTON_HOT, Color32::WHITE),
        // Also what the controller is on: white words, readable on the
        // button's own fill and beside a checkbox (on the panel).
        (&mut v.widgets.active, ACTIVE, Color32::WHITE),
        (&mut v.widgets.open, brand::BUTTON_HOT, Color32::WHITE),
    ] {
        w.corner_radius = round;
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.fg_stroke = egui::Stroke::new(1.5_f32, text);
    }
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, brand::EDGE);
    v.widgets.hovered.bg_stroke = egui::Stroke::new(1.5_f32, brand::TEAL);
    v.widgets.hovered.expansion = 1.5;
    v.widgets.active.bg_stroke = egui::Stroke::new(2.0_f32, Color32::WHITE);
    v.widgets.active.expansion = 0.0;
    v
}

/// Pressed, or the controller on it: a deeper teal than the brand's, for
/// white words on it.
const ACTIVE: Color32 = Color32::from_rgb(0x14, 0x7a, 0x71);

/// Something that moves to where it should be, a little past it, and stays.
#[derive(Clone, Copy, Debug, Default)]
pub struct Spring {
    pub at: f32,
    pub to: f32,
    speed: f32,
}

impl Spring {
    pub fn still(at: f32) -> Spring {
        Spring { at, to: at, speed: 0.0 }
    }

    /// A nudge (a bump against the end of a list).
    pub fn push(&mut self, speed: f32) {
        self.speed += speed;
    }

    /// Moves on by `dt` seconds; true while it still moves. `stiff` is how
    /// quick it is, `damp` below 1 lets it swing past.
    pub fn step(&mut self, dt: f32, stiff: f32, damp: f32) -> bool {
        // A long gap (the window slept) is one ordinary frame.
        let mut left = if dt > 0.1 { 1.0 / 60.0 } else { dt };
        let k = stiff * stiff;
        while left > 0.0 {
            let h = left.min(1.0 / 240.0);
            self.speed += (k * (self.to - self.at) - 2.0 * damp * stiff * self.speed) * h;
            self.at += self.speed * h;
            left -= h;
        }
        let near = 0.0005 * self.to.abs().max(1.0);
        if (self.to - self.at).abs() < near && self.speed.abs() < near * 20.0 {
            *self = Spring::still(self.to);
            return false;
        }
        true
    }
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let c = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(c(a.r(), b.r()), c(a.g(), b.g()), c(a.b(), b.b()), c(a.a(), b.a()))
}

/// Text that can be read on `fill`.
pub fn ink(fill: Color32) -> Color32 {
    let l = fill.r() as f32 * 0.299 + fill.g() as f32 * 0.587 + fill.b() as f32 * 0.114;
    if l > 140.0 { brand::NAVY } else { Color32::WHITE }
}

/// A game's picture and what is made from it.
#[derive(Clone)]
pub struct Art {
    /// The whole picture (256 x 256); None: a game without one.
    pub cover: Option<egui::TextureHandle>,
    /// The picture washed out to soft colours, for the background.
    pub wash: Option<egui::TextureHandle>,
    /// Its main colour, bright enough for a button.
    pub accent: Color32,
    /// Another of its colours.
    pub second: Color32,
}

/// The main colour of a picture and another that differs from it.
pub fn colours(img: &image::RgbImage) -> Option<(Color32, Color32)> {
    const BINS: usize = 24;
    let mut weight = [0.0f32; BINS];
    let mut sum = [[0.0f32; 3]; BINS];
    for p in img.pixels() {
        let c = [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0];
        let (max, min) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
        let d = max - min;
        if max < 0.2 || d < 0.15 {
            continue;
        }
        let hue = if max == c[0] {
            ((c[1] - c[2]) / d).rem_euclid(6.0)
        } else if max == c[1] {
            (c[2] - c[0]) / d + 2.0
        } else {
            (c[0] - c[1]) / d + 4.0
        } / 6.0;
        let w = (d / max).powf(1.5) * max;
        let b = ((hue * BINS as f32) as usize).min(BINS - 1);
        weight[b] += w;
        for i in 0..3 {
            sum[b][i] += c[i] * w;
        }
    }
    if weight.iter().sum::<f32>() < img.pixels().len() as f32 * 0.02 {
        return None;
    }
    // Neighbouring hues count together.
    let around = |b: usize| weight[(b + BINS - 1) % BINS] * 0.6 + weight[b] + weight[(b + 1) % BINS] * 0.6;
    let best = |ok: &dyn Fn(usize) -> bool| (0..BINS).filter(|b| ok(*b) && weight[*b] > 0.0).max_by(|a, b| around(*a).total_cmp(&around(*b)));
    let first = best(&|_| true)?;
    let apart = |b: usize| {
        let d = b.abs_diff(first);
        d.min(BINS - d) >= 5
    };
    let vivid = |b: usize| {
        let c: Vec<f32> = sum[b].iter().map(|x| x / weight[b]).collect();
        let max = c[0].max(c[1]).max(c[2]).max(0.01);
        let min = c[0].min(c[1]).min(c[2]);
        // Bright, and never so pale or so harsh that text gets lost.
        let want = ((max - min) / max).clamp(0.5, 0.78);
        let have = ((max - min) / max).max(0.01);
        let to = |x: f32| ((1.0 - (1.0 - x / max) * want / have) * 0.95 * 255.0).clamp(0.0, 255.0) as u8;
        Color32::from_rgb(to(c[0]), to(c[1]), to(c[2]))
    };
    let a = vivid(first);
    Some((a, best(&apart).map_or(brand::SAND, vivid)))
}

/// Colours mixed by blurring go grey: this brings them back.
fn vivid(mut img: image::RgbImage) -> image::RgbImage {
    for p in img.pixels_mut() {
        let l = p[0] as f32 * 0.299 + p[1] as f32 * 0.587 + p[2] as f32 * 0.114;
        for c in &mut p.0 {
            *c = (l * 0.92 + (*c as f32 - l) * 1.9).clamp(0.0, 255.0) as u8;
        }
    }
    img
}

/// The games' pictures, by folder.
#[derive(Default)]
pub struct Arts(HashMap<PathBuf, Art>);

impl Arts {
    pub fn forget(&mut self, folder: &Path) {
        self.0.remove(folder);
    }

    pub fn of(&mut self, ctx: &egui::Context, folder: &Path) -> Art {
        if let Some(a) = self.0.get(folder) {
            return a.clone();
        }
        let img = crate::steam::icon_jpeg(folder)
            .and_then(|j| image::load_from_memory_with_format(&j, image::ImageFormat::Jpeg).ok())
            .map(|i| i.to_rgb8());
        let art = match img {
            None => Art::plain(),
            Some(img) => {
                let load = |what: &str, i: &image::RgbImage| {
                    let size = [i.width() as usize, i.height() as usize];
                    ctx.load_texture(format!("{what} {}", folder.display()), egui::ColorImage::from_rgb(size, i), egui::TextureOptions::LINEAR)
                };
                use image::imageops::{FilterType, blur, resize};
                let small = resize(&img, 48, 48, FilterType::Triangle);
                let (accent, second) = colours(&small).unwrap_or((brand::TEAL, brand::SAND));
                Art { wash: Some(load("wash", &vivid(blur(&small, 3.6)))), cover: Some(load("cover", &img)), accent, second }
            }
        };
        self.0.insert(folder.to_path_buf(), art.clone());
        art
    }
}

impl Art {
    pub fn plain() -> Art {
        Art { cover: None, wash: None, accent: brand::TEAL, second: brand::SAND }
    }
}

/// All of a texture.
pub const WHOLE: Rect = Rect { min: Pos2::ZERO, max: Pos2 { x: 1.0, y: 1.0 } };

/// The harbour: a game's colours over the whole of `rect`, dark enough to
/// read on, and waves along the bottom. `shown` fades it in; `swell` is
/// where the waves are (they move when the player does).
pub fn harbour(p: &egui::Painter, rect: Rect, art: &Art, shown: f32, swell: f32) {
    let a = |c: Color32, k: f32| c.gamma_multiply(k * shown);
    let base = mix(brand::NAVY, art.accent, 0.14);
    p.rect_filled(rect, 0.0, a(base, 1.0));
    if let Some(w) = &art.wash {
        // As wide as the window, the middle of the picture.
        let part = (rect.height() / rect.width()).min(1.0);
        let uv = Rect::from_min_max(pos2(0.0, 0.5 - part / 2.0), pos2(1.0, 0.5 + part / 2.0));
        p.image(w.id(), rect, uv, a(Color32::WHITE, 0.80));
    }
    // Darker towards the bottom, where the words are.
    let mut m = egui::Mesh::default();
    let stops = [(0.0, 0.22), (0.45, 0.34), (0.72, 0.72), (1.0, 0.86)];
    for (i, (y, k)) in stops.iter().enumerate() {
        let c = a(base, *k);
        let y = rect.top() + rect.height() * y;
        m.colored_vertex(pos2(rect.left(), y), c);
        m.colored_vertex(pos2(rect.right(), y), c);
        if i > 0 {
            let n = (i as u32) * 2;
            m.add_triangle(n - 2, n - 1, n);
            m.add_triangle(n - 1, n + 1, n);
        }
    }
    p.add(m);
    waves(p, rect, art, shown, swell);
}

/// Three rows of waves along the bottom of `rect`.
pub fn waves(p: &egui::Painter, rect: Rect, art: &Art, shown: f32, swell: f32) {
    let h = rect.height();
    for (i, (up, tall, long, speed, k)) in [(0.150, 0.018, 0.0105, 0.6, 0.15), (0.105, 0.015, 0.0135, -0.9, 0.20), (0.062, 0.012, 0.017, 1.3, 0.26)].into_iter().enumerate() {
        let c = mix(brand::NAVY, if i == 1 { art.second } else { art.accent }, 0.85).gamma_multiply(k * shown);
        let mut m = egui::Mesh::default();
        let n = (rect.width() / 10.0).ceil() as u32;
        for j in 0..=n {
            let x = rect.left() + rect.width() * j as f32 / n as f32;
            let t = (x - rect.left()) * long + swell * speed + i as f32 * 1.7;
            let y = rect.bottom() - h * (up + tall * (t.sin() + 0.35 * (t * 2.1 + 1.0).sin()));
            m.colored_vertex(pos2(x, y), c);
            m.colored_vertex(pos2(x, rect.bottom()), c);
            if j > 0 {
                let v = j * 2;
                m.add_triangle(v - 2, v - 1, v);
                m.add_triangle(v - 1, v + 1, v);
            }
        }
        p.add(m);
    }
}

/// A game's picture with round corners and a soft shadow; a paper-boat card
/// in the game's colour when it has none. `grey`: not ready to play.
pub fn cover(ui: &egui::Ui, rect: Rect, art: &Art, name: &str, grey: bool, lift: f32) {
    let r = (rect.width() * 0.11).min(250.0);
    let p = ui.painter();
    p.add(
        egui::epaint::Shadow { offset: [0, (4.0 + 12.0 * lift) as i8], blur: (14.0 + 22.0 * lift) as u8, spread: 0, color: Color32::from_black_alpha(110) }
            .as_shape(rect, r),
    );
    match &art.cover {
        Some(t) => {
            let tint = if grey { Color32::from_gray(95) } else { Color32::WHITE };
            egui::Image::new(t).uv(WHOLE).corner_radius(r).tint(tint).paint_at(ui, rect);
        }
        None => {
            p.rect_filled(rect, r, mix(brand::CARD, brand::TEAL, 0.16));
            p.text(rect.center() - vec2(0.0, rect.height() * 0.10), egui::Align2::CENTER_CENTER, t("⚓"), plain(rect.width() * 0.34), brand::TEAL.gamma_multiply(0.8));
            let g = p.layout(tr(name.to_owned()), bold((rect.width() * 0.075).max(11.0)), brand::TEXT, rect.width() * 0.84);
            // Centred, each line too.
            let mut job = (*g.job).clone();
            job.halign = egui::Align::Center;
            let g = p.layout_job(job);
            p.galley(pos2(rect.center().x, rect.bottom() - rect.height() * 0.09 - g.size().y), g, brand::TEXT);
        }
    }
}

/// A round-ended button that swells under the pointer or the controller.
pub struct Pill<'a> {
    pub text: &'a str,
    pub fill: Color32,
    pub size: f32,
    /// Chosen with the controller.
    pub hot: bool,
    pub on: bool,
}

impl Pill<'_> {
    pub fn width(&self, ui: &egui::Ui) -> f32 {
        ui.painter().layout_no_wrap(tr(self.text.to_owned()), bold(self.size), Color32::WHITE).size().x + self.size * 2.6
    }

    pub fn show(&self, ui: &mut egui::Ui) -> egui::Response {
        let size = vec2(self.width(ui), self.size * 2.5);
        let (rect, r) = ui.allocate_exact_size(size, if self.on { egui::Sense::click() } else { egui::Sense::hover() });
        self.paint(ui, rect, &r);
        r.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    pub fn paint(&self, ui: &egui::Ui, rect: Rect, r: &egui::Response) {
        let hot = self.on && (self.hot || r.hovered() || r.has_focus());
        let k = ui.ctx().animate_bool_with_time(r.id.with("hot"), hot, 0.10);
        let down = if r.is_pointer_button_down_on() { 2.0 } else { 0.0 };
        let rect = rect.expand2(Vec2::splat(2.5 * k - down));
        let round = rect.height() / 2.0;
        let fill = if self.on { mix(self.fill, Color32::WHITE, 0.14 * k) } else { mix(self.fill, brand::CARD, 0.7) };
        let p = ui.painter();
        if self.hot || r.has_focus() {
            p.rect_stroke(rect.expand(4.0), round + 4.0, egui::Stroke::new(3.0_f32, Color32::WHITE), egui::StrokeKind::Middle);
        }
        p.rect_filled(rect, round, fill);
        let c = if self.on { ink(fill) } else { brand::MUTED };
        p.text(rect.center(), egui::Align2::CENTER_CENTER, tr(self.text), bold(self.size), c);
    }
}

/// A greeting for the time of day.
pub fn greeting() -> &'static str {
    match clock().0 {
        5..=11 => "Good morning!",
        12..=17 => "Good afternoon!",
        18..=22 => "Good evening!",
        _ => "Up late?",
    }
}

/// The local time (hour, minute).
pub fn clock() -> (u32, u32) {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetLocalTime(t: *mut [u16; 8]);
        }
        let mut t = [0u16; 8];
        unsafe { GetLocalTime(&mut t) };
        (t[4] as u32, t[5] as u32)
    }
    #[cfg(not(windows))]
    {
        unsafe extern "C" {
            fn localtime_r(t: *const i64, out: *mut [i32; 16]) -> *mut [i32; 16];
        }
        let now = crate::games::now_secs() as i64;
        // struct tm starts with the second, minute and hour.
        let mut tm = [0i32; 16];
        unsafe { localtime_r(&now, &mut tm) };
        (tm[2] as u32, tm[1] as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relative_luminance(c: Color32) -> f32 {
        let channel = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (light, dark) = (relative_luminance(a), relative_luminance(b));
        (light.max(dark) + 0.05) / (light.min(dark) + 0.05)
    }

    /// A checkbox's or radio button's words are drawn on the panel in the
    /// colour of its state: the controller's focus is the active state.
    #[test]
    fn focused_checkbox_words_read_on_the_panel() {
        let v = visuals();
        for bg in [brand::PANEL, brand::CARD, brand::NAVY] {
            let ratio = contrast(v.widgets.active.fg_stroke.color, bg);
            assert!(ratio >= 4.5, "focused words on {bg:?}: {ratio:.2}:1");
        }
    }

    #[test]
    fn button_text_meets_wcag_contrast() {
        let v = visuals();
        for (name, widget) in [
            ("inactive", &v.widgets.inactive),
            ("hovered", &v.widgets.hovered),
            ("active", &v.widgets.active),
            ("open", &v.widgets.open),
        ] {
            let ratio = contrast(widget.fg_stroke.color, widget.bg_fill);
            assert!(ratio >= 4.5, "{name} button contrast is {ratio:.2}:1");
        }
    }

    #[test]
    fn springs_settle() {
        let mut s = Spring::still(0.0);
        s.to = 1.0;
        let mut past = false;
        let n = (0..600).take_while(|_| { past |= s.at > 1.0; s.step(1.0 / 60.0, 18.0, 0.7) }).count();
        assert!(n < 60, "{n} frames");
        assert!(past && s.at == 1.0);
    }

    #[test]
    fn colour_of_a_picture() {
        // Mostly red with some blue, on white.
        let img = image::RgbImage::from_fn(48, 48, |x, _| image::Rgb(if x < 20 { [220, 30, 40] } else if x < 30 { [30, 60, 220] } else { [255, 255, 255] }));
        let (a, b) = colours(&img).unwrap();
        assert!(a.r() > 200 && a.g() < 120 && a.b() < 120, "{a:?}");
        assert!(b.b() > 200 && b.r() < 120, "{b:?}");
        assert!(colours(&image::RgbImage::from_pixel(8, 8, image::Rgb([90, 90, 90]))).is_none());
    }
}
