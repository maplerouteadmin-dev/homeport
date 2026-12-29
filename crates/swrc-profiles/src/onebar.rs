//! One progress bar for work done in parts: it goes from 0 to 100% once.
//!
//! The shader step (`swrc shaders`, then `swrc prebuild`) reports each of
//! its parts with a count of its own, and the windows showed each part's
//! count: a player saw the bar fill to 100% five times or so before the
//! game started. Here the parts share one bar, each by the time it is
//! expected to take (its weight, in seconds).
//!
//! The bar never goes back, and it shows 100% only once `finish` is
//! called: while it works it stops at 99%. A part that comes before the
//! one at hand is ignored (a late count from another thread); one later
//! than it starts there, and the parts in between count as done. When a
//! plan changes (a part's weight is better known, or the totals behind a
//! count change), what is left of the bar is shared out again from where
//! it stands, so it neither jumps back nor stands still.

/// The shader step's parts, in order, as `swrc` names them in its
/// `@progress` lines, and how long each takes, about (seconds; Mario
/// Tennis Aces on a PC, 0.4.14: scan 6 s, translations 35 s, variants
/// 25 s, pack 3 s, the driver's start 3 s, pipelines and libraries
/// 100 s, the driver's cache 4 s). `swrc shaders` sends its own plan
/// (`@plan`) with the parts it will do and weights from its counts.
pub const SHADER_STEP: &[(&str, f64)] = &[
    ("shader archives", 6.0),
    ("shaders", 35.0),
    ("shader variants", 25.0),
    ("shader pack", 3.0),
    ("graphics driver", 3.0),
    ("compute shaders", 0.0),
    ("pipelines", 100.0),
    ("pipeline cache", 4.0),
];

/// Whether `phase` is a part of the shader step.
pub fn in_shader_step(phase: &str) -> bool {
    SHADER_STEP.iter().any(|(p, _)| *p == phase)
}

/// The highest the bar shows before `finish`.
const UNDONE: f64 = 0.99;

#[derive(Clone, Debug)]
pub struct OneBar {
    /// The parts in order, and their weights.
    parts: Vec<(String, f64)>,
    /// The part at hand.
    at: Option<usize>,
    /// Where the bar stood when the part at hand began (or the plan last
    /// changed), and how far the part was then.
    from: f64,
    f0: f64,
    /// How far the part at hand is (0 to 1).
    f: f64,
    shown: f64,
    finished: bool,
    /// The last time left said: when (seconds since the start), and it.
    eta: Option<(f64, f64)>,
}

impl OneBar {
    pub fn new(parts: &[(&str, f64)]) -> Self {
        OneBar { parts: parts.iter().map(|(p, w)| (p.to_string(), w.max(0.0))).collect(), at: None, from: 0.0, f0: 0.0, f: 0.0, shown: 0.0, finished: false, eta: None }
    }

    /// The shader step's bar.
    pub fn shader_step() -> Self {
        OneBar::new(SHADER_STEP)
    }

    /// New weights for parts (by name; a name not in the plan joins it at
    /// the end). What is left of the bar is shared out again.
    pub fn plan(&mut self, weights: &[(String, f64)]) {
        for (name, w) in weights {
            let w = if w.is_finite() { w.max(0.0) } else { 0.0 };
            match self.parts.iter_mut().find(|(p, _)| p == name) {
                Some(p) => p.1 = w,
                None => self.parts.push((name.clone(), w)),
            }
        }
        self.rebase(self.f);
    }

    /// The part at hand is at `f` now, with other totals behind it than
    /// before: the bar goes on from where it stands.
    pub fn rebase(&mut self, f: f64) {
        self.from = self.shown;
        self.f0 = f.clamp(0.0, 1.0);
        self.f = self.f0;
    }

    /// The part at hand (None before the first).
    pub fn at(&self) -> Option<&str> {
        self.at.map(|i| self.parts[i].0.as_str())
    }

    /// How long part `name` is expected to take (its weight).
    pub fn expected(&self, name: &str) -> Option<f64> {
        self.parts.iter().find(|(p, _)| p == name).map(|(_, w)| *w)
    }

    /// Part `name` is at `f` (0 to 1 of itself). The bar's fraction.
    pub fn part(&mut self, name: &str, f: f64) -> f64 {
        let Some(i) = self.parts.iter().position(|(p, _)| p == name) else { return self.shown };
        match self.at {
            Some(a) if i < a => return self.shown,
            Some(a) if i == a => {}
            _ => {
                self.at = Some(i);
                self.from = self.shown;
                self.f0 = 0.0;
                self.f = 0.0;
            }
        }
        let f = if f.is_finite() { f.clamp(0.0, 1.0) } else { 0.0 };
        self.f = self.f.max(f);
        let w = self.parts[i].1;
        let rest = w * (1.0 - self.f0) + self.parts[i + 1..].iter().map(|(_, w)| w).sum::<f64>();
        if rest > 0.0 && self.f > self.f0 {
            let raw = self.from + (1.0 - self.from) * w * (self.f - self.f0) / rest;
            self.shown = self.shown.max(raw.min(UNDONE));
        }
        self.shown
    }

    /// All of the work is done: 100%.
    pub fn finish(&mut self) {
        self.finished = true;
        self.shown = 1.0;
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    /// The bar's fraction (0 to 1; 1 only when finished).
    pub fn fraction(&self) -> f64 {
        self.shown
    }

    /// The bar's whole percent: 100 only when finished.
    pub fn percent(&self) -> u32 {
        if self.finished { 100 } else { ((self.shown * 100.0).floor() as u32).min(99) }
    }

    /// Seconds left, from how long the bar took to get where it is
    /// (`secs`: since it began), counted down between changes rather than
    /// bouncing up by a little. None while too little is known.
    pub fn left(&mut self, secs: f64) -> Option<f64> {
        if self.finished || self.shown < 0.03 || secs < 5.0 {
            return None;
        }
        let left = secs * (1.0 - self.shown) / self.shown;
        let left = match self.eta {
            Some((at, old)) => {
                let counted = (old - (secs - at)).max(0.0);
                if left > counted && left < counted * 1.15 { counted } else { left }
            }
            None => left,
        };
        self.eta = Some((secs, left));
        Some(left)
    }
}

/// How far a part without a count is after `secs`, if it takes about
/// `expected` seconds: on towards (never to) its end, so the bar moves.
pub fn guess(secs: f64, expected: f64) -> f64 {
    if expected <= 0.0 || secs <= 0.0 {
        return 0.0;
    }
    (1.0 - (-secs / expected).exp()).min(0.95)
}

/// A plan as `swrc` sends it after `@plan `: "shaders=35;pipelines=100".
pub fn plan_text(parts: &[(&str, f64)]) -> String {
    parts.iter().map(|(p, w)| format!("{p}={w:.1}")).collect::<Vec<_>>().join(";")
}

/// The parts and weights of a plan's text (the parts that read).
pub fn parse_plan(text: &str) -> Vec<(String, f64)> {
    text.split(';')
        .filter_map(|p| {
            let (name, w) = p.rsplit_once('=')?;
            let name = name.trim();
            let w: f64 = w.trim().parse().ok().filter(|w: &f64| w.is_finite() && *w >= 0.0)?;
            (!name.is_empty()).then(|| (name.to_string(), w))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parts of a shader step one after another, each to its own 100%:
    /// one bar that only goes up, and 100% once.
    #[test]
    fn one_bar_goes_up_once_to_100() {
        let mut b = OneBar::shader_step();
        let mut last = 0.0;
        let mut hundreds = 0;
        for (part, _) in SHADER_STEP {
            for i in 0..=20 {
                let f = b.part(part, i as f64 / 20.0);
                assert!(f >= last, "{part} {i}: {f} < {last}");
                assert!(b.percent() < 100, "100% before the end ({part} {i})");
                hundreds += (b.percent() == 100) as u32;
                last = f;
            }
        }
        assert_eq!(b.percent(), 99);
        b.finish();
        hundreds += (b.percent() == 100) as u32;
        assert_eq!((b.fraction(), hundreds), (1.0, 1));
    }

    /// The pipelines are the longest part: most of the bar.
    #[test]
    fn parts_count_by_their_time() {
        let mut b = OneBar::shader_step();
        for p in ["shader archives", "shaders", "shader variants", "shader pack"] {
            b.part(p, 1.0);
        }
        let before = b.fraction();
        assert!((0.3..0.45).contains(&before), "{before}");
        b.part("pipelines", 0.5);
        assert!((0.6..0.75).contains(&b.fraction()), "{}", b.fraction());
        // A part skipped over (no work in it): what is left is shared out
        // over the parts still to come.
        let mut b = OneBar::shader_step();
        b.part("shader pack", 1.0);
        assert!(b.fraction() < 0.05, "{}", b.fraction());
    }

    /// A late count of an earlier part, or a smaller one: no step back.
    #[test]
    fn never_back() {
        let mut b = OneBar::shader_step();
        b.part("shaders", 0.8);
        let at = b.fraction();
        b.part("shader archives", 0.1);
        b.part("shaders", 0.2);
        assert_eq!(b.fraction(), at);
        b.part("not a part", 1.0);
        assert_eq!(b.fraction(), at);
    }

    /// Parts left out (no prebuild) count as done when a later one starts;
    /// a plan without them takes the bar to the end with the parts done.
    #[test]
    fn a_plan_shares_out_what_is_left() {
        let mut b = OneBar::shader_step();
        let none: Vec<(String, f64)> = ["graphics driver", "compute shaders", "pipelines", "pipeline cache"].iter().map(|p| (p.to_string(), 0.0)).collect();
        b.part("shader archives", 1.0);
        b.part("shaders", 0.5);
        let at = b.fraction();
        b.plan(&none);
        assert_eq!(b.fraction(), at, "a new plan moves nothing by itself");
        b.part("shaders", 1.0);
        b.part("shader variants", 1.0);
        b.part("shader pack", 1.0);
        assert_eq!(b.percent(), 99, "{}", b.fraction());
        // A count whose total grew: on from where it is, to the end.
        let mut b = OneBar::new(&[("shaders", 1.0)]);
        b.part("shaders", 0.6);
        let at = b.fraction();
        b.rebase(0.3);
        b.part("shaders", 0.3);
        assert_eq!(b.fraction(), at);
        b.part("shaders", 0.65);
        assert!(b.fraction() > at && b.fraction() < 0.99);
        b.part("shaders", 1.0);
        assert_eq!(b.percent(), 99);
    }

    #[test]
    fn time_left_from_the_whole_bar() {
        let mut b = OneBar::new(&[("a", 1.0), ("b", 1.0)]);
        assert_eq!(b.left(10.0), None);
        b.part("a", 0.5);
        // A quarter in 20 s: 60 s left.
        assert_eq!(b.left(4.0), None, "too soon");
        assert_eq!(b.left(20.0).map(|s| s.round()), Some(60.0));
        // A little more than counted down: the countdown stays.
        assert_eq!(b.left(21.0).map(|s| s.round()), Some(59.0));
        // Much more: said.
        assert_eq!(b.left(40.0).map(|s| s.round()), Some(120.0));
        b.finish();
        assert_eq!(b.left(50.0), None);
    }

    #[test]
    fn guesses_move_but_never_finish() {
        assert_eq!(guess(0.0, 10.0), 0.0);
        assert!(guess(5.0, 10.0) > 0.3 && guess(5.0, 10.0) < guess(10.0, 10.0));
        assert_eq!(guess(1000.0, 10.0), 0.95);
        assert_eq!(guess(5.0, 0.0), 0.0);
    }

    #[test]
    fn plans_as_text() {
        let t = plan_text(&[("shader archives", 6.0), ("pipelines", 12.25)]);
        assert_eq!(t, "shader archives=6.0;pipelines=12.2");
        assert_eq!(parse_plan(&t), vec![("shader archives".to_string(), 6.0), ("pipelines".to_string(), 12.2)]);
        assert_eq!(parse_plan("x;=3;a=-1;b=nan;c=2"), vec![("c".to_string(), 2.0)]);
    }
}
