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
    /// The row under New (Options::extra: "Move in to another island").
    Extra,
    /// B / Esc: back to the screen before (Options::back).
    Back,
    /// Delete this card, confirmed (Options::delete).
    Delete(String),
    /// Rename this card (Options::rename): the caller asks for the name.
    Rename(String),
}

/// What a picker shows and allows besides choosing.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// "Choose a save", "Who's playing?".
    pub heading: String,
    /// The New row's label ("New save") and the line under it.
    pub new_label: String,
    pub new_line: String,
    /// A row under New: its label and line.
    pub extra: Option<(String, String)>,
    /// B goes back (Choice::Back).
    pub back: bool,
    /// Y renames a card.
    pub rename: bool,
    /// X deletes a card, after asking; `delete_note` says what happens.
    pub delete: bool,
    pub delete_note: String,
}

/// One frame's input for the picker.
#[derive(Clone, Copy, Debug, Default)]
pub struct Nav {
    pub up: bool,
    pub down: bool,
    /// A / Enter.
    pub choose: bool,
    /// B / Esc / Backspace.
    pub back: bool,
    /// X / Delete.
    pub delete: bool,
    /// Y / F2.
    pub rename: bool,
    pub click: Option<(f32, f32)>,
}

struct Request {
    opts: Options,
    title: String,
    cards: Vec<Card>,
    /// The selected row: the cards, New, then the extra row.
    selected: usize,
    /// Asking whether to delete this card.
    confirm: Option<usize>,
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
    ask_opts(
        Options {
            heading: heading.to_owned(),
            new_label: new_label.to_owned(),
            new_line: "Start the game from the beginning (your other saves stay)".to_owned(),
            ..Default::default()
        },
        title,
        cards,
    )
}

/// The list with its options (back, rename, delete, an extra row).
pub fn ask_opts(opts: Options, title: &str, cards: Vec<Card>) -> Choice {
    let (tx, rx): (Sender<Choice>, Receiver<Choice>) = channel();
    let selected = cards.iter().position(|c| c.last).unwrap_or(0);
    *REQUEST.lock().unwrap() = Some(Request {
        opts,
        title: title.to_owned(),
        cards,
        selected,
        confirm: None,
        reply: tx,
        rows: Vec::new(),
    });
    // SWRC_PICK=<row> chooses by itself after two seconds (testing).
    if let Some(row) = std::env::var("SWRC_PICK").ok().and_then(|v| v.parse::<usize>().ok()) {
        std::thread::sleep(std::time::Duration::from_secs(2));
        if let Some(r) = REQUEST.lock().unwrap().as_mut() {
            r.selected = row;
        }
        input(Nav {
            choose: true,
            ..Default::default()
        });
    }
    let choice = rx.recv().unwrap_or(Choice::New);
    *REQUEST.lock().unwrap() = None;
    choice
}

pub(crate) fn active() -> bool {
    REQUEST.lock().unwrap().is_some()
}

/// Input for the picker: arrows (or the stick and D-pad as arrows), Enter
/// or A to choose, B / Esc back, X / Delete to delete, Y / F2 to rename, a
/// mouse click on a row.
pub(crate) fn input(nav: Nav) {
    let mut guard = REQUEST.lock().unwrap();
    let Some(r) = guard.as_mut() else { return };
    // Asking "Delete ...?": A deletes, B (or anything else) doesn't.
    if let Some(i) = r.confirm {
        if nav.choose
            && let Some(card) = r.cards.get(i)
        {
            let _ = r.reply.send(Choice::Delete(card.id.clone()));
        } else if nav.back || nav.click.is_some() {
            r.confirm = None;
        }
        return;
    }
    let n = r.cards.len() + 1 + r.opts.extra.is_some() as usize;
    if nav.up {
        r.selected = (r.selected + n - 1) % n;
    }
    if nav.down {
        r.selected = (r.selected + 1) % n;
    }
    let mut chosen = nav.choose;
    if let Some((mx, my)) = nav.click
        && let Some(i) = r.rows.iter().position(|&(x, y, w, h)| mx >= x && mx < x + w && my >= y && my < y + h)
    {
        r.selected = i;
        chosen = true;
    }
    let card = r.cards.get(r.selected).map(|c| c.id.clone());
    if chosen {
        let c = match card {
            Some(id) => Choice::Save(id),
            None if r.selected == r.cards.len() => Choice::New,
            None => Choice::Extra,
        };
        let _ = r.reply.send(c);
    } else if nav.back && r.opts.back {
        let _ = r.reply.send(Choice::Back);
    } else if nav.delete && r.opts.delete && card.is_some() {
        r.confirm = Some(r.selected);
    } else if nav.rename
        && r.opts.rename
        && let Some(id) = card
    {
        let _ = r.reply.send(Choice::Rename(id));
    }
}

/// A row's height, at 720 lines high.
const ROW_H: f32 = 132.0;

/// Where a save card's words go, at 720 lines high: the name's top, the
/// first line's top, from one line to the next, and the lines' size. Up to
/// three lines as always; four or more (players, saved, last played, play
/// time) closer together and a little smaller, so the last one stays on the
/// card.
fn card_words(lines: usize) -> (f32, f32, f32, f32) {
    if lines <= 3 {
        return (18.0, 56.0, 24.0, 17.0);
    }
    let (top, size) = (44.0, 15.0);
    let step = ((ROW_H - 8.0 - top - size * 1.25) / (lines - 1) as f32).min(20.0);
    (12.0, top, step, size)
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
    text_at(&mut c, f, 48.0 * s, 30.0 * s, 30.0 * s, &r.opts.heading, TEXT);
    let tw = text_width(f, 30.0 * s, &r.opts.heading);
    text_at(&mut c, f, 48.0 * s + tw + 18.0 * s, 38.0 * s, 20.0 * s, &r.title, MUTED);
    // Rows: picture on the left, name and details beside it; the window
    // scrolls to keep the selected row in view.
    let n = r.cards.len() + 1 + r.opts.extra.is_some() as usize;
    let row_h = ROW_H * s;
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
                let (name_y, first, step, size) = card_words(card.lines.len());
                text_at(&mut c, f, lx, y + name_y * s, 24.0 * s, &card.name, TEXT);
                for (k, l) in card.lines.iter().enumerate() {
                    text_at(&mut c, f, lx, y + (first + k as f32 * step) * s, size * s, l, MUTED);
                }
            }
            None => {
                // New save, or the extra row under it.
                let (label, line, mark) = if i == r.cards.len() {
                    (r.opts.new_label.as_str(), r.opts.new_line.as_str(), "+")
                } else {
                    let (l, d) = r.opts.extra.as_ref().map(|(l, d)| (l.as_str(), d.as_str())).unwrap_or_default();
                    (l, d, ">")
                };
                rect(&mut c, tx, ty, tw, th, 0x1e1e1e, 1.0, 6.0 * s);
                text_at(
                    &mut c,
                    f,
                    tx + (tw - text_width(f, 54.0 * s, mark)) / 2.0,
                    ty + th / 2.0 - 34.0 * s,
                    54.0 * s,
                    mark,
                    CYAN,
                );
                let lx = tx + tw + 22.0 * s;
                text_at(&mut c, f, lx, y + 18.0 * s, 24.0 * s, label, TEXT);
                text_at(&mut c, f, lx, y + 56.0 * s, 17.0 * s, line, MUTED);
            }
        }
    }
    // The buttons to press: what this row allows.
    let on_card = r.selected < r.cards.len();
    let key = |pad: &'static str, kb: &'static str| if controller { pad } else { kb };
    let mut hints = vec![format!("{}  Choose", key("A", "Enter"))];
    if r.opts.rename && on_card {
        hints.push(format!("{}  Rename", key("Y", "F2")));
    }
    if r.opts.delete && on_card {
        hints.push(format!("{}  Delete", key("X", "Del")));
    }
    if r.opts.back {
        hints.push(format!("{}  Back", key("B", "Esc")));
    }
    let hint = hints.join("     ");
    let hw = text_width(f, 18.0 * s, &hint);
    text_at(&mut c, f, w as f32 - 48.0 * s - hw, h as f32 - 50.0 * s, 18.0 * s, &hint, TEXT);
    // Asking before a delete: a box over the list.
    if let Some(card) = r.confirm.and_then(|i| r.cards.get(i)) {
        for p in c.buf.iter_mut() {
            *p = (*p >> 1) & 0x7f7f7f;
        }
        let (bw, bh) = ((w as f32 - 96.0 * s).min(760.0 * s), 220.0 * s);
        let (bx, by) = ((w as f32 - bw) / 2.0, (h as f32 - bh) / 2.0);
        rect(&mut c, bx, by, bw, bh, CARD, 1.0, 12.0 * s);
        let q = format!("Delete {}?", card.name);
        text_at(&mut c, f, bx + 32.0 * s, by + 30.0 * s, 28.0 * s, &q, TEXT);
        text_at(&mut c, f, bx + 32.0 * s, by + 82.0 * s, 17.0 * s, &r.opts.delete_note, MUTED);
        let a = format!("{}  Delete     {}  Cancel", key("A", "Enter"), key("B", "Esc"));
        let aw = text_width(f, 20.0 * s, &a);
        text_at(&mut c, f, bx + bw - 32.0 * s - aw, by + bh - 52.0 * s, 20.0 * s, &a, CYAN);
    }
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

    /// The picker is one for the process: tests that show it take turns.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    /// Every line of a card stays on it (the fourth, "Play time", ran off
    /// the bottom), the name stays above them, and lines don't overlap.
    #[test]
    fn card_words_stay_on_the_card() {
        for n in 0..=5 {
            let (name, first, step, size) = card_words(n);
            assert!(name + 24.0 * 1.25 <= first, "{n} lines: name over the lines");
            let last = first + n.saturating_sub(1) as f32 * step + size * 1.25;
            assert!(last <= ROW_H - 6.0, "{n} lines: last ends at {last}");
            assert!(n < 2 || step >= size, "{n} lines: overlap");
        }
        // The usual three are where they always were.
        assert_eq!(card_words(3), (18.0, 56.0, 24.0, 17.0));
    }

    /// cargo test -p swrc-runtime --lib savepicker -- --ignored preview
    #[test]
    #[ignore]
    fn preview() {
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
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
                    Card {
                        id: "3".into(),
                        name: "Four lines".into(),
                        lines: vec![
                            "Players: Maple, Birch".into(),
                            "Saved in the game 3 days ago".into(),
                            "Last played 5 minutes ago on Steam Deck".into(),
                            "Play time: 41 h 07 min".into(),
                        ],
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
        input(Nav {
            choose: true,
            ..Default::default()
        });
        let _ = t.join();
    }

    /// Who's playing? and its delete question, as pictures:
    /// cargo test -p swrc-runtime --lib savepicker -- --ignored preview_profiles
    #[test]
    #[ignore]
    fn preview_profiles() {
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let t = std::thread::spawn(|| {
            let cards = ["Alex", "Sam"]
                .iter()
                .enumerate()
                .map(|(i, n)| Card {
                    id: i.to_string(),
                    name: n.to_string(),
                    lines: vec!["Last played Animal Crossing: today".into()],
                    thumb: Some((16, 9, vec![[0x3a8fd6, 0xe0703a][i]; 16 * 9])),
                    last: i == 0,
                })
                .collect();
            ask_opts(
                Options {
                    heading: "Who's playing?".into(),
                    new_label: "Add a profile".into(),
                    new_line: "Someone new: their own name and saves".into(),
                    rename: true,
                    delete: true,
                    delete_note: "Their saves stay (shown to everyone once nobody else plays them).".into(),
                    ..Default::default()
                },
                "Animal Crossing: New Horizons",
                cards,
            )
        });
        while !active() {
            std::thread::yield_now();
        }
        let (w, h) = (1280usize, 800usize);
        let shot = |name: &str| {
            let mut buf = vec![0u32; w * h];
            draw(&mut buf, w, h, true);
            let rgba: Vec<u8> = buf.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
            crate::display::Frame {
                width: w as u32,
                height: h as u32,
                rgba,
            }
            .write_bmp(&std::env::temp_dir().join(name))
            .unwrap();
        };
        shot("picker_profiles.bmp");
        input(Nav {
            delete: true,
            ..Default::default()
        });
        shot("picker_delete.bmp");
        input(Nav {
            back: true,
            ..Default::default()
        });
        input(Nav {
            back: true,
            ..Default::default()
        });
        input(Nav {
            choose: true,
            ..Default::default()
        });
        let _ = t.join();
    }

    #[test]
    fn choose_by_keys_and_draw() {
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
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
        input(Nav {
            down: true,
            ..Default::default()
        });
        input(Nav {
            choose: true,
            ..Default::default()
        });
        assert_eq!(t.join().unwrap(), Choice::New);
    }

    fn two_cards() -> Vec<Card> {
        ["1", "2"]
            .iter()
            .map(|id| Card {
                id: id.to_string(),
                name: format!("Save {id}"),
                lines: vec![],
                thumb: None,
                last: *id == "1",
            })
            .collect()
    }

    fn opts() -> Options {
        Options {
            heading: "Choose".into(),
            new_label: "New".into(),
            back: true,
            rename: true,
            delete: true,
            delete_note: "Note".into(),
            extra: Some(("Move in".into(), "line".into())),
            ..Default::default()
        }
    }

    fn run(steps: Vec<Nav>) -> Choice {
        let t = std::thread::spawn(|| ask_opts(opts(), "Game", two_cards()));
        while !active() {
            std::thread::yield_now();
        }
        let mut buf = vec![0u32; 640 * 400];
        for n in steps {
            input(n);
            draw(&mut buf, 640, 400, true);
        }
        t.join().unwrap()
    }

    #[test]
    fn back_delete_rename_extra() {
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let nav = Nav::default;
        assert_eq!(run(vec![Nav { back: true, ..nav() }]), Choice::Back);
        // X asks; B cancels; A on the question deletes.
        assert_eq!(
            run(vec![
                Nav { delete: true, ..nav() },
                Nav { back: true, ..nav() },
                Nav { down: true, ..nav() },
                Nav { delete: true, ..nav() },
                Nav { choose: true, ..nav() },
            ]),
            Choice::Delete("2".into())
        );
        assert_eq!(run(vec![Nav { rename: true, ..nav() }]), Choice::Rename("1".into()));
        // Rename and delete do nothing on New; the row after it is Extra.
        assert_eq!(
            run(vec![
                Nav { up: true, ..nav() },
                Nav { rename: true, ..nav() },
                Nav { delete: true, ..nav() },
                Nav { choose: true, ..nav() },
            ]),
            Choice::Extra
        );
    }
}
