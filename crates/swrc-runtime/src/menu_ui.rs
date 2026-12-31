//! The in-game Homeport menu (F1, or − and + together on a controller),
//! drawn in the style of the console's own settings: the game dimmed
//! behind a rounded dark panel, pages down the left, settings as rows with
//! their value on the right, the selected row in a cyan frame, and the
//! buttons to press along the bottom. Also the start-up hint.
//!
//! The pages' content comes from devices.rs as lines of text: the first is
//! the page title, then rows (label and value split by a run of spaces,
//! "< value >" for one that changes with left/right), then notes.

use crate::swkbd::{Canvas, font, rect, text_at, text_width};

const PANEL: u32 = 0x2b2b2b;
const SIDE: u32 = 0x232323;
const LINE: u32 = 0x3c3c3c;
const TEXT: u32 = 0xffffff;
const MUTED: u32 = 0xa6a6a6;
const CYAN: u32 = 0x00c8e6;
const ROW_ON: u32 = 0x353a3d;

pub const PAGES: [&str; 5] = ["Game", "Controllers", "Graphics", "Performance", "Debug"];

/// One row of a page.
enum Row {
    Item {
        label: String,
        value: String,
        arrows: bool,
        selected: bool,
    },
    Note(String),
    Gap,
}

/// Splits "Label      value" at its first run of two or more spaces.
fn split_columns(text: &str) -> (String, String) {
    let t = text.trim();
    match t.find("  ") {
        Some(i) => (t[..i].trim().to_owned(), t[i..].trim().to_owned()),
        None => (t.to_owned(), String::new()),
    }
}

/// The page's rows from its lines: those between the first two blank lines
/// are settings rows (a highlighted line is a row too); others are notes.
fn rows(lines: &[(String, bool)], all_notes: bool) -> Vec<Row> {
    let mut out = Vec::new();
    let mut blanks = 0;
    for (text, selected) in lines.iter().skip(1) {
        if text.trim().is_empty() {
            blanks += 1;
            if !out.is_empty() {
                out.push(Row::Gap);
            }
            continue;
        }
        let in_rows = !all_notes && blanks == 1;
        if *selected || in_rows {
            let (label, value) = split_columns(text);
            let v = value.trim();
            let arrows = v.starts_with('<') && v.ends_with('>');
            let value = if arrows { v[1..v.len() - 1].trim().to_owned() } else { v.to_owned() };
            out.push(Row::Item {
                label,
                value,
                arrows,
                selected: *selected,
            });
        } else {
            out.push(Row::Note(text.trim().to_owned()));
        }
    }
    while matches!(out.last(), Some(Row::Gap)) {
        out.pop();
    }
    out
}

/// Words of `text` in lines no wider than `width`.
fn wrap(text: &str, size: f32, width: f32) -> Vec<String> {
    let f = font();
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in text.split(' ') {
        let next = if cur.is_empty() { word.to_owned() } else { format!("{cur} {word}") };
        if !cur.is_empty() && text_width(f, size, &next) > width {
            lines.push(std::mem::take(&mut cur));
            cur = word.to_owned();
        } else {
            cur = next;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// A button picture for the hint bar: a round or pill-shaped badge.
fn badge(c: &mut Canvas, x: f32, cy: f32, s: f32, label: &str) -> f32 {
    let f = font();
    // Symbols (− +) read better larger than letters.
    let symbol = label.chars().count() == 1 && !label.chars().all(char::is_alphanumeric);
    let size = if symbol { 22.0 * s } else { 15.0 * s };
    let tw = text_width(f, size, label);
    let h = 26.0 * s;
    let w = (tw + 14.0 * s).max(h);
    rect(c, x, cy - h / 2.0, w, h, TEXT, 1.0, h / 2.0);
    // − and + drawn as bars, exactly centred (a font's glyphs sit off
    // centre).
    if matches!(label, "−" | "-" | "+") {
        let (bx, bw, bh) = (x + w / 2.0, 11.0 * s, 2.4 * s);
        rect(c, bx - bw / 2.0, cy - bh / 2.0, bw, bh, PANEL, 1.0, bh / 2.0);
        if label == "+" {
            rect(c, bx - bh / 2.0, cy - bw / 2.0, bh, bw, PANEL, 1.0, bh / 2.0);
        }
        return x + w;
    }
    text_at(c, f, x + (w - tw) / 2.0, cy - size * if symbol { 0.66 } else { 0.62 }, size, label, PANEL);
    x + w
}

/// Hints along the bottom: (buttons, what they do), right to left order
/// kept as given.
fn hints(c: &mut Canvas, right: f32, cy: f32, s: f32, items: &[(&[&str], &str)]) {
    let f = font();
    let size = 17.0 * s;
    // Measure, then draw from the left so the group ends at `right`.
    let mut width = 0.0;
    for (buttons, label) in items {
        for b in buttons.iter() {
            width += (text_width(f, 15.0 * s, b) + 14.0 * s).max(26.0 * s) + 4.0 * s;
        }
        width += 6.0 * s + text_width(f, size, label) + 26.0 * s;
    }
    let mut x = right - width;
    for (buttons, label) in items {
        for b in buttons.iter() {
            x = badge(c, x, cy, s, b) + 4.0 * s;
        }
        x += 6.0 * s;
        x = text_at(c, f, x, cy - size * 0.6, size, label, TEXT) + 26.0 * s;
    }
}

/// How far to scroll a list of rows `heights` tall into a window `room`
/// tall so the row `selected` is in view: none when it all fits, otherwise
/// the selected row centred, clamped to the list's ends.
fn scroll_offset(heights: &[f32], selected: Option<usize>, room: f32) -> f32 {
    let total: f32 = heights.iter().sum();
    if total <= room + 0.5 {
        return 0.0;
    }
    let Some(sel) = selected else { return 0.0 };
    let start: f32 = heights[..sel].iter().sum();
    let mid = start + heights[sel] / 2.0;
    (mid - room / 2.0).clamp(0.0, total - room)
}

/// Draws the menu over the game. `page`: which of PAGES is open. Returns the
/// box for the Performance page's frame graph (x, y, w, h), when asked for
/// `graph_rows` lines of room.
pub fn draw(
    buf: &mut [u32],
    w: usize,
    h: usize,
    page: usize,
    lines: &[(String, bool)],
    controller: bool,
    graph_rows: usize,
) -> Option<(usize, usize, usize, usize)> {
    let mut c = Canvas { buf, w, h };
    let s = (h as f32 / 720.0).clamp(0.75, 2.2);
    let f = font();
    // The game, dimmed.
    for p in c.buf.iter_mut() {
        let ch = |sh: u32| ((((*p >> sh) & 0xff) * 38) / 100) << sh;
        *p = ch(16) | ch(8) | ch(0);
    }
    let margin = (36.0 * s).min(w as f32 * 0.04);
    let (px, py) = (margin, margin);
    let (pw, ph) = (w as f32 - 2.0 * margin, h as f32 - 2.0 * margin);
    rect(&mut c, px, py, pw, ph, PANEL, 0.97, 18.0 * s);
    // Header: the menu's name and the page's title.
    let head = 70.0 * s;
    let title = lines
        .first()
        .map(|l| l.0.split("   ").next().unwrap_or("").trim().to_owned())
        .unwrap_or_default();
    let x_text = px + 34.0 * s;
    let after = text_at(&mut c, f, x_text, py + 20.0 * s, 26.0 * s, "Homeport", TEXT);
    text_at(&mut c, f, after + 18.0 * s, py + 25.0 * s, 20.0 * s, &title, MUTED);
    rect(&mut c, px + 22.0 * s, py + head, pw - 44.0 * s, (1.5 * s).max(1.0), LINE, 1.0, 0.0);
    // Pages down the left.
    let foot = 64.0 * s;
    let side_w = (220.0 * s).min(pw * 0.28);
    let body_top = py + head + 1.0;
    let body_h = ph - head - foot;
    rect(
        &mut c,
        px + 22.0 * s,
        body_top + 10.0 * s,
        side_w - 22.0 * s,
        body_h - 20.0 * s,
        SIDE,
        1.0,
        10.0 * s,
    );
    for (i, name) in PAGES.iter().enumerate() {
        let y = body_top + 24.0 * s + i as f32 * 52.0 * s;
        if i == page {
            rect(&mut c, px + 30.0 * s, y, 5.0 * s, 34.0 * s, CYAN, 1.0, 2.5 * s);
        }
        text_at(&mut c, f, px + 48.0 * s, y + 5.0 * s, 20.0 * s, name, if i == page { CYAN } else { TEXT });
    }
    // The page's rows.
    let cx = px + side_w + 28.0 * s;
    let cw = pw - side_w - 56.0 * s;
    let rows = rows(lines, page == 3);
    let items = rows.iter().filter(|r| matches!(r, Row::Item { .. })).count();
    // Room between the header and the hint bar; the list never draws over
    // the bar. Long pages (Buttons) scroll to keep the selected row in view.
    let top = body_top + 14.0 * s;
    let bottom = body_top + body_h - 8.0 * s;
    let note_lines: Vec<Vec<String>> = rows
        .iter()
        .map(|r| if let Row::Note(t) = r { wrap(t, 16.0 * s, cw - 20.0 * s) } else { Vec::new() })
        .collect();
    let notes_h: f32 = rows
        .iter()
        .zip(&note_lines)
        .map(|(r, l)| match r {
            Row::Note(_) => l.len() as f32 * 24.0 * s,
            Row::Gap => 12.0 * s,
            Row::Item { .. } => 0.0,
        })
        .sum::<f32>()
        + graph_rows as f32 * 22.0 * s;
    let room = (bottom - top - notes_h).max(60.0 * s);
    let row_h = if items == 0 { 0.0 } else { (room / items as f32).clamp(30.0 * s, 56.0 * s) };
    let label_size = (row_h * 0.38).clamp(14.0 * s, 21.0 * s);
    let heights: Vec<f32> = rows
        .iter()
        .zip(&note_lines)
        .map(|(r, l)| match r {
            Row::Item { .. } => row_h,
            Row::Gap if page == 3 && graph_rows > 0 => graph_rows as f32 * 22.0 * s + 12.0 * s,
            Row::Gap => 12.0 * s,
            Row::Note(_) => l.len() as f32 * 24.0 * s,
        })
        .collect();
    let selected = rows.iter().position(|r| matches!(r, Row::Item { selected: true, .. }));
    let offset = scroll_offset(&heights, selected, bottom - top);
    let total: f32 = heights.iter().sum();
    let fits = |y: f32, hgt: f32| y >= top - 0.5 && y + hgt <= bottom + 0.5;
    let mut y = top - offset;
    let mut graph = None;
    let mut graph_placed = graph_rows == 0;
    for ((r, hgt), lines) in rows.iter().zip(&heights).zip(&note_lines) {
        match r {
            Row::Item {
                label,
                value,
                arrows,
                selected,
            } if fits(y, row_h) => {
                if *selected {
                    rect(&mut c, cx - 4.0 * s, y + 2.0 * s, cw + 8.0 * s, row_h - 4.0 * s, CYAN, 1.0, 8.0 * s);
                    rect(&mut c, cx - 1.0 * s, y + 5.0 * s, cw + 2.0 * s, row_h - 10.0 * s, ROW_ON, 1.0, 6.0 * s);
                } else {
                    rect(&mut c, cx + 6.0 * s, y + row_h - 1.0, cw - 12.0 * s, 1.0, LINE, 1.0, 0.0);
                }
                let ty = y + (row_h - label_size) / 2.0 - 2.0 * s;
                text_at(&mut c, f, cx + 16.0 * s, ty, label_size, label, TEXT);
                let shown = if *arrows { format!("‹  {value}  ›") } else { value.clone() };
                let vw = text_width(f, label_size, &shown);
                text_at(
                    &mut c,
                    f,
                    cx + cw - 16.0 * s - vw,
                    ty,
                    label_size,
                    &shown,
                    if *selected || *arrows { CYAN } else { MUTED },
                );
            }
            Row::Gap if !graph_placed && page == 3 => {
                graph = Some((
                    (cx + 8.0 * s) as usize,
                    (y + 6.0 * s) as usize,
                    (cw - 16.0 * s) as usize,
                    (graph_rows as f32 * 22.0 * s) as usize,
                ));
                graph_placed = true;
            }
            Row::Note(_) => {
                for (i, l) in lines.iter().enumerate() {
                    let ly = y + i as f32 * 24.0 * s;
                    if fits(ly, 24.0 * s) {
                        text_at(&mut c, f, cx + 10.0 * s, ly + 4.0 * s, 16.0 * s, l, MUTED);
                    }
                }
            }
            _ => {}
        }
        y += hgt;
    }
    // A scroll bar when the page is longer than the room.
    if total > bottom - top + 0.5 {
        let track = bottom - top;
        let bar_h = (track * track / total).max(24.0 * s);
        let bar_y = top + (track - bar_h) * (offset / (total - track));
        rect(&mut c, cx + cw + 10.0 * s, top, 4.0 * s, track, LINE, 1.0, 2.0 * s);
        rect(&mut c, cx + cw + 10.0 * s, bar_y, 4.0 * s, bar_h, MUTED, 1.0, 2.0 * s);
    }
    // The buttons to press.
    let fy = py + ph - foot;
    rect(&mut c, px + 22.0 * s, fy, pw - 44.0 * s, (1.5 * s).max(1.0), LINE, 1.0, 0.0);
    let hy = fy + foot / 2.0;
    if controller {
        hints(
            &mut c,
            px + pw - 30.0 * s,
            hy,
            s,
            &[(&["A"], "Choose"), (&["B"], "Back"), (&["LB", "RB"], "Pages"), (&["−", "+"], "Close")],
        );
    } else {
        hints(
            &mut c,
            px + pw - 30.0 * s,
            hy,
            s,
            &[(&["Enter"], "Choose"), (&["Esc"], "Back"), (&["Tab"], "Pages"), (&["F1"], "Close")],
        );
    }
    graph
}

/// The performance figures in a box at the top left (Stats: On screen).
pub fn draw_stats(buf: &mut [u32], w: usize, h: usize, text: &str) {
    let s = (h as f32 / 720.0).clamp(0.75, 2.2);
    let mut c = Canvas { buf, w, h };
    let (lines, width, height) = stats_box(s, text);
    rect(&mut c, 12.0 * s, 12.0 * s, width, height, 0x111111, 0.72, 8.0 * s);
    for (i, l) in lines.iter().enumerate() {
        text_at(&mut c, font(), 24.0 * s, 19.0 * s + i as f32 * 21.0 * s, 15.0 * s, l, TEXT);
    }
}

/// The figures' lines and their box's size at scale `s`.
fn stats_box(s: f32, text: &str) -> (Vec<&str>, f32, f32) {
    let parts: Vec<&str> = text.split("  |  ").map(str::trim).filter(|p| !p.is_empty()).collect();
    let lines: Vec<&str> = if parts.is_empty() { vec![text] } else { parts };
    let width = lines.iter().map(|l| text_width(font(), 15.0 * s, l)).fold(0.0_f32, f32::max) + 24.0 * s;
    let height = lines.len() as f32 * 21.0 * s + 14.0 * s;
    (lines, width, height)
}

/// The figures drawn over a `w` x `h` RGBA frame as only the pixels they
/// cover (x, y, width, height, 0x00RRGGBB), as [`draw_stats`] draws them:
/// the frame can then go to the screen as it came, without converting the
/// whole of it (three passes over 15 MB a frame at 1440p, on the window's
/// thread, which delayed every frame shown with the figures on).
pub fn stats_patch(rgba: &[u8], w: usize, h: usize, text: &str) -> Option<(usize, usize, usize, usize, Vec<u32>)> {
    let s = (h as f32 / 720.0).clamp(0.75, 2.2);
    let (_, width, height) = stats_box(s, text);
    let pw = ((12.0 * s + width).ceil() as usize + 2).min(w);
    let ph = ((12.0 * s + height).ceil() as usize + 2).min(h);
    if pw == 0 || ph == 0 || rgba.len() < w * h * 4 {
        return None;
    }
    let mut px = Vec::with_capacity(pw * ph);
    for row in 0..ph {
        px.extend(rgba[row * w * 4..(row * w + pw) * 4].as_chunks::<4>().0.iter().map(|p| u32::from_be_bytes([0, p[0], p[1], p[2]])));
    }
    // Drawn at the frame's scale onto the corner it covers.
    let mut c = Canvas { buf: &mut px, w: pw, h: ph };
    let (lines, width, height) = stats_box(s, text);
    rect(&mut c, 12.0 * s, 12.0 * s, width, height, 0x111111, 0.72, 8.0 * s);
    for (i, l) in lines.iter().enumerate() {
        text_at(&mut c, font(), 24.0 * s, 19.0 * s + i as f32 * 21.0 * s, 15.0 * s, l, TEXT);
    }
    Some((0, 0, pw, ph, px))
}

/// The start-up hint: how to open the menu, at the bottom of the screen,
/// fading out over its last second (`fade` 1 → 0).
pub fn draw_hint(buf: &mut [u32], w: usize, h: usize, controller: bool, fade: f32) {
    let mut c = Canvas { buf, w, h };
    let s = (h as f32 / 720.0).clamp(0.75, 2.2);
    let f = font();
    let size = 19.0 * s;
    let (lead, keys, tail): (&str, &[&str], &str) = if controller {
        ("Press", &["−", "+"], "together for the Homeport menu")
    } else {
        ("Press", &["F1"], "for the Homeport menu")
    };
    let keys_w: f32 = keys.iter().map(|k| (text_width(f, 15.0 * s, k) + 14.0 * s).max(26.0 * s) + 6.0 * s).sum();
    let total = text_width(f, size, lead) + 12.0 * s + keys_w + 6.0 * s + text_width(f, size, tail);
    let bw = total + 48.0 * s;
    let bh = 52.0 * s;
    let (bx, by) = ((w as f32 - bw) / 2.0, h as f32 - bh - 36.0 * s);
    rect(&mut c, bx, by, bw, bh, 0x1e1e1e, 0.88 * fade, bh / 2.0);
    if fade < 0.35 {
        return;
    }
    let cy = by + bh / 2.0;
    let mut x = bx + 24.0 * s;
    x = text_at(&mut c, f, x, cy - size * 0.62, size, lead, TEXT) + 12.0 * s;
    for k in keys {
        x = badge(&mut c, x, cy, s, k) + 6.0 * s;
    }
    text_at(&mut c, f, x + 6.0 * s, cy - size * 0.62, size, tail, TEXT);
}

/// Before the game's first picture: its name, what the start is doing
/// (`startup::line`: "Starting…", or the first play's shader step with how
/// far it is and about how long is left) and three dots lit in turn, so
/// that a long start (Breath of the Wild's took 15 s and more on a Steam
/// Deck; a first play's shader step minutes) does not look like a hang on
/// a black screen. `fraction`: how much of a step with a known size is
/// done (a bar under the line). `first_play`: a word that only the first
/// start takes this long.
pub fn draw_loading(buf: &mut [u32], w: usize, h: usize, title: &str, line: &str, fraction: Option<f32>, first_play: bool, secs: f32) {
    buf.fill(0x101418);
    let mut c = Canvas { buf, w, h };
    let s = (h as f32 / 720.0).clamp(0.75, 2.2);
    let f = font();
    let y = h as f32 * 0.38;
    let size = 34.0 * s;
    let title = if title.trim().is_empty() || title == "swrc" { "Homeport" } else { title.strip_prefix("swrc - ").unwrap_or(title) };
    // A long name in smaller type rather than off the edges.
    let size = size.min((w as f32 - 64.0 * s) / text_width(f, size, title).max(1.0) * size);
    text_at(&mut c, f, (w as f32 - text_width(f, size, title)) / 2.0, y, size, title, TEXT);
    let sub = 20.0 * s;
    let mut ly = y + 56.0 * s;
    for l in wrap(line, sub, w as f32 - 96.0 * s) {
        text_at(&mut c, f, (w as f32 - text_width(f, sub, &l)) / 2.0, ly, sub, &l, MUTED);
        ly += 30.0 * s;
    }
    let mut dy = ly + 14.0 * s;
    if let Some(done) = fraction {
        let (bw, bh) = ((w as f32 * 0.4).min(520.0 * s), 6.0 * s);
        let bx = (w as f32 - bw) / 2.0;
        rect(&mut c, bx, dy, bw, bh, LINE, 1.0, bh / 2.0);
        rect(&mut c, bx, dy, (bw * done.clamp(0.0, 1.0)).max(bh), bh, CYAN, 1.0, bh / 2.0);
        dy += bh + 24.0 * s;
    }
    let lit = (secs * 2.0) as usize % 3;
    for i in 0..3 {
        let x = w as f32 / 2.0 + (i as f32 - 1.0) * 24.0 * s;
        rect(&mut c, x - 5.0 * s, dy, 10.0 * s, 10.0 * s, if i == lit { CYAN } else { LINE }, 1.0, 5.0 * s);
    }
    if first_play {
        let small = 16.0 * s;
        let note = "Only a game's first play takes this long: later starts are quicker.";
        text_at(&mut c, f, (w as f32 - text_width(f, small, note)) / 2.0, h as f32 - 64.0 * s, small, note, MUTED);
    }
}

/// A short message on the picture, and when it goes.
static NOTICE: std::sync::Mutex<Option<(String, std::time::Instant)>> = std::sync::Mutex::new(None);

/// Shows `text` over the game for five seconds; play goes on meanwhile.
pub fn notify(text: &str) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    *NOTICE.lock().unwrap_or_else(|e| e.into_inner()) = Some((text.to_owned(), until));
}

/// The message to show now.
pub fn notice() -> Option<String> {
    let n = NOTICE.lock().unwrap_or_else(|e| e.into_inner());
    n.as_ref().filter(|n| std::time::Instant::now() < n.1).map(|n| n.0.clone())
}

/// Draws `notify`'s message at the bottom of the screen.
pub fn draw_notice(buf: &mut [u32], w: usize, h: usize, text: &str) {
    let mut c = Canvas { buf, w, h };
    let s = (h as f32 / 720.0).clamp(0.75, 2.2);
    let f = font();
    let size = 22.0 * s;
    let lines = wrap(text, size, w as f32 - 96.0 * s);
    let bw = lines.iter().map(|l| text_width(f, size, l)).fold(0.0_f32, f32::max) + 48.0 * s;
    let bh = lines.len() as f32 * 30.0 * s + 24.0 * s;
    let (bx, by) = ((w as f32 - bw) / 2.0, h as f32 - bh - 28.0 * s);
    rect(&mut c, bx, by, bw, bh, 0x1e1e1e, 0.92, 12.0 * s);
    for (i, l) in lines.iter().enumerate() {
        let x = (w as f32 - text_width(f, size, l)) / 2.0;
        text_at(&mut c, f, x, by + (14.0 + i as f32 * 30.0) * s, size, l, TEXT);
    }
}

/// A message the player closes (A or B): the text, and what to do then.
type Closed = Box<dyn FnOnce() + Send>;
static MESSAGE: std::sync::Mutex<Option<(String, Closed, std::time::Instant)>> = std::sync::Mutex::new(None);

/// Shows `text` in a box over the game until the player closes it, then
/// runs `closed`. The game goes on behind it (a library applet it waits
/// for, say). Without a window (headless) nobody can close it: `closed` is
/// handed back.
pub fn message(text: &str, closed: Closed) -> Result<(), Closed> {
    if !crate::swkbd::window_open() {
        return Err(closed);
    }
    let old = MESSAGE.lock().unwrap_or_else(|e| e.into_inner()).replace((text.to_owned(), closed, std::time::Instant::now()));
    if let Some((_, f, _)) = old {
        f();
    }
    Ok(())
}

/// The message showing, if any.
pub fn message_text() -> Option<String> {
    MESSAGE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|m| m.0.clone())
}

/// How long the message has shown, in seconds.
pub fn message_age() -> Option<f32> {
    MESSAGE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|m| m.2.elapsed().as_secs_f32())
}

/// The player closed the message.
pub fn close_message() {
    let m = MESSAGE.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some((_, f, _)) = m {
        f();
    }
}

/// Draws `message`'s box in the middle of the screen, the game dimmed.
pub fn draw_message(buf: &mut [u32], w: usize, h: usize, text: &str) {
    let mut c = Canvas { buf, w, h };
    rect(&mut c, 0.0, 0.0, w as f32, h as f32, 0x000000, 0.55, 0.0);
    let s = (h as f32 / 720.0).clamp(0.75, 2.2);
    let f = font();
    let size = 24.0 * s;
    let bw = (720.0 * s).min(w as f32 - 32.0 * s);
    let lines = wrap(text, size, bw - 80.0 * s);
    let bh = lines.len() as f32 * 34.0 * s + 120.0 * s;
    let (bx, by) = ((w as f32 - bw) / 2.0, (h as f32 - bh) / 2.0);
    rect(&mut c, bx, by, bw, bh, PANEL, 0.97, 14.0 * s);
    for (i, l) in lines.iter().enumerate() {
        let x = (w as f32 - text_width(f, size, l)) / 2.0;
        text_at(&mut c, f, x, by + (32.0 + i as f32 * 34.0) * s, size, l, TEXT);
    }
    let ly = by + bh - 64.0 * s;
    rect(&mut c, bx + 24.0 * s, ly - 12.0 * s, bw - 48.0 * s, 1.0 * s.max(1.0), LINE, 1.0, 0.0);
    let ok = "(A)  OK";
    let osz = 22.0 * s;
    text_at(&mut c, f, (w as f32 - text_width(f, osz, ok)) / 2.0, ly + 4.0 * s, osz, ok, CYAN);
}

/// "Connect controllers" (the game asks for players, party play): a box per
/// player, filled in the order controllers joined.
pub fn draw_join(buf: &mut [u32], w: usize, h: usize, min: u8, max: u8, names: &[String]) {
    let mut c = Canvas { buf, w, h };
    rect(&mut c, 0.0, 0.0, w as f32, h as f32, 0x000000, 0.55, 0.0);
    let s = (h as f32 / 720.0).clamp(0.75, 2.2);
    let f = font();
    let (bw, row) = (640.0 * s, 46.0 * s);
    let bh = 150.0 * s + row * max as f32;
    let (bx, by) = ((w as f32 - bw) / 2.0, (h as f32 - bh) / 2.0);
    rect(&mut c, bx, by, bw, bh, PANEL, 0.96, 14.0 * s);
    let x = bx + 32.0 * s;
    text_at(&mut c, f, x, by + 22.0 * s, 26.0 * s, "Connect controllers", TEXT);
    let players = if min == max { format!("{max}") } else { format!("{min}-{max}") };
    let sub = format!("Press a button on each controller to join ({players} players). The keyboard counts as one.");
    text_at(&mut c, f, x, by + 60.0 * s, 15.0 * s, &sub, MUTED);
    for i in 0..max as usize {
        let y = by + 96.0 * s + row * i as f32;
        let joined = names.get(i);
        rect(
            &mut c,
            x,
            y,
            bw - 64.0 * s,
            row - 8.0 * s,
            if joined.is_some() { ROW_ON } else { SIDE },
            1.0,
            6.0 * s,
        );
        let label = format!("Player {}", i + 1);
        text_at(
            &mut c,
            f,
            x + 14.0 * s,
            y + 8.0 * s,
            18.0 * s,
            &label,
            if joined.is_some() { CYAN } else { MUTED },
        );
        let who = joined.map(String::as_str).unwrap_or("press a button...");
        text_at(
            &mut c,
            f,
            x + 150.0 * s,
            y + 8.0 * s,
            18.0 * s,
            who,
            if joined.is_some() { TEXT } else { LINE + 0x404040 },
        );
    }
    let foot = if names.len() >= min as usize && !names.is_empty() {
        "Player 1: A or Enter to start, B or Esc to cancel"
    } else {
        "Player 1: B or Esc to cancel"
    };
    text_at(&mut c, f, x, by + bh - 40.0 * s, 15.0 * s, foot, MUTED);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The figures as a patch are the pixels the whole-frame drawing makes.
    #[test]
    fn stats_patch_matches_drawing_the_whole_frame() {
        let (w, h) = (1280usize, 720usize);
        let rgba: Vec<u8> = (0..w * h).flat_map(|i| [(i % 251) as u8, (i % 13) as u8 * 9, (i / w) as u8, 255]).collect();
        let text = "61.3 fps  |  frametime 16.3 ms (worst 39.2 ms)  |  CPU 27%";
        let mut whole: Vec<u32> = rgba.as_chunks::<4>().0.iter().map(|p| u32::from_be_bytes([0, p[0], p[1], p[2]])).collect();
        draw_stats(&mut whole, w, h, text);
        let (x, y, pw, ph, px) = stats_patch(&rgba, w, h, text).unwrap();
        assert_eq!((x, y), (0, 0));
        assert!(pw > 100 && ph > 40 && pw < w && ph < h);
        for row in 0..ph {
            assert_eq!(&px[row * pw..(row + 1) * pw], &whole[row * w..row * w + pw], "row {row}");
        }
        // Nothing drawn outside the patch.
        let untouched = |i: usize| u32::from_be_bytes([0, rgba[i * 4], rgba[i * 4 + 1], rgba[i * 4 + 2]]);
        assert!((0..h).all(|r| (pw..w).all(|c| whole[r * w + c] == untouched(r * w + c))));
        assert!((ph..h).all(|r| (0..w).all(|c| whole[r * w + c] == untouched(r * w + c))));
    }

    /// SWRC_JOIN_PREVIEW=out.bmp cargo test -p swrc-runtime --lib menu_ui::tests::join_preview -- --ignored
    #[test]
    #[ignore]
    fn join_preview() {
        let (w, h) = (1280usize, 720usize);
        let mut buf = vec![0x3060a0u32; w * h];
        draw_join(&mut buf, w, h, 2, 4, &["Keyboard".into(), "Xbox Wireless Controller".into()]);
        let rgba: Vec<u8> = buf.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
        let out = std::env::var("SWRC_JOIN_PREVIEW").unwrap_or_else(|_| "join_preview.bmp".into());
        crate::display::Frame {
            width: w as u32,
            height: h as u32,
            rgba,
        }
        .write_bmp(std::path::Path::new(&out))
        .unwrap();
    }

    /// The start-up picture in each of its states, as BMPs in the folder
    /// SWRC_LOADING_PREVIEW (default: the temp folder):
    /// cargo test -p swrc-runtime --lib menu_ui::tests::loading_preview -- --ignored
    #[test]
    #[ignore]
    fn loading_preview() {
        let dir = std::env::var_os("SWRC_LOADING_PREVIEW").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let states: [(&str, &str, &str, Option<f32>, bool, (usize, usize)); 7] = [
            ("starting", "Pokémon Shield", "Starting…", None, false, (1280, 720)),
            ("seconds", "Pokémon Shield", "Starting: 1 min 20 s…", None, false, (1280, 720)),
            ("reading", "Pokémon Shield", "Loading the game: 1.1 GB read…", None, false, (1280, 720)),
            ("graphics", "Pokémon Shield", "Setting up the graphics: 15 s…", None, false, (1280, 720)),
            ("warm", "Pokémon Shield", "Getting the game ready for its first play: 1,234 of 5,000 (about 2 min)…", Some(0.247), true, (1280, 720)),
            ("made", "The Legend of Zelda: Tears of the Kingdom", "Getting the game ready for its first play: 42…", None, true, (1920, 1080)),
            ("deck", "The Legend of Zelda: Tears of the Kingdom", "Getting the game ready for its first play: 1,234 of 5,000 (about 2 min)…", Some(0.247), true, (640, 400)),
        ];
        for (name, title, line, fraction, first_play, (w, h)) in states {
            let mut buf = vec![0u32; w * h];
            draw_loading(&mut buf, w, h, title, line, fraction, first_play, 0.6);
            let rgba: Vec<u8> = buf.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
            crate::display::Frame { width: w as u32, height: h as u32, rgba }.write_bmp(&dir.join(format!("loading_{name}.bmp"))).unwrap();
        }
    }

    /// The amiibo page as devices.rs lays it out:
    /// SWRC_AMIIBO_PREVIEW=out.bmp cargo test -p swrc-runtime --lib menu_ui::tests::amiibo_preview -- --ignored
    #[test]
    #[ignore]
    fn amiibo_preview() {
        let (w, h) = (1280usize, 800usize);
        let mut buf = vec![0x3060a0u32; w * h];
        let f = |file: &str, name: &str, about: &str| (std::path::PathBuf::from(file), name.to_string(), about.to_string());
        let files = vec![
            f("Blathers.bin", "Blathers", "Animal Crossing card"),
            f("Isabelle.bin", "Isabelle", "Animal Crossing"),
            f("K.K..bin", "K.K. Slider", "Animal Crossing"),
            f("Mario.nfc", "Mario", "Super Smash Bros."),
        ];
        let on = std::path::PathBuf::from("Blathers.bin");
        let lines = crate::devices::amiibo_lines(&files, 2, Some(&on), "Blathers is on the reader.", Some(false));
        draw(&mut buf, w, h, 0, &lines, true, 0);
        let rgba: Vec<u8> = buf.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
        let out = std::env::var("SWRC_AMIIBO_PREVIEW").unwrap_or_else(|_| "amiibo_preview.bmp".into());
        crate::display::Frame { width: w as u32, height: h as u32, rgba }.write_bmp(std::path::Path::new(&out)).unwrap();
    }

    #[test]
    fn long_pages_scroll_to_the_selected_row() {
        let h = vec![30.0f32; 20]; // 600 tall in a 400 window
        assert_eq!(scroll_offset(&h, Some(0), 400.0), 0.0);
        assert_eq!(scroll_offset(&h, Some(19), 400.0), 200.0);
        let o = scroll_offset(&h, Some(10), 400.0);
        assert!(o > 0.0 && 10.0 * 30.0 - o >= 0.0 && 11.0 * 30.0 - o <= 400.0);
        assert_eq!(scroll_offset(&h[..10], Some(9), 400.0), 0.0);
        assert_eq!(scroll_offset(&h, None, 400.0), 0.0);
    }

    /// Nothing of a long list is drawn into the hint bar at the bottom.
    #[test]
    fn long_list_stays_above_the_hint_bar() {
        let (w, h) = (1280usize, 800usize);
        let mut lines: Vec<(String, bool)> = vec![("Buttons".into(), false), (String::new(), false)];
        for i in 0..24 {
            lines.push((format!("Switch button {i}        Value {i}"), i == 22));
        }
        lines.push((String::new(), false));
        lines.push(("* = changed from the layout.".into(), false));
        let mut with: Vec<u32> = vec![0; w * h];
        draw(&mut with, w, h, 1, &lines, true, 0);
        let mut without: Vec<u32> = vec![0; w * h];
        draw(&mut without, w, h, 1, &lines[..1], true, 0);
        // The footer: from the bar's line to the panel's bottom.
        let s = (h as f32 / 720.0).clamp(0.75, 2.2);
        let margin = (36.0 * s).min(w as f32 * 0.04);
        let fy = (h as f32 - margin - 64.0 * s) as usize;
        for row in fy..h {
            assert_eq!(&with[row * w..(row + 1) * w], &without[row * w..(row + 1) * w], "row {row}");
        }
        if let Some(out) = std::env::var_os("SWRC_MENU_LONG_PREVIEW") {
            let rgba: Vec<u8> = with.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
            crate::display::Frame { width: w as u32, height: h as u32, rgba }.write_bmp(std::path::Path::new(&out)).unwrap();
        }
        // And the selected row is drawn (cyan frame somewhere above).
        assert!(with[..fy * w].contains(&CYAN));
    }

    #[test]
    fn pages_become_rows() {
        let lines: Vec<(String, bool)> = vec![
            ("Graphics   F1/Esc: close".into(), false),
            (String::new(), false),
            ("Resolution              < 1x (as on Switch) >".into(), true),
            ("Screen shape            < Keep 16:9 >".into(), false),
            (String::new(), false),
            ("Everything the game draws, this many times bigger.".into(), false),
        ];
        let r = rows(&lines, false);
        assert!(matches!(&r[0], Row::Item { label, value, arrows: true, selected: true } if label == "Resolution" && value == "1x (as on Switch)"));
        assert!(matches!(&r[1], Row::Item { selected: false, .. }));
        assert!(matches!(&r[2], Row::Gap));
        assert!(matches!(&r[3], Row::Note(_)));
    }

    /// Renders the Graphics page and the hint to menu_preview.bmp (cargo
    /// test -p swrc-runtime --lib menu_ui -- --ignored preview).
    #[test]
    #[ignore]
    fn preview() {
        let (w, h) = (1280usize, 800usize);
        let lines: Vec<(String, bool)> = vec![
            ("Graphics   F1/Esc: close".into(), false),
            (String::new(), false),
            ("Resolution              < 1x (as on Switch) >".into(), true),
            ("Anisotropic filtering   < 4x >".into(), false),
            ("Screen shape            < Keep 16:9 >".into(), false),
            ("Upscaling               < FSR 1 >".into(), false),
            (String::new(), false),
            (
                "Everything the game draws, this many times bigger: sharper, but more work for the GPU.".into(),
                false,
            ),
        ];
        let mut buf: Vec<u32> = (0..w * h).map(|i| (((i % w) * 255 / w) as u32) << 8 | 0x30_0060).collect();
        draw(&mut buf, w, h, 1, &lines, true, 0);
        let mut hint: Vec<u32> = (0..w * h).map(|i| (((i / w) * 255 / h) as u32) << 16 | 0x206030).collect();
        draw_hint(&mut hint, w, h, true, 1.0);
        for (name, b) in [("menu_preview.bmp", &buf), ("hint_preview.bmp", &hint)] {
            let rgba: Vec<u8> = b.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
            crate::display::Frame {
                width: w as u32,
                height: h as u32,
                rgba,
            }
            .write_bmp(&std::env::temp_dir().join(name))
            .unwrap();
        }
    }

    #[test]
    fn draws_without_panicking_at_any_size() {
        let lines = vec![("Debug".to_string(), false), (String::new(), false), ("Save a screenshot".to_string(), true)];
        for (w, h) in [(1280, 800), (640, 360), (3840, 2160)] {
            let mut buf = vec![0x445566u32; w * h];
            draw(&mut buf, w, h, 3, &lines, true, 0);
            draw_hint(&mut buf, w, h, false, 1.0);
            draw_notice(&mut buf, w, h, &"A message of some length. ".repeat(8));
            draw_message(&mut buf, w, h, &"A message of some length. ".repeat(8));
        }
    }
}
