//! The software keyboard: when a game asks for text (a name, a nickname, a
//! search), the game waits while Homeport shows a keyboard over the game
//! window. Type with the PC keyboard, or pick keys with a controller.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// What the game asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prompt {
    /// Title ("What's your name?").
    pub header: String,
    /// Smaller line under it.
    pub sub: String,
    /// Shown in the empty text field.
    pub guide: String,
    /// The text to start from.
    pub initial: String,
    pub min_len: usize,
    pub max_len: usize,
    /// Shown as dots.
    pub password: bool,
    /// Digits only.
    pub numeric: bool,
    /// The game doesn't allow spaces.
    pub no_space: bool,
    /// The game doesn't allow digits.
    pub no_digits: bool,
}

type Reply = Box<dyn FnOnce(Option<String>) + Send>;

struct Pending {
    prompt: Prompt,
    reply: Reply,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);
/// Counts requests, so the keyboard starts fresh for each.
static ASKED: AtomicU64 = AtomicU64::new(0);
/// A game window is open to ask in.
static WINDOW: AtomicBool = AtomicBool::new(false);

/// The game window calls this when it opens (and closes).
pub fn set_window_open(open: bool) {
    WINDOW.store(open, Ordering::SeqCst);
    if !open {
        answer(None);
        crate::party::answer(None);
    }
}

/// Whether a game window is open to ask the player in.
pub fn window_open() -> bool {
    WINDOW.load(Ordering::SeqCst)
}

/// Asks the player; `reply` gets the text, or None if they cancel. Without
/// a window (scripted runs) returns the reply so the caller answers itself.
pub fn ask(prompt: Prompt, reply: Reply) -> Result<(), Reply> {
    if !WINDOW.load(Ordering::SeqCst) {
        return Err(reply);
    }
    let old = PENDING.lock().unwrap().replace(Pending { prompt, reply });
    ASKED.fetch_add(1, Ordering::SeqCst);
    if let Some(old) = old {
        (old.reply)(None);
    }
    Ok(())
}

/// Takes the open request back: the game no longer wants an answer.
pub fn withdraw() {
    *PENDING.lock().unwrap() = None;
}

/// The open request: its number and what it asks.
pub fn current() -> Option<(u64, Prompt)> {
    let p = PENDING.lock().unwrap();
    p.as_ref().map(|p| (ASKED.load(Ordering::SeqCst), p.prompt.clone()))
}

/// Answers the open request.
pub fn answer(text: Option<String>) {
    let p = PENDING.lock().unwrap().take();
    if let Some(p) = p {
        (p.reply)(text);
    }
}

// ---------------------------------------------------------------- the keyboard

const COLS: usize = 11;
/// Letter rows: lower case, upper case, accents and symbols.
const PAGES: [[&str; 4]; 3] = [
    ["1234567890-", "qwertyuiop'", "asdfghjkl?!", "zxcvbnm,.:&"],
    ["1234567890-", "QWERTYUIOP'", "ASDFGHJKL?!", "ZXCVBNM,.:&"],
    ["àáâäãåæçèéê", "ëìíîïñòóôöõ", "øùúûüýÿßœ¡¿", "()+=*/#@%;\""],
];
/// The bottom row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Special {
    Shift,
    Symbols,
    Space,
    Delete,
    Done,
}
const SPECIALS: [(Special, &str, usize); 5] = [
    (Special::Shift, "Shift", 2),
    (Special::Symbols, "àé#", 2),
    (Special::Space, "Space", 3),
    (Special::Delete, "Delete", 2),
    (Special::Done, "OK", 2),
];

/// What the player did this frame (from the keyboard or a controller).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Type(char),
    Move(i32, i32),
    /// The selected key (controller A).
    Press,
    Backspace,
    Space,
    Shift,
    Done,
    Cancel,
}

/// The keyboard's state while a request is open.
#[derive(Debug, Default)]
pub struct Keyboard {
    asked: u64,
    pub prompt: Prompt,
    pub text: Vec<char>,
    /// 0 lower, 1 upper, 2 accents.
    page: usize,
    /// Selected key: row 0-3 letters, 4 the bottom row.
    row: usize,
    col: usize,
    /// Shown briefly when OK can't be used yet.
    pub warning: Option<String>,
}

impl Keyboard {
    /// Follows the open request; true while one is open.
    pub fn sync(&mut self) -> bool {
        match current() {
            Some((n, prompt)) => {
                if n != self.asked {
                    let mut text: Vec<char> = prompt.initial.chars().collect();
                    text.truncate(prompt.max_len);
                    *self = Keyboard {
                        asked: n,
                        prompt,
                        text,
                        row: 1,
                        ..Default::default()
                    };
                }
                true
            }
            None => false,
        }
    }

    fn allowed(&self, c: char) -> bool {
        if c.is_control() {
            return false;
        }
        if self.prompt.numeric {
            return c.is_ascii_digit();
        }
        !(c == ' ' && self.prompt.no_space || c.is_ascii_digit() && self.prompt.no_digits)
    }

    fn push(&mut self, c: char) {
        if self.text.len() < self.prompt.max_len && self.allowed(c) {
            self.text.push(c);
            self.warning = None;
        }
    }

    fn letter_rows(&self) -> [&'static str; 4] {
        if self.prompt.numeric { ["123", "456", "789", "0"] } else { PAGES[self.page] }
    }

    fn row_len(&self, row: usize) -> usize {
        if row == 4 { SPECIALS.len() } else { self.letter_rows()[row].chars().count() }
    }

    /// Handles one action; returns the answer when the player is done
    /// (Some(text)) or cancels (None).
    pub fn act(&mut self, a: Action) -> Option<Option<String>> {
        match a {
            Action::Type(c) => self.push(c),
            Action::Backspace => {
                self.text.pop();
            }
            Action::Space => self.push(' '),
            Action::Shift => self.page = if self.page == 1 { 0 } else { 1 },
            Action::Cancel => return Some(None),
            Action::Done => {
                let min = self.prompt.min_len;
                if self.text.len() < min {
                    self.warning = Some(format!("Enter at least {min} character{}.", if min == 1 { "" } else { "s" }));
                    return None;
                }
                return Some(Some(self.text.iter().collect()));
            }
            Action::Move(dx, dy) => {
                let rows = 5i32;
                let old_len = self.row_len(self.row);
                let new_row = (self.row as i32 + dy).rem_euclid(rows) as usize;
                if dy != 0 {
                    // Keep roughly the same horizontal position.
                    let pos = (self.col as f32 + 0.5) / old_len as f32;
                    self.col = ((pos * self.row_len(new_row) as f32) as usize).min(self.row_len(new_row) - 1);
                }
                self.row = new_row;
                let len = self.row_len(self.row) as i32;
                self.col = (self.col as i32 + dx).rem_euclid(len) as usize;
            }
            Action::Press => {
                if self.row == 4 {
                    match SPECIALS[self.col].0 {
                        Special::Shift => return self.act(Action::Shift),
                        Special::Symbols => self.page = if self.page == 2 { 0 } else { 2 },
                        Special::Space => self.push(' '),
                        Special::Delete => {
                            self.text.pop();
                        }
                        Special::Done => return self.act(Action::Done),
                    }
                } else if let Some(c) = self.letter_rows()[self.row].chars().nth(self.col) {
                    self.push(c);
                    // A capital starts a word, then back to lower case.
                    if self.page == 1 {
                        self.page = 0;
                    }
                }
            }
        }
        None
    }

    /// Draws the keyboard over the frame: the game dimmed, the question and
    /// the text in the upper half, the keys docked at the bottom.
    pub fn draw(&self, buf: &mut [u32], w: usize, h: usize, hint: &str) {
        let font = font();
        let mut c = Canvas { buf, w, h };
        let (fw, fh) = (w as f32, h as f32);
        for p in c.buf.iter_mut() {
            *p = scale_rgb(*p, 0.35);
        }
        // The question and the text.
        let header = if self.prompt.header.is_empty() { "Enter text" } else { &self.prompt.header };
        let mut y = fh * 0.10;
        text_centered(&mut c, font, fw / 2.0, y, fh * 0.046, header, WHITE);
        y += fh * 0.065;
        if !self.prompt.sub.is_empty() {
            text_centered(&mut c, font, fw / 2.0, y, fh * 0.030, &self.prompt.sub, SOFT);
        }
        let field_w = fw * 0.62;
        let fx = (fw - field_w) / 2.0;
        let fy = fh * 0.25;
        let size = fh * 0.056;
        let shown: String = if self.prompt.password {
            "•".repeat(self.text.len())
        } else {
            self.text.iter().collect()
        };
        let blink = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() / 530 % 2 == 0)
            .unwrap_or(true);
        let end = if shown.is_empty() {
            if !self.prompt.guide.is_empty() {
                text_at(&mut c, font, fx + fh * 0.01, fy, size, &self.prompt.guide, DIM);
            }
            fx + fh * 0.01
        } else {
            // The end of long text stays in view.
            let mut s = shown.as_str();
            while text_width(font, size, s) > field_w - fh * 0.03 {
                let mut it = s.chars();
                it.next();
                s = it.as_str();
            }
            text_at(&mut c, font, fx + fh * 0.01, fy, size, s, WHITE)
        };
        if blink {
            rect(&mut c, end + fh * 0.004, fy - size * 0.05, (fh * 0.004).max(2.0), size * 1.1, CYAN, 1.0, 0.0);
        }
        rect(&mut c, fx, fy + size * 1.25, field_w, (fh * 0.003).max(2.0), LINE, 1.0, 0.0);
        let count = format!("{}/{}", self.text.len(), self.prompt.max_len);
        let cs = fh * 0.028;
        text_at(
            &mut c,
            font,
            fx + field_w - text_width(font, cs, &count),
            fy + size * 1.25 + cs * 0.5,
            cs,
            &count,
            SOFT,
        );
        if let Some(wn) = &self.warning {
            text_at(&mut c, font, fx, fy + size * 1.25 + cs * 0.5, cs, wn, WARN);
        }

        // The keyboard panel.
        let top = fh * 0.47;
        let bar = fh * 0.075;
        rect(&mut c, 0.0, top, fw, fh - top, PANEL, 1.0, 0.0);
        rect(&mut c, 0.0, top, fw, 1.0, PANEL_EDGE, 1.0, 0.0);
        rect(&mut c, 0.0, fh - bar, fw, bar, BAR, 1.0, 0.0);
        let gap = fh * 0.011;
        let pad = fh * 0.028;
        let key_h = ((fh - bar - top) - 2.0 * pad - 4.0 * gap) / 5.0;
        let grid_w = (fw * 0.84).min(COLS as f32 * key_h * 1.45 + (COLS - 1) as f32 * gap);
        let key_w = (grid_w - (COLS - 1) as f32 * gap) / COLS as f32;
        let gx = (fw - grid_w) / 2.0;
        let radius = key_h * 0.14;
        let label_size = key_h * 0.46;
        let mut ky = top + pad;
        let draw_key = |c: &mut Canvas, x: f32, y: f32, kw: f32, label: &str, fill: u32, sel: bool| {
            if sel {
                let o = (fh * 0.005).max(2.0);
                rect(c, x - o, y - o, kw + 2.0 * o, key_h + 2.0 * o, CYAN, 1.0, radius + o);
                rect(c, x, y, kw, key_h, KEY_SELECTED, 1.0, radius);
            } else {
                rect(c, x, y, kw, key_h, fill, 1.0, radius);
            }
            text_centered(c, font, x + kw / 2.0, y + (key_h - label_size * 1.2) / 2.0, label_size, label, WHITE);
        };
        for (r, keys) in self.letter_rows().iter().enumerate() {
            let n = keys.chars().count();
            let left = gx + (COLS - n) as f32 * (key_w + gap) / 2.0;
            for (i, ch) in keys.chars().enumerate() {
                let x = left + i as f32 * (key_w + gap);
                draw_key(&mut c, x, ky, key_w, &ch.to_string(), KEY, self.row == r && self.col == i);
            }
            ky += key_h + gap;
        }
        let unit = (grid_w + gap) / COLS as f32;
        let mut kx = gx;
        for (i, (s, label, span)) in SPECIALS.iter().enumerate() {
            let kw = unit * *span as f32 - gap;
            let on = (*s == Special::Shift && self.page == 1) || (*s == Special::Symbols && self.page == 2);
            let fill = match s {
                Special::Done => OK_KEY,
                _ if on => KEY_ON,
                Special::Space => KEY,
                _ => KEY_DARK,
            };
            let label = match s {
                Special::Shift | Special::Symbols if self.prompt.numeric => "",
                Special::Symbols if self.page == 2 => "abc",
                _ => label,
            };
            draw_key(&mut c, kx, ky, kw, label, fill, self.row == 4 && self.col == i);
            kx += unit * *span as f32;
        }

        // The button hints, right-aligned in the bar: "A: type   B: delete".
        let hs = bar * 0.36;
        let mut items: Vec<(&str, &str)> = hint.split("   ").filter_map(|p| p.split_once(": ")).collect();
        items.reverse();
        let mut x = fw - fh * 0.04;
        let cy = fh - bar / 2.0;
        for (button, action) in items {
            x -= text_width(font, hs, action);
            text_at(&mut c, font, x, cy - hs * 0.6, hs, action, WHITE);
            let bs = hs * 0.78;
            let bw = text_width(font, bs, button).max(bs * 0.7) + hs * 0.6;
            let bh = hs * 1.25;
            x -= bw + hs * 0.35;
            rect(&mut c, x, cy - bh / 2.0, bw, bh, WHITE, 1.0, bh / 2.0);
            text_centered(&mut c, font, x + bw / 2.0, cy - bs * 0.62, bs, button, BAR);
            x -= hs * 1.4;
        }
    }
}

const WHITE: u32 = 0xffffff;
const SOFT: u32 = 0xc8c8c8;
const DIM: u32 = 0x8a8a8a;
const LINE: u32 = 0xe6e6e6;
const CYAN: u32 = 0x1edcf0;
const PANEL: u32 = 0x2d2d2d;
const PANEL_EDGE: u32 = 0x4a4a4a;
const BAR: u32 = 0x232323;
const KEY: u32 = 0x4b4b4b;
const KEY_DARK: u32 = 0x3a3a3a;
const KEY_ON: u32 = 0x5f6f86;
const KEY_SELECTED: u32 = 0x5c5c5c;
const OK_KEY: u32 = 0x2f6fe0;
const WARN: u32 = 0xffb347;

fn scale_rgb(p: u32, f: f32) -> u32 {
    let ch = |s: u32| (((p >> s) & 0xff) as f32 * f) as u32;
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

fn blend(dst: u32, src: u32, a: f32) -> u32 {
    if a >= 1.0 {
        return src;
    }
    let ch = |s: u32| {
        let d = ((dst >> s) & 0xff) as f32;
        let v = ((src >> s) & 0xff) as f32;
        (d + (v - d) * a) as u32
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

pub(crate) struct Canvas<'a> {
    pub buf: &'a mut [u32],
    pub w: usize,
    pub h: usize,
}

impl Canvas<'_> {
    fn put(&mut self, x: i64, y: i64, color: u32, a: f32) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h && a > 0.0 {
            let i = y as usize * self.w + x as usize;
            self.buf[i] = blend(self.buf[i], color, a);
        }
    }
}

/// A rectangle, with rounded corners of radius `r` (anti-aliased).
#[allow(clippy::too_many_arguments)]
pub(crate) fn rect(c: &mut Canvas, x: f32, y: f32, rw: f32, rh: f32, color: u32, alpha: f32, r: f32) {
    let (x0, y0) = (x.floor().max(0.0) as i64, y.floor().max(0.0) as i64);
    let (x1, y1) = (((x + rw).ceil() as i64).min(c.w as i64), ((y + rh).ceil() as i64).min(c.h as i64));
    for py in y0..y1 {
        for px in x0..x1 {
            let (cx, cy) = (px as f32 + 0.5, py as f32 + 0.5);
            // Coverage of the pixel: edges and corners.
            let edge = (cx - x + 0.5).min(x + rw - cx + 0.5).min(cy - y + 0.5).min(y + rh - cy + 0.5).clamp(0.0, 1.0);
            let mut a = edge;
            if r > 0.0 {
                let qx = (x + r - cx).max(cx - (x + rw - r)).max(0.0);
                let qy = (y + r - cy).max(cy - (y + rh - r)).max(0.0);
                if qx > 0.0 && qy > 0.0 {
                    a = a.min((r - (qx * qx + qy * qy).sqrt() + 0.5).clamp(0.0, 1.0));
                }
            }
            c.put(px, py, color, a * alpha);
        }
    }
}

// ---------------------------------------------------------------- text

/// The keyboard's font: the console's system font when its shared fonts
/// were given, else one of the PC's.
static FONT: Mutex<Option<ab_glyph::FontArc>> = Mutex::new(None);
static FONT_READY: std::sync::OnceLock<Option<ab_glyph::FontArc>> = std::sync::OnceLock::new();

/// Uses this TrueType font (the console's standard shared font).
pub fn set_font(ttf: Vec<u8>) {
    if let Ok(f) = ab_glyph::FontArc::try_from_vec(ttf) {
        *FONT.lock().unwrap() = Some(f);
    }
}

pub(crate) fn font() -> Option<&'static ab_glyph::FontArc> {
    FONT_READY
        .get_or_init(|| {
            FONT.lock().unwrap().clone().or_else(|| {
                let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
                [
                    format!(r"{windir}\Fonts\segoeui.ttf"),
                    "/usr/share/fonts/TTF/DejaVuSans.ttf".into(),
                    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf".into(),
                    "/usr/share/fonts/noto/NotoSans-Regular.ttf".into(),
                ]
                .iter()
                .find_map(|p| std::fs::read(p).ok().and_then(|b| ab_glyph::FontArc::try_from_vec(b).ok()))
            })
        })
        .as_ref()
}

pub(crate) fn text_width(font: Option<&ab_glyph::FontArc>, size: f32, text: &str) -> f32 {
    use ab_glyph::{Font, ScaleFont};
    match font {
        Some(f) => {
            let s = f.as_scaled(size);
            text.chars().map(|ch| s.h_advance(f.glyph_id(ch))).sum()
        }
        None => text.chars().count() as f32 * 8.0 * (size / 8.0).round().max(1.0),
    }
}

/// Draws `text` with its top at `y`; returns where it ends.
pub(crate) fn text_at(c: &mut Canvas, font: Option<&ab_glyph::FontArc>, x: f32, y: f32, size: f32, text: &str, color: u32) -> f32 {
    use ab_glyph::{Font, ScaleFont, point};
    let Some(f) = font else {
        let scale = (size / 8.0).round().max(1.0) as usize;
        draw_text(c, (x.max(0.0) as usize, y.max(0.0) as usize), text, color, scale);
        return x + text_width(None, size, text);
    };
    let s = f.as_scaled(size);
    let base = y + s.ascent();
    let mut pen = x;
    for ch in text.chars() {
        let id = f.glyph_id(ch);
        let g = id.with_scale_and_position(size, point(pen, base));
        if let Some(o) = f.outline_glyph(g) {
            let b = o.px_bounds();
            o.draw(|gx, gy, cov| c.put(b.min.x as i64 + gx as i64, b.min.y as i64 + gy as i64, color, cov.min(1.0)));
        }
        pen += s.h_advance(id);
    }
    pen
}

fn text_centered(c: &mut Canvas, font: Option<&ab_glyph::FontArc>, cx: f32, y: f32, size: f32, text: &str, color: u32) {
    let w = text_width(font, size, text);
    text_at(c, font, cx - w / 2.0, y, size, text, color);
}

/// Text in the 8x8 font (with accents), `scale` pixels per font pixel: the
/// fallback when no font file is found.
pub(crate) fn draw_text(c: &mut Canvas, (x, y): (usize, usize), text: &str, color: u32, scale: usize) {
    use font8x8::UnicodeFonts;
    for (i, ch) in text.chars().enumerate() {
        let ch = if ch == '…' { '.' } else { ch };
        let Some(glyph) = font8x8::BASIC_FONTS.get(ch).or_else(|| font8x8::LATIN_FONTS.get(ch)) else {
            continue;
        };
        for (gy, row) in glyph.iter().enumerate() {
            for gx in 0..8 {
                if row & (1 << gx) == 0 {
                    continue;
                }
                for sy in 0..scale {
                    let py = y + gy * scale + sy;
                    if py >= c.h {
                        continue;
                    }
                    for sx in 0..scale {
                        let px = x + (i * 8 + gx) * scale + sx;
                        if px < c.w {
                            c.buf[py * c.w + px] = color;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kb(max: usize) -> Keyboard {
        Keyboard {
            prompt: Prompt {
                max_len: max,
                ..Default::default()
            },
            row: 1,
            ..Default::default()
        }
    }

    #[test]
    fn typing_respects_the_limit_and_rules() {
        let mut k = kb(3);
        for c in "abcd".chars() {
            k.act(Action::Type(c));
        }
        assert_eq!(k.text.iter().collect::<String>(), "abc");
        k.act(Action::Backspace);
        k.prompt.no_space = true;
        k.act(Action::Space);
        assert_eq!(k.text.len(), 2);
        k.prompt.numeric = true;
        k.act(Action::Type('x'));
        k.act(Action::Type('7'));
        assert_eq!(k.text.iter().collect::<String>(), "ab7");
    }

    #[test]
    fn controller_picks_keys() {
        let mut k = kb(12);
        // Row 1 starts at 'q'; right twice is 'e'.
        k.act(Action::Move(2, 0));
        k.act(Action::Press);
        k.act(Action::Shift);
        k.act(Action::Press);
        assert_eq!(k.text.iter().collect::<String>(), "eE");
        // Wraps left, and the bottom row's OK finishes.
        k.act(Action::Move(-3, 0));
        assert_eq!(k.col, COLS - 1);
        k.act(Action::Move(0, 3));
        assert_eq!(k.row, 4);
        k.col = SPECIALS.len() - 1;
        assert_eq!(k.act(Action::Press), Some(Some("eE".to_string())));
    }

    #[test]
    fn minimum_length_blocks_done() {
        let mut k = kb(12);
        k.prompt.min_len = 2;
        k.act(Action::Type('a'));
        assert_eq!(k.act(Action::Done), None);
        assert!(k.warning.is_some());
        k.act(Action::Type('b'));
        assert_eq!(k.act(Action::Done), Some(Some("ab".to_string())));
        assert_eq!(k.act(Action::Cancel), Some(None));
    }

    #[test]
    fn asks_only_with_a_window() {
        let got = std::sync::Arc::new(Mutex::new(None));
        assert!(ask(Prompt::default(), Box::new(|_| {})).is_err());
        set_window_open(true);
        let g = got.clone();
        assert!(
            ask(
                Prompt {
                    header: "Name?".into(),
                    ..Default::default()
                },
                Box::new(move |t| *g.lock().unwrap() = Some(t))
            )
            .is_ok()
        );
        assert_eq!(current().unwrap().1.header, "Name?");
        answer(Some("Ash".into()));
        assert_eq!(*got.lock().unwrap(), Some(Some("Ash".to_string())));
        assert!(current().is_none());
        set_window_open(false);
    }

    #[test]
    fn draws_at_any_size() {
        let mut k = kb(12);
        k.prompt.header = "What's your name?".into();
        k.text = "Ash".chars().collect();
        for (w, h) in [(1280, 720), (2560, 1440), (640, 360)] {
            let mut buf = vec![0u32; w * h];
            k.draw(&mut buf, w, h, "A: type   B: delete   +: OK");
            assert!(buf.contains(&CYAN));
        }
    }
}

/// Renders the keyboard to a BMP for a look at it:
/// SWRC_KB_PREVIEW=out.bmp [SWRC_KB_FONTS=dir] cargo test -p swrc-runtime --lib swkbd::preview -- --ignored
#[cfg(test)]
mod preview {
    use super::*;

    #[test]
    #[ignore]
    fn preview() {
        let Some(out) = std::env::var_os("SWRC_KB_PREVIEW") else { return };
        if let Some(dir) = std::env::var_os("SWRC_KB_FONTS") {
            let f = crate::services::sdk::SharedFonts::load(Some(std::path::Path::new(&dir)));
            let (off, size) = f.regions[0];
            set_font(f.memory[off as usize..(off + size) as usize].to_vec());
        }
        let (w, h) = (1280usize, 720usize);
        let mut buf: Vec<u32> = (0..w * h).map(|i| if (i / w + i % w) / 40 % 2 == 0 { 0x7aa0c8 } else { 0x9cc0a0 }).collect();
        let mut k = Keyboard {
            prompt: Prompt {
                header: "What is your name?".into(),
                max_len: 12,
                ..Default::default()
            },
            row: 2,
            col: 4,
            ..Default::default()
        };
        k.text = "Ash".chars().collect();
        k.draw(&mut buf, w, h, "A: Type   B: Delete   X: Shift   Y: Space   Menu: OK");
        let mut bmp = Vec::new();
        let row = w * 3;
        let size = 54 + row * h;
        bmp.extend_from_slice(b"BM");
        for v in [size as u32, 0, 54, 40, w as u32, h as u32] {
            bmp.extend_from_slice(&v.to_le_bytes());
        }
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&24u16.to_le_bytes());
        for v in [0u32, (row * h) as u32, 2835, 2835, 0, 0] {
            bmp.extend_from_slice(&v.to_le_bytes());
        }
        for y in (0..h).rev() {
            for x in 0..w {
                let p = buf[y * w + x];
                bmp.extend_from_slice(&[p as u8, (p >> 8) as u8, (p >> 16) as u8]);
            }
        }
        std::fs::write(out, bmp).unwrap();
    }
}
