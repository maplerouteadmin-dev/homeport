//! Homeport's own words in the player's language: German, French, Spanish,
//! Italian and Portuguese (Brazil) so far; English for everything else, and
//! for any words a language doesn't have yet.
//!
//! The words stay English everywhere inside Homeport (its messages, the log,
//! what Copy details and Report a problem copy and send, error and support
//! codes): they are put in the player's language only where they are drawn,
//! with `t` (a word or sentence written in the code) and `tr` (words made
//! while Homeport runs, such as "Prepared 3 of 5 games").
//!
//! The languages are in `lang/<code>.json`, built in: the English words (as
//! written in the code, `{name}` and `{}` where the words change) and theirs,
//! `{"Play": "Spielen", "Prepared {done} of {all} games": "..."}`. Words
//! made while Homeport runs find theirs by those patterns: the parts in
//! braces are carried over (and put in the language too, when they are
//! words it has). Sentences and lines are looked up one by one when the
//! whole text isn't there.
//!
//! Which language: Homeport's language setting (language.rs, the same one
//! the games get), or its own choice for Homeport ("app" in language.json).
//! Japanese, Korean and Chinese need fonts Homeport doesn't have yet: they
//! show English until those come (a file and a line in LANGS each).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;
#[cfg(not(test))]
use std::sync::atomic::Ordering;
use std::sync::atomic::AtomicUsize;

/// The languages Homeport is translated into: their code, file, and their
/// name in their own words.
pub const LANGS: [(&str, &str, &str); 5] = [
    ("de", include_str!("../lang/de.json"), "Deutsch"),
    ("fr", include_str!("../lang/fr.json"), "Français"),
    ("es", include_str!("../lang/es.json"), "Español"),
    ("it", include_str!("../lang/it.json"), "Italiano"),
    ("pt-BR", include_str!("../lang/pt-BR.json"), "Português (Brasil)"),
];

/// The translated language a console language uses (None: English): the
/// close ones share (Portugal's Portuguese uses Brazil's, Latin American
/// Spanish Spain's, Canadian French France's).
pub fn for_console(code: &str) -> Option<&'static str> {
    let c = code.to_ascii_lowercase();
    let base = c.split(['-', '_']).next().unwrap_or("");
    Some(match base {
        "de" => "de",
        "fr" => "fr",
        "es" => "es",
        "it" => "it",
        "pt" => "pt-BR",
        _ => return None,
    })
}

/// 0 English, else 1 + its place in LANGS.
#[cfg_attr(test, allow(dead_code))]
static NOW: AtomicUsize = AtomicUsize::new(0);

#[cfg(test)]
thread_local! {
    /// Tests: each its own language (English unless it sets one).
    static NOW_HERE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn now() -> usize {
    #[cfg(test)]
    return NOW_HERE.with(|n| n.get());
    #[cfg(not(test))]
    NOW.load(Ordering::Relaxed)
}

/// Homeport's words from now on in `code` (a LANGS code; anything else:
/// English).
pub fn set(code: Option<&str>) {
    let i = code.and_then(|c| LANGS.iter().position(|l| l.0 == c)).map_or(0, |i| i + 1);
    #[cfg(test)]
    NOW_HERE.with(|n| n.set(i));
    #[cfg(not(test))]
    NOW.store(i, Ordering::Relaxed);
}

/// The language Homeport's words are in now (None: English).
pub fn current() -> Option<&'static str> {
    now().checked_sub(1).map(|i| LANGS[i].0)
}

/// A piece of a pattern: words, or a part in braces (its name; "" for
/// `{}`, numbered in turn).
#[derive(Debug, Clone, PartialEq)]
enum Piece {
    Words(String),
    Hole(String),
}

/// The pieces of a pattern: `{name}`, `{name:spec}`, `{}`, `{:spec}` are
/// holes (`{}` named 0, 1, … in order); `{{` and `}}` are braces. None when
/// it has no holes.
fn pieces(s: &str) -> Option<Vec<Piece>> {
    let mut out = Vec::new();
    let mut words = String::new();
    let mut unnamed = 0;
    let mut holes = 0;
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'{' if b.get(i + 1) == Some(&b'{') => {
                words.push('{');
                i += 2;
            }
            b'}' if b.get(i + 1) == Some(&b'}') => {
                words.push('}');
                i += 2;
            }
            b'{' => {
                let end = s[i..].find('}')? + i;
                let inner = &s[i + 1..end];
                let name = inner.split(':').next().unwrap_or("");
                if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    return None;
                }
                let name = if name.is_empty() {
                    unnamed += 1;
                    format!("#{}", unnamed - 1)
                } else {
                    name.to_owned()
                };
                if !words.is_empty() {
                    out.push(Piece::Words(std::mem::take(&mut words)));
                }
                out.push(Piece::Hole(name));
                holes += 1;
                i = end + 1;
            }
            _ => {
                let c = s[i..].chars().next().unwrap();
                words.push(c);
                i += c.len_utf8();
            }
        }
    }
    if !words.is_empty() {
        out.push(Piece::Words(words));
    }
    (holes > 0).then_some(out)
}

/// The holes of a pattern, by name, in order (tests: a translation has the
/// English one's).
pub fn holes(s: &str) -> Vec<String> {
    pieces(s).unwrap_or_default().into_iter().filter_map(|p| if let Piece::Hole(h) = p { Some(h) } else { None }).collect()
}

struct Pattern {
    english: Vec<Piece>,
    theirs: Vec<Piece>,
    /// Letters outside the holes: the more, the better a match.
    weight: usize,
}

impl Pattern {
    /// The holes' text when `text` is this pattern, filled in.
    fn fit<'a>(&self, text: &'a str) -> Option<Vec<(&str, &'a str)>> {
        let mut at = 0;
        let mut got = Vec::new();
        let mut open: Option<&str> = None;
        for p in &self.english {
            match p {
                Piece::Words(w) => {
                    if let Some(h) = open.take() {
                        // The hole ends where these words next come (the
                        // last words: at the very end).
                        let last = std::ptr::eq(p, self.english.last().unwrap());
                        let found = if last { (text.len() >= at + w.len() && text[at..].ends_with(w.as_str())).then(|| text.len() - w.len()) } else { text[at..].find(w.as_str()).map(|f| f + at) }?;
                        got.push((h, &text[at..found]));
                        at = found + w.len();
                    } else {
                        if !text[at..].starts_with(w.as_str()) {
                            return None;
                        }
                        at += w.len();
                    }
                }
                Piece::Hole(h) => {
                    if open.is_some() {
                        // Two holes side by side: can't tell them apart.
                        return None;
                    }
                    open = Some(h);
                }
            }
        }
        match open {
            Some(h) => got.push((h, &text[at..])),
            None if at != text.len() => return None,
            None => {}
        }
        Some(got)
    }

    fn fill(&self, c: &Catalog, got: &[(&str, &str)], depth: u8) -> String {
        let mut out = String::new();
        for p in &self.theirs {
            match p {
                Piece::Words(w) => out.push_str(w),
                Piece::Hole(h) => {
                    let v = got.iter().find(|g| g.0 == h).map_or("", |g| g.1);
                    out.push_str(&inner(c, v, depth));
                }
            }
        }
        out
    }
}

struct Catalog {
    words: HashMap<String, String>,
    /// The patterns, the best (most letters of their own) first.
    patterns: Vec<Pattern>,
}

fn parse(text: &str) -> Catalog {
    let map: serde_json::Map<String, serde_json::Value> = serde_json::from_str(text).unwrap_or_default();
    let mut words = HashMap::new();
    let mut patterns = Vec::new();
    for (k, v) in map {
        let Some(v) = v.as_str() else { continue };
        if v.is_empty() || k.starts_with("//") {
            continue;
        }
        if let (Some(english), Some(theirs)) = (pieces(&k), pieces(v)) {
            // Letters of its own: patterns with few ("{} and {}") would
            // change game names ("Kirby and the Forgotten Land").
            let weight = english.iter().map(|p| if let Piece::Words(w) = p { w.chars().filter(|c| c.is_alphabetic()).count() } else { 0 }).sum();
            if weight >= 6 {
                patterns.push(Pattern { english, theirs, weight });
            }
        }
        words.insert(k, v.to_owned());
    }
    patterns.sort_by(|a, b| b.weight.cmp(&a.weight));
    Catalog { words, patterns }
}

fn catalog(i: usize) -> &'static Catalog {
    static ALL: [OnceLock<Catalog>; LANGS.len()] = [const { OnceLock::new() }; LANGS.len()];
    ALL[i].get_or_init(|| parse(LANGS[i].1))
}

/// The words in the language now: a word or sentence written in the code.
pub fn t(english: &'static str) -> &'static str {
    match now().checked_sub(1) {
        None => english,
        Some(i) => catalog(i).words.get(english).map_or(english, |s| s.as_str()),
    }
}

thread_local! {
    /// Words made while running, already looked up: (language, theirs).
    static SEEN: RefCell<(usize, HashMap<String, String>)> = RefCell::new((0, HashMap::new()));
}

/// Words made while Homeport runs, in the language now (as they are when
/// it hasn't them).
pub fn words(english: &str) -> String {
    let Some(i) = now().checked_sub(1) else { return english.to_owned() };
    if english.trim().is_empty() || !english.bytes().any(|b| b.is_ascii_alphabetic()) {
        return english.to_owned();
    }
    SEEN.with(|s| {
        let mut s = s.borrow_mut();
        if s.0 != i || s.1.len() > 20_000 {
            *s = (i, HashMap::new());
        }
        if let Some(w) = s.1.get(english) {
            return w.clone();
        }
        let w = look_up(catalog(i), english, 0).unwrap_or_else(|| english.to_owned());
        s.1.insert(english.to_owned(), w.clone());
        w
    })
}

/// A hole's words: in the language too when they are words it has.
fn inner(c: &Catalog, v: &str, depth: u8) -> String {
    if depth >= 2 || !v.bytes().any(|b| b.is_ascii_alphabetic()) {
        return v.to_owned();
    }
    look_up(c, v, depth + 1).unwrap_or_else(|| v.to_owned())
}

fn whole(c: &Catalog, text: &str, depth: u8) -> Option<String> {
    if let Some(w) = c.words.get(text) {
        return Some(w.clone());
    }
    // (Words around it kept: "  Play  " is Play.)
    let trimmed = text.trim();
    if trimmed.len() != text.len() && !trimmed.is_empty() {
        let at = text.find(trimmed).unwrap_or(0);
        return whole(c, trimmed, depth).map(|w| format!("{}{w}{}", &text[..at], &text[at + trimmed.len()..]));
    }
    for p in &c.patterns {
        if let Some(got) = p.fit(text) {
            return Some(p.fill(c, &got, depth));
        }
    }
    // A mark before the words ("✔  Ready"): kept.
    let mark = text.find(|ch: char| ch.is_alphanumeric()).unwrap_or(0);
    if mark > 0 && text[..mark].chars().all(|ch| !ch.is_ascii_punctuation() || ch == '•' || ch == '-') && text[..mark].ends_with(' ') {
        return whole(c, &text[mark..], depth).map(|w| format!("{}{w}", &text[..mark]));
    }
    None
}

fn look_up(c: &Catalog, text: &str, depth: u8) -> Option<String> {
    if let Some(w) = whole(c, text, depth) {
        return Some(w);
    }
    // Line by line, then sentence by sentence: Some when any part has words.
    if text.contains('\n') {
        let mut any = false;
        let lines: Vec<String> = text
            .split('\n')
            .map(|l| match look_up(c, l, depth) {
                Some(w) => {
                    any = true;
                    w
                }
                None => l.to_owned(),
            })
            .collect();
        return any.then(|| lines.join("\n"));
    }
    // Parts set apart with a dot ("Ready   ·   2 h played").
    for sep in ["   ·   ", " · "] {
        if text.contains(sep) {
            let mut any = false;
            let parts: Vec<String> = text
                .split(sep)
                .map(|p| match look_up(c, p, depth) {
                    Some(w) => {
                        any = true;
                        w
                    }
                    None => p.to_owned(),
                })
                .collect();
            return any.then(|| parts.join(sep));
        }
    }
    // Sentence by sentence: the longest run of sentences that has words of
    // its own (a pattern can hold several), then on after it.
    let parts = sentences(text);
    if parts.len() > 1 {
        let mut any = false;
        let mut out = String::new();
        let mut i = 0;
        while i < parts.len() {
            let mut done = false;
            for j in (i + 1..=parts.len()).rev() {
                if i == 0 && j == parts.len() {
                    continue;
                }
                let run: String = parts[i..j].concat();
                let core = run.trim_end();
                if let Some(w) = whole(c, core, depth) {
                    any = true;
                    out.push_str(&w);
                    out.push_str(&run[core.len()..]);
                    i = j;
                    done = true;
                    break;
                }
            }
            if !done {
                out.push_str(parts[i]);
                i += 1;
            }
        }
        return any.then_some(out);
    }
    None
}

/// The sentences of a text, each with the spaces after it.
fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let b = text.as_bytes();
    for i in 0..b.len() {
        if matches!(b[i], b'.' | b'?' | b'!' | b':') && b.get(i + 1) == Some(&b' ') && b.get(i + 2).is_some_and(|c| c.is_ascii_uppercase()) {
            out.push(&text[start..i + 2]);
            start = i + 2;
        }
    }
    out.push(&text[start..]);
    out
}

/// Anything drawn with words, in the language now: words (&str, String)
/// are looked up; words already styled or laid out (RichText, a
/// LayoutJob…) are as they are (their words were looked up when made).
pub trait Words {
    type Out;
    fn words(self) -> Self::Out;
}

impl Words for &str {
    type Out = String;
    fn words(self) -> String {
        words(self)
    }
}

impl Words for &&str {
    type Out = String;
    fn words(self) -> String {
        words(self)
    }
}

impl Words for String {
    type Out = String;
    fn words(self) -> String {
        words(&self)
    }
}

impl Words for &String {
    type Out = String;
    fn words(self) -> String {
        words(self)
    }
}

impl Words for &mut String {
    type Out = String;
    fn words(self) -> String {
        words(self)
    }
}

impl Words for std::borrow::Cow<'_, str> {
    type Out = String;
    fn words(self) -> String {
        words(&self)
    }
}

macro_rules! as_they_are {
    ($($t:ty),*) => {$(
        impl Words for $t {
            type Out = $t;
            fn words(self) -> $t {
                self
            }
        }
    )*};
}
as_they_are!(eframe::egui::RichText, eframe::egui::WidgetText, eframe::egui::text::LayoutJob, std::sync::Arc<eframe::egui::Galley>);

/// `t` for words made while running (and anything drawn: Words).
pub fn tr<W: Words>(w: W) -> W::Out {
    w.words()
}

/// Which language Homeport's words follow by itself: the operating
/// system's, when it's one Homeport has (None: English). Also the games'
/// language until the player chooses one (language.rs).
pub fn system_language() -> Option<String> {
    #[cfg(test)]
    return None;
    #[cfg(not(test))]
    {
        let raw = os_language()?;
        console_code(&raw)
    }
}

/// An operating system's language tag ("de-DE", "pt_BR.UTF-8") as the
/// console's language code when Homeport is translated into it.
pub fn console_code(raw: &str) -> Option<String> {
    let tag = raw.split(['.', '@']).next().unwrap_or("").replace('_', "-");
    let lower = tag.to_ascii_lowercase();
    let base = lower.split('-').next().unwrap_or("");
    let region = lower.split('-').nth(1).unwrap_or("");
    Some(
        match (base, region) {
            ("de", _) => "de",
            ("fr", "ca") => "fr-CA",
            ("fr", _) => "fr",
            ("es", "" | "es") => "es",
            ("es", _) => "es-419",
            ("it", _) => "it",
            ("pt", "br") => "pt-BR",
            ("pt", _) => "pt",
            _ => return None,
        }
        .to_owned(),
    )
}

#[cfg(all(windows, not(test)))]
fn os_language() -> Option<String> {
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buf = [0u16; 85];
    let n = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    (n > 1).then(|| String::from_utf16_lossy(&buf[..n as usize - 1]))
}

#[cfg(all(not(windows), not(test)))]
fn os_language() -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"].iter().filter_map(|v| std::env::var(v).ok()).find(|v| !v.is_empty() && v != "C" && v != "POSIX")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Every string written in Homeport's code (its window's crate, and the
    /// language names it shows), as the compiler reads them.
    fn english() -> BTreeSet<String> {
        let mut all = BTreeSet::new();
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files: Vec<_> = std::fs::read_dir(&src).unwrap().flatten().map(|e| e.path()).collect();
        files.push(src.join("../../swrc-profiles/src/language.rs"));
        // What Prepare again brings a game an update improved.
        files.push(src.join("../../swrc-profiles/src/conversion.rs"));
        for f in files.iter().filter(|f| f.extension().is_some_and(|e| e == "rs")) {
            all.extend(literals(&std::fs::read_to_string(f).unwrap().replace("\r\n", "\n")));
        }
        all
    }

    /// The "…" strings of Rust code, unescaped (not raw or byte strings).
    fn literals(src: &str) -> Vec<String> {
        let b: Vec<char> = src.chars().collect();
        let mut out = Vec::new();
        let mut i = 0;
        let word = |c: char| c.is_alphanumeric() || c == '_';
        while i < b.len() {
            let c = b[i];
            if c == '/' && b.get(i + 1) == Some(&'/') {
                while i < b.len() && b[i] != '\n' {
                    i += 1;
                }
            } else if c == '/' && b.get(i + 1) == Some(&'*') {
                let mut d = 0;
                while i < b.len() {
                    if b[i] == '/' && b.get(i + 1) == Some(&'*') {
                        d += 1;
                        i += 2;
                    } else if b[i] == '*' && b.get(i + 1) == Some(&'/') {
                        d -= 1;
                        i += 2;
                        if d == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
            } else if (c == 'r' || (c == 'b' && b.get(i + 1) == Some(&'r'))) && (i == 0 || !word(b[i - 1])) && {
                let mut j = i + 1 + (c == 'b') as usize;
                while b.get(j) == Some(&'#') {
                    j += 1;
                }
                b.get(j) == Some(&'"')
            } {
                // A raw string: skipped.
                let mut j = i + 1 + (c == 'b') as usize;
                let mut hashes = 0;
                while b[j] == '#' {
                    hashes += 1;
                    j += 1;
                }
                j += 1;
                loop {
                    if b[j] == '"' && (0..hashes).all(|h| b.get(j + 1 + h) == Some(&'#')) {
                        break;
                    }
                    j += 1;
                }
                i = j + 1 + hashes;
            } else if c == 'b' && matches!(b.get(i + 1), Some('"') | Some('\'')) && (i == 0 || !word(b[i - 1])) {
                let q = b[i + 1];
                let mut j = i + 2;
                while b[j] != q {
                    j += if b[j] == '\\' { 2 } else { 1 };
                }
                i = j + 1;
            } else if c == '"' {
                let mut s = String::new();
                let mut j = i + 1;
                while b[j] != '"' {
                    if b[j] == '\\' {
                        let n = b[j + 1];
                        j += 2;
                        match n {
                            'n' => s.push('\n'),
                            't' => s.push('\t'),
                            'r' => s.push('\r'),
                            '0' => s.push('\0'),
                            '\n' => {
                                while matches!(b[j], ' ' | '\t' | '\n' | '\r') {
                                    j += 1;
                                }
                            }
                            'u' => {
                                let end = (j..).find(|&k| b[k] == '}').unwrap();
                                let hex: String = b[j + 1..end].iter().collect();
                                s.push(char::from_u32(u32::from_str_radix(&hex, 16).unwrap()).unwrap());
                                j = end + 1;
                            }
                            'x' => {
                                let hex: String = b[j..j + 2].iter().collect();
                                s.push(u8::from_str_radix(&hex, 16).unwrap() as char);
                                j += 2;
                            }
                            other => s.push(other),
                        }
                    } else {
                        s.push(b[j]);
                        j += 1;
                    }
                }
                out.push(s);
                i = j + 1;
            } else if c == '\'' {
                // A char ('x', '\n', '\u{..}'), or a lifetime.
                if b.get(i + 1) == Some(&'\\') {
                    let mut j = i + 2;
                    while b[j] != '\'' {
                        j += 1;
                    }
                    i = j + 1;
                } else if b.get(i + 2) == Some(&'\'') {
                    i += 3;
                } else {
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
        out
    }

    #[test]
    fn every_translation_is_of_english_words_with_its_holes() {
        let english = english();
        assert!(english.contains("Prepare") && english.contains("{} and {}"), "the code's strings are read");
        let mut wrong = Vec::new();
        let mut counts = Vec::new();
        for (code, text, _) in LANGS {
            let map: serde_json::Map<String, serde_json::Value> = serde_json::from_str(text).unwrap_or_else(|e| panic!("lang/{code}.json: {e}"));
            counts.push((code, map.len()));
            for (k, v) in &map {
                let v = v.as_str().unwrap_or_else(|| panic!("lang/{code}.json: {k:?} is not words"));
                if !english.contains(k) {
                    wrong.push(format!("{code}: {k:?} is not in the code (changed or gone?)"));
                }
                let (mut a, mut b) = (holes(k), holes(v));
                // Named holes may move; {} ones keep their order.
                a.sort();
                b.sort();
                if a != b {
                    wrong.push(format!("{code}: {k:?} has holes {a:?}, its translation {v:?} {b:?}"));
                }
                if v.trim().is_empty() && !k.trim().is_empty() {
                    wrong.push(format!("{code}: {k:?} has no translation"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        // Each language has the same words.
        let keys = |t: &str| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(t).unwrap().keys().cloned().collect::<BTreeSet<_>>();
        let first = keys(LANGS[0].1);
        for (code, text, _) in &LANGS[1..] {
            let these = keys(text);
            let missing: Vec<_> = first.difference(&these).take(10).collect();
            let extra: Vec<_> = these.difference(&first).take(10).collect();
            assert!(missing.is_empty() && extra.is_empty(), "{code}: missing {missing:?}, more than German {extra:?}");
        }
        println!("{counts:?}");
    }

    #[test]
    fn words_find_their_language_by_pattern() {
        let c = parse(r#"{
            "Play": "Spielen",
            "Prepare": "Vorbereiten",
            "Prepared {done} of {all} games": "{all} Spiele: {done} vorbereitet",
            "{} and also {}": "{} und auch {}",
            "{} and {}": "{} und {}",
            "Press {} to {}.": "Drücke {}, um {}.",
            "Saved.": "Gespeichert.",
            "Starts in {}": "Startet auf {}"
        }"#);
        let l = |s: &str| look_up(&c, s, 0);
        assert_eq!(l("Play").as_deref(), Some("Spielen"));
        assert_eq!(l("  Play ").as_deref(), Some("  Spielen "));
        assert_eq!(l("Prepared 3 of 5 games").as_deref(), Some("5 Spiele: 3 vorbereitet"));
        assert_eq!(l("Play and also Prepare").as_deref(), Some("Spielen und auch Vorbereiten"), "holes with words of their own");
        assert_eq!(l("Kirby and the Forgotten Land"), None, "few letters of its own: not a pattern");
        assert_eq!(l("Saved. Something new."), Some("Gespeichert. Something new.".into()), "sentence by sentence");
        assert_eq!(l("Play\nSaved.\nOther").as_deref(), Some("Spielen\nGespeichert.\nOther"), "line by line");
        assert_eq!(l("Nothing like it"), None);
        assert_eq!(l("Starts in é"), Some("Startet auf é".into()), "not cut inside a letter");
        assert_eq!(l("Starts ié"), None);
        assert_eq!(l("Prepared 3 of 5 gamesX"), None, "the whole text");
        assert_eq!(holes("Prepared {done} of {all:>3} games, {} and {:.1}"), ["done", "all", "#0", "#1"]);
        assert_eq!(holes("{{not a hole}}"), Vec::<String>::new());
    }

    #[test]
    fn english_unless_set_and_back() {
        assert_eq!(t("Play"), "Play");
        set(Some("de"));
        assert_eq!(current(), Some("de"));
        assert_ne!(t("Play"), "Play");
        assert_eq!(words("Some words nobody wrote"), "Some words nobody wrote");
        set(None);
        assert_eq!(t("Play"), "Play");
        assert_eq!(console_code("de_DE.UTF-8").as_deref(), Some("de"));
        assert_eq!(console_code("es-MX").as_deref(), Some("es-419"));
        assert_eq!(console_code("es-ES").as_deref(), Some("es"));
        assert_eq!(console_code("pt-PT").as_deref(), Some("pt"));
        assert_eq!(console_code("pt-BR").as_deref(), Some("pt-BR"));
        assert_eq!(console_code("en-GB"), None);
        assert_eq!(console_code("ja-JP"), None);
        assert_eq!(for_console("pt"), Some("pt-BR"));
        assert_eq!(for_console("es-419"), Some("es"));
        assert_eq!(for_console("ja"), None);
    }
}
