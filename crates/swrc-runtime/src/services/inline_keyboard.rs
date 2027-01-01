//! The software keyboard's inline form (nn::swkbd::InlineKeyboard and
//! InlineKeyboardForLibraryApplet): the game keeps running and draws the
//! text field, while the keyboard applet runs beside it and is told what to
//! do each frame. Here the player types in the keyboard Homeport shows over
//! the game window, and the game is told the text and that OK was pressed.
//!
//! The game pushes requests (a command word, then its data) and pops
//! replies (the keyboard's state, the kind of reply, then its data), both
//! interactive data of the applet. The layouts are those of
//! NintendoSDK 20.5's nn::swkbd::detail::InlineKeyboardImpl (Tomodachi
//! Life: Living the Dream, the only title it is on for: quirks.rs).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::kernel::Event;

/// The title talks to the keyboard this way (quirks.rs).
static ON: AtomicBool = AtomicBool::new(false);

pub fn set(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// Whether an applet made for library applet mode `mode` is the inline
/// keyboard: no window of its own (2), or drawn into an image (3).
pub fn wanted(mode: u32) -> bool {
    on() && matches!(mode, 2 | 3)
}

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// The keyboard's picture is 1280x720, four bytes a pixel, linear.
pub const IMAGE: (u64, u64) = (1280, 720);

/// The memory the picture takes: (size, alignment).
pub fn image_memory(width: u64, height: u64) -> (u64, u64) {
    ((width * height * 4).next_multiple_of(0x20000), 0x1000)
}

// Requests.
const FINALIZE: u32 = 4;
const CALC: u32 = 0xA;
const CHANGED_STRING_V2: u32 = 0xD;

// What a CALC request changes (its flags).
const INITIALIZE: u64 = 1;
const APPEAR: u64 = 4;
const INPUT_TEXT: u64 = 8;
const UTF8_MODE: u64 = 0x20;
const DISAPPEAR: u64 = 0x80;

// Offsets in a CALC request, with its command word.
const FLAGS: usize = 0xC;
const APPEAR_ARG: usize = 0x1C;
const TEXT: usize = 0x94;
const TEXT_UNITS: usize = 0x3F4 / 2;
const UTF8: usize = 0x488;
const CALC_SIZE: usize = 0x4EC;

// NintendoSDK 4.x's CALC request (Monster Hunter Generations Ultimate):
// 0x4A0 bytes of InlineCalcArg with the command word; its appear settings
// are 0x48 bytes, at 0x24.
const OLD_APPEAR_ARG: usize = 0x24;
const OLD_TEXT: usize = 0x6C;
const OLD_UTF8: usize = 0x460;
const OLD_CALC_SIZE: usize = 0x4A4;

// Replies.
const FINISHED_INITIALIZE: u32 = 0;
const CHANGED_STATE: u32 = 1;
const CHANGED_STRING: u32 = 2;
const DECIDED_ENTER: u32 = 5;
const DECIDED_CANCEL: u32 = 6;
const CHANGED_STRING_UTF8: u32 = 7;
const DECIDED_ENTER_UTF8: u32 = 9;
const CHANGED_STRING_V2_REPLY: u32 = 0xD;
const CHANGED_STRING_UTF8_V2: u32 = 0xF;

// The text's room in replies.
const UTF16_ROOM: usize = 0x3EC;
const UTF8_ROOM: usize = 0x7D4;

// The keyboard's states.
const NOT_INITIALIZED: u32 = 0;
const HIDDEN: u32 = 1;
const APPEARING: u32 = 2;
const SHOWN: u32 = 3;
const DISAPPEARING: u32 = 4;

/// One inline keyboard, from its applet's start to its end.
#[derive(Default)]
pub struct Inline {
    state: u32,
    utf8: bool,
    changed_string_v2: bool,
    text: String,
    replies: VecDeque<Vec<u8>>,
    /// Counts what was asked of the player, so that an answer that comes
    /// after the game hid the keyboard is dropped.
    asked: u64,
    /// The game speaks NintendoSDK 4.x's form (OLD_CALC_SIZE): OK is told
    /// with the keyboard already going away, as that keyboard did.
    old: bool,
}

/// What the applet does after a request.
#[derive(Debug, PartialEq)]
pub enum Next {
    Nothing,
    /// Ask the player: the request's number and what to ask.
    Ask(u64, crate::swkbd::Prompt),
    /// The game hid the keyboard.
    Hide,
    /// The applet ends.
    End,
}

fn u32_at(d: &[u8], o: usize) -> u32 {
    d.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0)
}

impl Inline {
    fn reply(&mut self, kind: u32, data: &[u8]) {
        let mut r = Vec::with_capacity(8 + data.len());
        r.extend_from_slice(&self.state.to_le_bytes());
        r.extend_from_slice(&kind.to_le_bytes());
        r.extend_from_slice(data);
        self.replies.push_back(r);
    }

    fn enter(&mut self, state: u32) {
        self.state = state;
        self.reply(CHANGED_STATE, &[]);
    }

    /// The text in its room, and its length (UTF-16 units, or bytes).
    fn text_bytes(&self) -> (Vec<u8>, u32) {
        let (mut b, room) = if self.utf8 {
            // Cut at a character.
            let mut n = self.text.len().min(UTF8_ROOM - 1);
            while !self.text.is_char_boundary(n) {
                n -= 1;
            }
            (self.text.as_bytes()[..n].to_vec(), UTF8_ROOM)
        } else {
            (self.text.encode_utf16().take(UTF16_ROOM / 2 - 1).flat_map(|u| u.to_le_bytes()).collect(), UTF16_ROOM)
        };
        let len = b.len() as u32 / if self.utf8 { 1 } else { 2 };
        b.resize(room, 0);
        (b, len)
    }

    /// The player's answer: the text, or None if they cancelled.
    pub fn answer(&mut self, asked: u64, text: Option<String>) {
        if asked != self.asked || self.state != SHOWN {
            return;
        }
        let Some(text) = text else {
            self.reply(DECIDED_CANCEL, &[]);
            return;
        };
        self.text = text;
        let (bytes, len) = self.text_bytes();
        // ChangedStringArg: the text, its length, the dictionary's
        // underlined part (none), the cursor (after the text).
        let mut changed = bytes.clone();
        for v in [len, u32::MAX, u32::MAX, len] {
            changed.extend_from_slice(&v.to_le_bytes());
        }
        let kind = match (self.utf8, self.changed_string_v2) {
            (false, false) => CHANGED_STRING,
            (true, false) => CHANGED_STRING_UTF8,
            (false, true) => CHANGED_STRING_V2_REPLY,
            (true, true) => CHANGED_STRING_UTF8_V2,
        };
        if self.changed_string_v2 {
            changed.push(0);
        }
        self.reply(kind, &changed);
        let mut decided = bytes;
        decided.extend_from_slice(&len.to_le_bytes());
        if self.old {
            // (Monster Hunter Generations Ultimate kept the name field open
            // when told OK with the keyboard still shown.)
            self.state = DISAPPEARING;
        }
        self.reply(if self.utf8 { DECIDED_ENTER_UTF8 } else { DECIDED_ENTER }, &decided);
        if self.old {
            // ... and then gone (it dimmed the screen and waited for this).
            self.enter(HIDDEN);
        }
    }

    /// A request the game pushed.
    pub fn request(&mut self, d: &[u8]) -> Next {
        match u32_at(d, 0) {
            FINALIZE => {
                self.state = NOT_INITIALIZED;
                self.asked += 1;
                Next::End
            }
            CHANGED_STRING_V2 => {
                self.changed_string_v2 = d.get(4) != Some(&0);
                Next::Nothing
            }
            CALC if d.len() >= CALC_SIZE => self.calc(d, APPEAR_ARG, TEXT, UTF8),
            CALC if d.len() >= OLD_CALC_SIZE => {
                self.old = true;
                self.calc(d, OLD_APPEAR_ARG, OLD_TEXT, OLD_UTF8)
            }
            _ => Next::Nothing,
        }
    }

    /// `appear_arg`, `text`, `utf8`: where those are in this SDK's request.
    fn calc(&mut self, d: &[u8], appear_arg: usize, text: usize, utf8: usize) -> Next {
        let flags = u64::from_le_bytes(d[FLAGS..FLAGS + 8].try_into().unwrap());
        if flags & UTF8_MODE != 0 {
            self.utf8 = d[utf8] != 0;
        }
        if flags & INPUT_TEXT != 0 {
            let units: Vec<u16> = (0..TEXT_UNITS)
                .map(|i| u16::from_le_bytes([d[text + 2 * i], d[text + 2 * i + 1]]))
                .take_while(|u| *u != 0)
                .collect();
            self.text = String::from_utf16_lossy(&units);
        }
        // The first request answers the start, whether it says so or not.
        if flags & INITIALIZE != 0 || self.state == NOT_INITIALIZED {
            self.state = HIDDEN;
            self.reply(FINISHED_INITIALIZE, &[1]);
        }
        if flags & DISAPPEAR != 0 {
            if self.state == SHOWN || self.state == DISAPPEARING {
                self.enter(DISAPPEARING);
                self.enter(HIDDEN);
                self.asked += 1;
                return Next::Hide;
            }
        } else if flags & APPEAR != 0 && self.state != SHOWN {
            self.enter(APPEARING);
            self.enter(SHOWN);
            self.asked += 1;
            // AppearArg: the keyboard's kind, the characters not allowed,
            // the longest and the shortest text.
            let disabled = u32_at(d, appear_arg + 0x1C);
            let max = match u32_at(d, appear_arg + 0x20) as usize {
                0 => 500,
                n => n.min(500),
            };
            return Next::Ask(
                self.asked,
                crate::swkbd::Prompt {
                    initial: self.text.clone(),
                    // (-1: no shortest length, as Monster Hunter Generations
                    // Ultimate sends it.)
                    min_len: ((u32_at(d, appear_arg + 0x24) as i32).max(0) as usize).min(max),
                    max_len: max,
                    numeric: u32_at(d, appear_arg) == 1,
                    no_space: disabled & 2 != 0,
                    no_digits: disabled & 0x40 != 0,
                    ..Default::default()
                },
            );
        }
        Next::Nothing
    }

    pub fn pop(&mut self) -> Option<Vec<u8>> {
        self.replies.pop_front()
    }

    pub fn has_replies(&self) -> bool {
        !self.replies.is_empty()
    }
}

/// The applet's side of an inline keyboard.
#[derive(Clone)]
pub struct Session {
    pub keyboard: Arc<Mutex<Inline>>,
    /// Replies to pop.
    pub out: Arc<Event>,
}

impl Session {
    pub fn new() -> Session {
        Session {
            keyboard: Default::default(),
            out: Arc::new(Event::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inline> {
        self.keyboard.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Handles a request; true when the applet is to end.
    pub fn push(&self, data: &[u8]) -> bool {
        let next = self.lock().request(data);
        if self.lock().has_replies() {
            self.out.signal();
        }
        match next {
            Next::Nothing => {}
            Next::Hide => crate::swkbd::withdraw(),
            Next::End => {
                crate::swkbd::withdraw();
                return true;
            }
            Next::Ask(asked, prompt) => {
                eprintln!(
                    "[swrc] applet: inline keyboard asks for {} to {} characters, starting with {} characters",
                    prompt.min_len,
                    prompt.max_len,
                    prompt.initial.chars().count()
                );
                let max = prompt.max_len;
                let s = self.clone();
                let answered = move |text: Option<String>| {
                    s.lock().answer(asked, text);
                    s.out.signal();
                };
                if let Err(reply) = crate::swkbd::ask(prompt, Box::new(answered)) {
                    // A scripted run: answered shortly after, as a player
                    // would, with the text given for it.
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(700));
                        reply(Some(super::applet::keyboard_text().chars().take(max).collect()));
                    });
                }
            }
        }
        false
    }

    pub fn pop(&self) -> Option<Vec<u8>> {
        let mut k = self.lock();
        let r = k.pop();
        if !k.has_replies() {
            self.out.clear();
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calc(flags: u64, text: &str, utf8: bool) -> Vec<u8> {
        let mut d = vec![0u8; CALC_SIZE];
        d[0] = CALC as u8;
        d[FLAGS..FLAGS + 8].copy_from_slice(&flags.to_le_bytes());
        for (i, u) in text.encode_utf16().enumerate() {
            d[TEXT + 2 * i..TEXT + 2 * i + 2].copy_from_slice(&u.to_le_bytes());
        }
        d[APPEAR_ARG + 0x20] = 10;
        d[APPEAR_ARG + 0x24] = 1;
        d[UTF8] = utf8 as u8;
        d
    }

    fn kinds(k: &mut Inline) -> Vec<(u32, u32, usize)> {
        std::iter::from_fn(|| k.pop()).map(|r| (u32_at(&r, 0), u32_at(&r, 4), r.len() - 8)).collect()
    }

    #[test]
    fn asks_and_answers_as_the_sdk_reads_it() {
        let mut k = Inline::default();
        assert_eq!(k.request(&calc(INITIALIZE, "", false)), Next::Nothing);
        assert_eq!(kinds(&mut k), [(HIDDEN, FINISHED_INITIALIZE, 1)]);
        let Next::Ask(n, p) = k.request(&calc(APPEAR | INPUT_TEXT, "Pebble", false)) else { panic!() };
        assert_eq!((p.initial.as_str(), p.min_len, p.max_len), ("Pebble", 1, 10));
        assert_eq!(kinds(&mut k), [(APPEARING, CHANGED_STATE, 0), (SHOWN, CHANGED_STATE, 0)]);
        // Asked once while it shows.
        assert_eq!(k.request(&calc(APPEAR, "", false)), Next::Nothing);
        k.answer(n, Some("Moss".into()));
        let changed = k.pop().unwrap();
        // The sizes nn::swkbd reads: 0x3FC and 0x3F0.
        assert_eq!((u32_at(&changed, 4), changed.len() - 8), (CHANGED_STRING, 0x3FC));
        assert_eq!(&changed[8..12], &[b'M', 0, b'o', 0]);
        assert_eq!((u32_at(&changed, 8 + 0x3EC), u32_at(&changed, 8 + 0x3F8)), (4, 4));
        let decided = k.pop().unwrap();
        assert_eq!((u32_at(&decided, 4), decided.len() - 8, u32_at(&decided, 8 + 0x3EC)), (DECIDED_ENTER, 0x3F0, 4));
        assert_eq!(k.request(&calc(DISAPPEAR, "", false)), Next::Hide);
        assert_eq!(kinds(&mut k), [(DISAPPEARING, CHANGED_STATE, 0), (HIDDEN, CHANGED_STATE, 0)]);
        // An answer that comes too late is dropped.
        k.answer(n, Some("Late".into()));
        assert!(!k.has_replies());
        assert_eq!(k.request(&FINALIZE.to_le_bytes()), Next::End);
    }

    #[test]
    fn utf8_and_version_2_replies() {
        let mut k = Inline::default();
        k.request(&[CHANGED_STRING_V2 as u8, 0, 0, 0, 1]);
        let Next::Ask(n, _) = k.request(&calc(INITIALIZE | APPEAR | UTF8_MODE, "", true)) else { panic!() };
        kinds(&mut k);
        k.answer(n, Some("Bé".into()));
        let changed = k.pop().unwrap();
        assert_eq!((u32_at(&changed, 4), changed.len() - 8), (CHANGED_STRING_UTF8_V2, 0x7E4 + 1));
        assert_eq!(&changed[8..12], &[b'B', 0xC3, 0xA9, 0]);
        assert_eq!(kinds(&mut k), [(SHOWN, DECIDED_ENTER_UTF8, 0x7D8)]);
        k.answer(n, None);
        assert_eq!(kinds(&mut k), [(SHOWN, DECIDED_CANCEL, 0)]);
    }

    #[test]
    fn sdk4_calc_requests() {
        let mut d = vec![0u8; OLD_CALC_SIZE];
        d[0] = CALC as u8;
        d[FLAGS..FLAGS + 8].copy_from_slice(&(INITIALIZE | APPEAR | INPUT_TEXT).to_le_bytes());
        for (i, u) in "Hunter".encode_utf16().enumerate() {
            d[OLD_TEXT + 2 * i..OLD_TEXT + 2 * i + 2].copy_from_slice(&u.to_le_bytes());
        }
        d[OLD_APPEAR_ARG + 0x20] = 10;
        d[OLD_APPEAR_ARG + 0x24..OLD_APPEAR_ARG + 0x28].copy_from_slice(&(-1i32).to_le_bytes());
        let mut k = Inline::default();
        let Next::Ask(n, p) = k.request(&d) else { panic!() };
        assert_eq!((p.initial.as_str(), p.min_len, p.max_len), ("Hunter", 0, 10));
        assert_eq!(kinds(&mut k)[0], (HIDDEN, FINISHED_INITIALIZE, 1));
        // OK: told with the keyboard going away, then gone.
        k.answer(n, Some("Rathalos".into()));
        let r = kinds(&mut k);
        assert_eq!(r[0].1, CHANGED_STRING);
        assert_eq!(&r[1..], [(DISAPPEARING, DECIDED_ENTER, 0x3F0), (HIDDEN, CHANGED_STATE, 0)]);
    }

    #[test]
    fn image_memory_is_whole_blocks() {
        assert_eq!(image_memory(IMAGE.0, IMAGE.1), (0x3A0000, 0x1000));
    }
}
