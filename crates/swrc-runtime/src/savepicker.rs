//! Choose a save: shown in the game window before the game starts (however
//! it was started: Homeport, a desktop shortcut, Steam, a Steam Deck), in
//! the style of the console's menus. The saves come from the caller (the
//! game folder's saves.json); the window draws them and answers.

use crate::swkbd::{Canvas, font, rect, text_at, text_width};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};

/// One save as shown.
pub struct Card {
    pub id: String,
    pub name: String,
    /// "Last played today on Steam Deck", "Play time: 4 h 12 min".
    pub lines: Vec<String>,
    /// Its picture: width, height, 0RGB pixels.
    pub thumb: Option<(usize, usize, Vec<u32>)>,
    /// The save played last (selected first).
    pub last: bool,
}

/// What the player chose.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    Save(String),
    New,
}

struct Request {
    /// "Choose a save", "Who's playing?".
    heading: String,
    /// The last row's label ("New save").
    new_label: String,
    title: String,
    cards: Vec<Card>,
    /// The selected row: the cards, then "New save".
    selected: usize,
    reply: Sender<Choice>,
    /// Where each row was drawn (for the mouse).
    rows: Vec<(f32, f32, f32, f32)>,
}

static REQUEST: Mutex<Option<Request>> = Mutex::new(None);

/// Shows the saves in the game window and waits for the player's choice.
pub fn ask(title: &str, cards: Vec<Card>) -> Choice {
    ask_with("Choose a save", "New save", title, cards)
}

/// The same list for another choice (Who's playing?), with its own heading
/// and last row.
pub fn ask_with(heading: &str, new_label: &str, title: &str, cards: Vec<Card>) -> Choice {
    let (tx, rx): (Sender<Choice>, Receiver<Choice>) = channel();
    let selected = cards.iter().position(|c| c.last).unwrap_or(0);
    *REQUEST.lock().unwrap() = Some(Request {
        heading: heading.to_owned(),
        new_label: new_label.to_owned(),
        title: title.to_owned(),
        cards,
        selected,
        reply: tx,
        rows: Vec::new(),
    });
    // SWRC_PICK=<row> chooses by itself after two seconds (testing).
    if let Some(row) = std::env::var("SWRC_PICK").ok().and_then(|v| v.parse::<usize>().ok()) {
        std::thread::sleep(std::time::Duration::from_secs(2));
        if let Some(r) = REQUEST.lock().unwrap().as_mut() {
            r.selected = row;
        }
        input(false, false, true, None);
    }
    let choice = rx.recv().unwrap_or(Choice::New);
    *REQUEST.lock().unwrap() = None;
    choice
}

pub(crate) fn active() -> bool {
    REQUEST.lock().unwrap().is_some()
}

/// Input for the picker: arrows (or the stick and D-pad as arrows), Enter
/// or A to choose, a mouse click on a row.
pub(crate) fn input(up: bool, down: bool, choose: bool, click: Option<(f32, f32)>) {
    let mut guard = REQUEST.lock().unwrap();
    let Some(r) = guard.as_mut() else { return };
    let n = r.cards.len() + 1;
    if up {
        r.selected = (r.selected + n - 1) % n;
    }
    if down {
        r.selected = (r.selected + 1) % n;
    }
    let mut chosen = choose;
    if let Some((mx, my)) = click
        && let Some(i) = r.rows.iter().position(|&(x, y, w, h)| mx >= x && mx < x + w && my >= y && my < y + h)
    {
        r.selected = i;
        chosen = true;
    }
    if chosen {
        let c = match r.cards.get(r.selected) {
            Some(card) => Choice::Save(card.id.clone()),
            None => Choice::New,
        };
        let _ = r.reply.send(c);
    }
}

const BG: u32 = 0x2b2b2b;
const CARD: u32 = 0x363636;
const TEXT: u32 = 0xffffff;
const MUTED: u32 = 0xb0b0b0;
const CYAN: u32 = 0x00c8e6;

/// Draws the picker over the whole window.
pub(crate) fn draw(buf: &mut [u32], w: usize, h: usize, controller: bool) {
    let mut guard = REQUEST.lock().unwrap();
    let Some(r) = guard.as_mut() else { return };
    let mut c = Canvas { buf, w, h };
    for p in c.buf.iter_mut() {
        *p = BG;
    }
    let s = (h as f32 / 720.0).clamp(0.75, 2.2);
    let f = font();
    text_at(&mut c, f, 48.0 * s, 30.0 * s, 30.0 * s, &r.heading, TEXT);
    let tw = text_width(f, 30.0 * s, &r.heading);
    text_at(&mut c, f, 48.0 * s + tw + 18.0 * s, 38.0 * s, 20.0 * s, &r.title, MUTED);
    // Rows: picture on the left, name and details beside it; the window
    // scrolls to keep the selected row in view.
    let n = r.cards.len() + 1;
    let row_h = 132.0 * s;
    let gap = 14.0 * s;
    let top = 92.0 * s;
    let bottom = h as f32 - 70.0 * s;
    let room = ((bottom - top) / (row_h + gap)).floor().max(1.0) as usize;
    let first = r.selected.saturating_sub(room - 1).min(n.saturating_sub(room));
    let (x0, cw) = (48.0 * s, (w as f32 - 96.0 * s).min(1100.0 * s));
    r.rows = vec![(0.0, 0.0, 0.0, 0.0); n];
    for i in first..n.min(first + room) {
        let y = top + (i - first) as f32 * (row_h + gap);
        r.rows[i] = (x0, y, cw, row_h);
        let selected = i == r.selected;
        if selected {
            rect(&mut c, x0 - 4.0 * s, y - 4.0 * s, cw + 8.0 * s, row_h + 8.0 * s, CYAN, 1.0, 14.0 * s);
        }
        rect(&mut c, x0, y, cw, row_h, CARD, 1.0, 10.0 * s);
        let (tw, th) = (row_h * 16.0 / 9.0 - 24.0 * s, row_h - 24.0 * s);
        let (tx, ty) = (x0 + 12.0 * s, y + 12.0 * s);
        match r.cards.get(i) {
            Some(card) => {
                match &card.thumb {
                    Some((iw, ih, px)) => blit(&mut c, px, *iw, *ih, tx, ty, tw, th),
                    None => {
                        rect(&mut c, tx, ty, tw, th, 0x1e1e1e, 1.0, 6.0 * s);
                        let t = "No picture yet";
                        text_at(
                            &mut c,
                            f,
                            tx + (tw - text_width(f, 15.0 * s, t)) / 2.0,
                            ty + th / 2.0 - 9.0 * s,
                            15.0 * s,
                            t,
                            MUTED,
                        );
                    }
                }
                let lx = tx + tw + 22.0 * s;
                text_at(&mut c, f, lx, y + 18.0 * s, 24.0 * s, &card.name, TEXT);
                for (k, l) in card.lines.iter().enumerate() {
                    text_at(&mut c, f, lx, y + 56.0 * s + k as f32 * 24.0 * s, 17.0 * s, l, MUTED);
                }
            }
            None => {
                // New save.
                rect(&mut c, tx, ty, tw, th, 0x1e1e1e, 1.0, 6.0 * s);
                let plus = "+";
                text_at(
                    &mut c,
                    f,
                    tx + (tw - text_width(f, 54.0 * s, plus)) / 2.0,
                    ty + th / 2.0 - 34.0 * s,
                    54.0 * s,
                    plus,
                    CYAN,
                );
                let lx = tx + tw + 22.0 * s;
                text_at(&mut c, f, lx, y + 18.0 * s, 24.0 * s, &r.new_label, TEXT);
                text_at(
                    &mut c,
                    f,
                    lx,
                    y + 56.0 * s,
                    17.0 * s,
                    "Start the game from the beginning (your other saves stay)",
                    MUTED,
                );
            }
        }
    }
    // The button to press.
    let hint = if controller { "A  Choose" } else { "Enter  Choose" };
    let hw = text_width(f, 18.0 * s, hint);
    text_at(&mut c, f, w as f32 - 48.0 * s - hw, h as f32 - 50.0 * s, 18.0 * s, hint, TEXT);
}

/// Draws `px` (iw x ih) scaled into the box (nearest pixel).
#[allow(clippy::too_many_arguments)]
fn blit(c: &mut Canvas, px: &[u32], iw: usize, ih: usize, x: f32, y: f32, w: f32, h: f32) {
    let (x0, y0) = (x.max(0.0) as usize, y.max(0.0) as usize);
    let (bw, bh) = (w as usize, h as usize);
    for dy in 0..bh {
        let yy = y0 + dy;
        if yy >= c.h {
            break;
        }
        let sy = dy * ih / bh.max(1);
        for dx in 0..bw {
            let xx = x0 + dx;
            if xx >= c.w {
                break;
            }
            let sx = dx * iw / bw.max(1);
            if let Some(p) = px.get(sy * iw + sx) {
                c.buf[yy * c.w + xx] = *p;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// cargo test -p swrc-runtime --lib savepicker -- --ignored preview
    #[test]
    #[ignore]
    fn preview() {
        let thumb: Vec<u32> = (0..64 * 36).map(|i| ((i % 64) as u32 * 4) << 16 | 0x3060a0).collect();
        let t = std::thread::spawn(move || {
            ask(
                "Pokémon Shield",
                vec![
                    Card {
                        id: "1".into(),
                        name: "Main save".into(),
                        lines: vec!["Last played 5 minutes ago on Steam Deck".into(), "Play time: 3 h 12 min".into()],
                        thumb: Some((64, 36, thumb)),
                        last: true,
                    },
                    Card {
                        id: "2".into(),
                        name: "Nuzlocke".into(),
                        lines: vec!["Last played yesterday on LIVING-ROOM-PC".into()],
                        thumb: None,
                        last: false,
                    },
                ],
            )
        });
        while !active() {
            std::thread::yield_now();
        }
        let (w, h) = (1280usize, 800usize);
        let mut buf = vec![0u32; w * h];
        draw(&mut buf, w, h, true);
        let rgba: Vec<u8> = buf.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
        crate::display::Frame {
            width: w as u32,
            height: h as u32,
            rgba,
        }
        .write_bmp(&std::env::temp_dir().join("picker_preview.bmp"))
        .unwrap();
        input(false, false, true, None);
        let _ = t.join();
    }

    #[test]
    fn choose_by_keys_and_draw() {
        let t = std::thread::spawn(|| {
            ask(
                "Game",
                vec![
                    Card {
                        id: "1".into(),
                        name: "Main save".into(),
                        lines: vec!["Last played today".into()],
                        thumb: Some((2, 2, vec![0xff0000; 4])),
                        last: false,
                    },
                    Card {
                        id: "2".into(),
                        name: "Second".into(),
                        lines: vec![],
                        thumb: None,
                        last: true,
                    },
                ],
            )
        });
        while !active() {
            std::thread::yield_now();
        }
        let mut buf = vec![0u32; 640 * 400];
        draw(&mut buf, 640, 400, true);
        // Starts on the save played last; down goes to New save.
        input(false, true, false, None);
        input(false, false, true, None);
        assert_eq!(t.join().unwrap(), Choice::New);
    }
}
