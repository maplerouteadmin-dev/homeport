//! Controllers in full screen: what was pressed, as moves and choices.
//! A thread waits for them, so nothing runs while nothing is pressed.

use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Left,
    Right,
    Up,
    Down,
    /// The button that chooses (A; the bottom one on most controllers).
    Ok,
    Back,
    Saves,
    More,
    /// The shoulder buttons.
    Prev,
    Next,
    Menu,
}

/// What its buttons are called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Keyboard,
    Xbox,
    PlayStation,
    Nintendo,
}

impl Kind {
    /// As the games tell controllers apart (swrc-runtime, devices.rs).
    pub fn of(name: &str) -> Kind {
        let n = name.to_ascii_lowercase();
        let has = |keys: &[&str]| keys.iter().any(|k| n.contains(k));
        if has(&["nintendo", "pro controller", "joy-con", "joycon", "switch"]) {
            Kind::Nintendo
        } else if has(&["dualsense", "dualshock", "ps4", "ps5", "playstation"]) || n == "wireless controller" {
            Kind::PlayStation
        } else {
            Kind::Xbox
        }
    }

    /// The button's name in a hint.
    pub fn button(self, nav: Nav) -> &'static str {
        use Kind::*;
        match (nav, self) {
            (Nav::Ok, Keyboard) => "Enter",
            (Nav::Back, Keyboard) => "Esc",
            (Nav::Saves, Keyboard) => "X",
            (Nav::More, Keyboard) => "Y",
            (Nav::Prev, Keyboard) => "Q",
            (Nav::Next, Keyboard) => "E",
            (Nav::Menu, Keyboard) => "F1",
            (Nav::Ok, PlayStation) => "✕",
            (Nav::Back, PlayStation) => "○",
            (Nav::Saves, PlayStation) => "□",
            (Nav::More, PlayStation) => "△",
            (Nav::Prev, PlayStation) => "L1",
            (Nav::Next, PlayStation) => "R1",
            (Nav::Menu, PlayStation) => "Options",
            (Nav::Ok, _) => "A",
            (Nav::Back, _) => "B",
            (Nav::Saves, _) => "X",
            (Nav::More, _) => "Y",
            (Nav::Prev, Xbox) => "LB",
            (Nav::Next, Xbox) => "RB",
            (Nav::Prev, Nintendo) => "L",
            (Nav::Next, Nintendo) => "R",
            (Nav::Menu, Nintendo) => "+",
            (Nav::Menu, Xbox) => "☰",
            (Nav::Left | Nav::Right | Nav::Up | Nav::Down, _) => "",
        }
    }
}

/// The move or choice a button means. A Nintendo controller's A is on the
/// right, where others have B.
fn nav_of(button: gilrs::Button, kind: Kind) -> Option<Nav> {
    use gilrs::Button as G;
    let swap = kind == Kind::Nintendo;
    Some(match button {
        G::South => if swap { Nav::Back } else { Nav::Ok },
        G::East => if swap { Nav::Ok } else { Nav::Back },
        G::West => if swap { Nav::More } else { Nav::Saves },
        G::North => if swap { Nav::Saves } else { Nav::More },
        G::LeftTrigger | G::LeftTrigger2 => Nav::Prev,
        G::RightTrigger | G::RightTrigger2 => Nav::Next,
        G::Start | G::Select => Nav::Menu,
        G::DPadLeft => Nav::Left,
        G::DPadRight => Nav::Right,
        G::DPadUp => Nav::Up,
        G::DPadDown => Nav::Down,
        _ => return None,
    })
}

/// Which way the left stick points; it has to come well back to let go.
fn stick(x: f32, y: f32, was: Option<Nav>) -> Option<Nav> {
    let need = if was.is_some() { 0.4 } else { 0.6 };
    if x.abs().max(y.abs()) < need {
        None
    } else if x.abs() > y.abs() {
        Some(if x > 0.0 { Nav::Right } else { Nav::Left })
    } else {
        Some(if y > 0.0 { Nav::Up } else { Nav::Down })
    }
}

/// The controllers, while this lives.
pub struct Pads {
    rx: Receiver<(Nav, Kind)>,
    stop: Arc<AtomicBool>,
}

impl Drop for Pads {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Pads {
    pub fn start(ctx: &egui::Context) -> Pads {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (ctx, done) = (ctx.clone(), stop.clone());
        std::thread::spawn(move || {
            let Ok(mut g) = gilrs::Gilrs::new() else { return };
            // The direction held, and when it counts again.
            let mut held: Option<(Nav, Kind, Instant)> = None;
            let mut lean = None;
            let send = |nav, kind| {
                let ok = tx.send((nav, kind)).is_ok();
                ctx.request_repaint();
                ok
            };
            while !done.load(Ordering::Relaxed) {
                let wait = held.map_or(Duration::from_secs(1), |h| h.2.saturating_duration_since(Instant::now()).max(Duration::from_millis(1)));
                if let Some(ev) = g.next_event_blocking(Some(wait)) {
                    use gilrs::EventType as E;
                    let pad = g.gamepad(ev.id);
                    let kind = Kind::of(pad.name());
                    let (pressed, released) = match ev.event {
                        E::ButtonPressed(b, _) => (nav_of(b, kind), None),
                        E::ButtonReleased(b, _) => (None, nav_of(b, kind)),
                        E::AxisChanged(gilrs::Axis::LeftStickX | gilrs::Axis::LeftStickY, ..) => {
                            let now = stick(pad.value(gilrs::Axis::LeftStickX), pad.value(gilrs::Axis::LeftStickY), lean);
                            let was = std::mem::replace(&mut lean, now);
                            if now == was { (None, None) } else { (now, was) }
                        }
                        E::Disconnected => {
                            lean = None;
                            held = None;
                            (None, None)
                        }
                        _ => (None, None),
                    };
                    if held.is_some_and(|h| Some(h.0) == released) {
                        held = None;
                    }
                    if let Some(nav) = pressed {
                        if matches!(nav, Nav::Left | Nav::Right | Nav::Up | Nav::Down) {
                            held = Some((nav, kind, Instant::now() + Duration::from_millis(380)));
                        }
                        if !send(nav, kind) {
                            return;
                        }
                    }
                }
                if let Some((nav, kind, at)) = &mut held
                    && Instant::now() >= *at
                {
                    *at = Instant::now() + Duration::from_millis(110);
                    if !send(*nav, *kind) {
                        return;
                    }
                }
            }
        });
        Pads { rx, stop }
    }

    pub fn pressed(&self) -> Vec<(Nav, Kind)> {
        self.rx.try_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_is_where_the_controller_has_it() {
        use gilrs::Button as G;
        let xbox = Kind::of("Xbox 360 Controller for Windows");
        let pro = Kind::of("Nintendo Switch Pro Controller");
        assert_eq!((nav_of(G::South, xbox), nav_of(G::East, xbox)), (Some(Nav::Ok), Some(Nav::Back)));
        assert_eq!((nav_of(G::South, pro), nav_of(G::East, pro)), (Some(Nav::Back), Some(Nav::Ok)));
        assert_eq!((nav_of(G::West, pro), pro.button(Nav::More)), (Some(Nav::More), "Y"));
        assert_eq!(Kind::of("DualSense Wireless Controller"), Kind::PlayStation);
        assert_eq!(Kind::of("Steam Deck Controller"), Kind::Xbox);
    }

    #[test]
    fn a_stick_has_to_come_back() {
        assert_eq!(stick(0.5, 0.0, None), None);
        assert_eq!(stick(0.7, 0.2, None), Some(Nav::Right));
        assert_eq!(stick(0.5, 0.2, Some(Nav::Right)), Some(Nav::Right));
        assert_eq!(stick(0.2, 0.1, Some(Nav::Right)), None);
        assert_eq!(stick(0.1, -0.9, None), Some(Nav::Down));
    }
}
