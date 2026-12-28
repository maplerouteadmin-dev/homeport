//! Which place (and so which player) each controller has this session.
//!
//! Controllers are told apart by a stable key, not by their name: under
//! Steam Input (the Steam Deck's Game Mode, Big Picture) every controller is
//! a "Steam Virtual Gamepad" with the same name and the same vendor,
//! product and version, so the name and gilrs' UUID are the same for all of
//! them. The evdev name ("Microsoft X-Box 360 pad N") carries Steam's slot
//! N, which SDL also reads (GetSteamVirtualGamepadSlot); Steam's
//! `SteamVirtualGamepadInfo` file names the real controller in each slot.
//!
//! A controller that goes away keeps its place: the same controller coming
//! back (Steam re-creating its virtual pad, a Bluetooth pad waking up) is
//! the same player again, and for a short while the game still sees that
//! player connected, so a quick drop doesn't make it ask for controllers.

use std::time::{Duration, Instant};

/// How long a controller that went away still counts as connected.
pub const GRACE: Duration = Duration::from_secs(5);

/// Valve's vendor id and the product id of Steam's virtual gamepads.
const STEAM_VENDOR: u16 = 0x28de;
const STEAM_VIRTUAL_PRODUCT: u16 = 0x11ff;

/// Whether this is one of Steam Input's virtual gamepads.
pub fn is_steam_virtual(vendor: Option<u16>, product: Option<u16>, os_name: &str) -> bool {
    (vendor == Some(STEAM_VENDOR) && product == Some(STEAM_VIRTUAL_PRODUCT))
        || os_name.to_ascii_lowercase().contains("steam virtual gamepad")
}

/// Steam's slot of a virtual gamepad, from its system name ("Microsoft
/// X-Box 360 pad 1" on Linux): the number after "pad ".
pub fn steam_slot(os_name: &str) -> Option<u32> {
    let at = os_name.rfind("pad ")? + 4;
    let digits: String = os_name[at..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// The key a controller is known by: its UUID, and for a Steam virtual
/// gamepad also Steam's slot (they all share one UUID).
pub fn pad_key(uuid: &str, steam_slot: Option<u32>) -> String {
    match steam_slot {
        Some(s) => format!("{uuid}-steam{s}"),
        None => uuid.to_string(),
    }
}

/// The UUID part of a key (what settings saved before keys had a slot use).
pub fn key_uuid(key: &str) -> &str {
    key.split_once("-steam").map(|(u, _)| u).unwrap_or(key)
}

/// Parses `SDL_GAMECONTROLLER_IGNORE_DEVICES` ("0xVID/0xPID,..."), which
/// Steam sets for the games it starts: the real controllers it has turned
/// into virtual ones.
pub fn parse_ignore_list(text: &str) -> Vec<(u16, u16)> {
    let num = |s: &str| {
        let s = s.trim();
        let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
        u16::from_str_radix(s, 16).ok()
    };
    text.split(',')
        .filter_map(|e| {
            let (v, p) = e.split_once('/')?;
            Some((num(v)?, num(p)?))
        })
        .collect()
}

/// Whether a controller is the real one behind a Steam virtual gamepad:
/// while Steam's virtual gamepads are there, the real controllers Steam
/// lists are left out (as SDL does), or one pad would play twice.
pub fn hidden_by_steam(vendor: Option<u16>, product: Option<u16>, steam_present: bool, ignore: &[(u16, u16)]) -> bool {
    match (vendor, product) {
        (Some(v), Some(p)) => steam_present && !(v == STEAM_VENDOR && p == STEAM_VIRTUAL_PRODUCT) && ignore.contains(&(v, p)),
        _ => false,
    }
}

/// One of Steam's virtual gamepad slots, from `SteamVirtualGamepadInfo`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SteamSlot {
    pub slot: u32,
    /// The real controller's name, vendor and product.
    pub name: String,
    pub vendor: u16,
    pub product: u16,
}

/// Reads Steam's `SteamVirtualGamepadInfo` file: `[slot N]` sections with
/// `name=...`, `VID=0x...`, `PID=0x...` (and type, handle), as SDL does.
pub fn parse_steam_info(text: &str) -> Vec<SteamSlot> {
    let mut out: Vec<SteamSlot> = Vec::new();
    let num = |v: &str| {
        let v = v.trim();
        match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
            Some(h) => u16::from_str_radix(h, 16).ok(),
            None => v.parse().ok(),
        }
        .unwrap_or(0)
    };
    for line in text.lines() {
        let line = line.trim();
        if let Some(n) = line.strip_prefix("[slot ").and_then(|r| r.strip_suffix(']')) {
            match n.trim().parse() {
                Ok(slot) if !out.iter().any(|s| s.slot == slot) => out.push(SteamSlot { slot, ..Default::default() }),
                _ => out.push(SteamSlot { slot: u32::MAX, ..Default::default() }),
            }
        } else if let (Some(cur), Some((k, v))) = (out.last_mut(), line.split_once('=')) {
            match k.trim() {
                "name" => cur.name = v.trim().to_string(),
                "VID" => cur.vendor = num(v),
                "PID" => cur.product = num(v),
                _ => {}
            }
        }
    }
    out.retain(|s| s.slot != u32::MAX);
    out
}

#[derive(Clone, Debug, PartialEq)]
struct Place<Id> {
    key: String,
    /// The controller there now, None while it is away.
    id: Option<Id>,
    /// When it went away.
    gone: Option<Instant>,
}

/// The places, in order: place i is the i-th controller of the session.
#[derive(Clone, Debug)]
pub struct PadSlots<Id> {
    places: Vec<Option<Place<Id>>>,
}

impl<Id> Default for PadSlots<Id> {
    fn default() -> Self {
        PadSlots { places: Vec::new() }
    }
}

impl<Id: Copy + PartialEq> PadSlots<Id> {
    /// Takes the controllers connected now, as (id, key), new ones in the
    /// order they should get places. A place stays with its controller
    /// only while the same id still has the same key (gilrs may give a
    /// re-created pad another's id); a controller that went away keeps its
    /// place for its own return, and after GRACE a new controller may take
    /// it if no place is free.
    pub fn update(&mut self, connected: &[(Id, String)], now: Instant) {
        for place in self.places.iter_mut().flatten() {
            let here = place.id.is_some_and(|id| connected.iter().any(|(c, k)| *c == id && *k == place.key));
            if !here && place.id.is_some() {
                place.id = None;
                place.gone = Some(now);
            }
        }
        for (id, key) in connected {
            if self.places.iter().flatten().any(|p| p.id == Some(*id)) {
                continue;
            }
            // Its own place, kept while it was away.
            if let Some(p) = self.places.iter_mut().flatten().find(|p| p.id.is_none() && p.key == *key) {
                p.id = Some(*id);
                p.gone = None;
                continue;
            }
            let new = Place { key: key.clone(), id: Some(*id), gone: None };
            // A free place, else one whose controller has been away longer
            // than GRACE (the first such), else a new place at the end.
            let free = self.places.iter().position(|p| p.is_none()).or_else(|| {
                self.places
                    .iter()
                    .position(|p| p.as_ref().is_some_and(|p| p.id.is_none() && p.gone.is_none_or(|t| now.duration_since(t) >= GRACE)))
            });
            match free {
                Some(i) => self.places[i] = Some(new),
                None => self.places.push(Some(new)),
            }
        }
    }

    /// The place of a connected controller.
    pub fn place_of(&self, id: Id) -> Option<usize> {
        self.places.iter().position(|p| p.as_ref().is_some_and(|p| p.id == Some(id)))
    }

    /// The controller in each place (None: empty or away).
    pub fn ids(&self) -> Vec<Option<Id>> {
        self.places.iter().map(|p| p.as_ref().and_then(|p| p.id)).collect()
    }

    /// The key of each place (also while its controller is away).
    pub fn keys(&self) -> Vec<Option<String>> {
        self.places.iter().map(|p| p.as_ref().map(|p| p.key.clone())).collect()
    }

    /// Places whose controller went away less than GRACE ago: their players
    /// still count as connected (with no input).
    pub fn held(&self, now: Instant) -> Vec<usize> {
        self.places
            .iter()
            .enumerate()
            .filter(|(_, p)| p.as_ref().is_some_and(|p| p.id.is_none() && p.gone.is_some_and(|t| now.duration_since(t) < GRACE)))
            .map(|(i, _)| i)
            .collect()
    }

    pub fn len(&self) -> usize {
        self.places.len()
    }

    pub fn is_empty(&self) -> bool {
        self.places.is_empty()
    }
}

/// Names for the join screen and the Controllers page that tell equal
/// controllers apart: a name shared by several gets the place's number.
pub fn distinct_labels(labels: &[(usize, String)]) -> Vec<String> {
    labels
        .iter()
        .map(|(place, l)| {
            if labels.iter().filter(|(_, o)| o == l).count() > 1 {
                format!("{l} {}", place + 1)
            } else {
                l.clone()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(list: &[(u32, &str)]) -> Vec<(u32, String)> {
        list.iter().map(|(i, k)| (*i, k.to_string())).collect()
    }

    #[test]
    fn steam_virtual_pads_are_told_apart_by_slot() {
        assert!(is_steam_virtual(Some(0x28de), Some(0x11ff), "Microsoft X-Box 360 pad 0"));
        assert!(is_steam_virtual(None, None, "Steam Virtual Gamepad"));
        assert!(!is_steam_virtual(Some(0x045e), Some(0x028e), "Microsoft X-Box 360 pad"));
        assert_eq!(steam_slot("Microsoft X-Box 360 pad 0"), Some(0));
        assert_eq!(steam_slot("Microsoft X-Box 360 pad 12"), Some(12));
        assert_eq!(steam_slot("Steam Virtual Gamepad"), None);
        let (a, b) = (pad_key("u", Some(0)), pad_key("u", Some(1)));
        assert_ne!(a, b);
        assert_eq!(key_uuid(&a), "u");
        assert_eq!(key_uuid("plain"), "plain");
    }

    #[test]
    fn two_pads_with_the_same_name_get_two_places() {
        let t = Instant::now();
        let mut s = PadSlots::default();
        s.update(&c(&[(0, "u-steam0"), (1, "u-steam1")]), t);
        assert_eq!(s.place_of(0), Some(0));
        assert_eq!(s.place_of(1), Some(1));
        // Same name, same UUID, no Steam slot (two identical pads): still two.
        let mut s = PadSlots::default();
        s.update(&c(&[(0, "u"), (1, "u")]), t);
        assert_eq!(s.ids(), [Some(0), Some(1)]);
    }

    #[test]
    fn a_re_created_pad_keeps_its_place_even_with_the_other_id() {
        let t = Instant::now();
        let mut s = PadSlots::default();
        s.update(&c(&[(0, "u-steam0"), (1, "u-steam1")]), t);
        // Steam re-creates both; gilrs hands the ids out the other way round.
        s.update(&c(&[(0, "u-steam1"), (1, "u-steam0")]), t + Duration::from_millis(16));
        assert_eq!(s.place_of(1), Some(0));
        assert_eq!(s.place_of(0), Some(1));
        assert!(s.held(t + Duration::from_millis(16)).is_empty());
    }

    #[test]
    fn a_short_drop_is_held_and_the_pad_comes_back_to_its_place() {
        let t = Instant::now();
        let mut s = PadSlots::default();
        s.update(&c(&[(0, "a"), (1, "b")]), t);
        let t1 = t + Duration::from_secs(1);
        s.update(&c(&[(0, "a")]), t1);
        assert_eq!(s.held(t1), [1]);
        // Another pad connecting meanwhile doesn't take the held place.
        s.update(&c(&[(0, "a"), (2, "c")]), t1);
        assert_eq!(s.place_of(2), Some(2));
        // The pad comes back (with a new id): its own place again.
        let t2 = t + Duration::from_secs(3);
        s.update(&c(&[(0, "a"), (2, "c"), (3, "b")]), t2);
        assert_eq!(s.place_of(3), Some(1));
        assert!(s.held(t2).is_empty());
    }

    #[test]
    fn a_long_gone_pad_lets_a_new_one_have_its_place() {
        let t = Instant::now();
        let mut s = PadSlots::default();
        s.update(&c(&[(0, "a"), (1, "b")]), t);
        s.update(&c(&[(0, "a")]), t);
        let later = t + GRACE + Duration::from_secs(1);
        assert!(s.held(later).is_empty());
        s.update(&c(&[(0, "a"), (5, "c")]), later);
        assert_eq!(s.place_of(5), Some(1));
        // b coming back now gets a new place.
        s.update(&c(&[(0, "a"), (5, "c"), (6, "b")]), later);
        assert_eq!(s.place_of(6), Some(2));
    }

    #[test]
    fn steam_hides_the_real_pads_it_turned_virtual() {
        let ignore = parse_ignore_list("0x045e/0x028e,0x057E/0x2009, 0x054c/0x0ce6");
        assert_eq!(ignore, [(0x045e, 0x028e), (0x057e, 0x2009), (0x054c, 0x0ce6)]);
        assert!(hidden_by_steam(Some(0x057e), Some(0x2009), true, &ignore));
        assert!(!hidden_by_steam(Some(0x057e), Some(0x2009), false, &ignore));
        assert!(!hidden_by_steam(Some(0x28de), Some(0x11ff), true, &[(0x28de, 0x11ff)]));
        assert!(!hidden_by_steam(Some(0x046d), Some(0xc21d), true, &ignore));
    }

    #[test]
    fn reads_steams_slot_names() {
        let text = "[slot 0]\nVID=0x28de\nPID=0x1205\ntype=steamdeck\nname=Steam Deck\nhandle=1\n\n[slot 1]\r\nname=Xbox Wireless Controller\r\nVID=0x045e\r\nPID=0x0b13\r\n";
        let slot = |slot, name: &str, vendor, product| SteamSlot { slot, name: name.into(), vendor, product };
        assert_eq!(parse_steam_info(text), [slot(0, "Steam Deck", 0x28de, 0x1205), slot(1, "Xbox Wireless Controller", 0x045e, 0x0b13)]);
    }

    #[test]
    fn equal_names_get_numbers() {
        let l = distinct_labels(&[(0, "Steam Virtual Gamepad".into()), (1, "Steam Virtual Gamepad".into()), (2, "Xbox".into())]);
        assert_eq!(l, ["Steam Virtual Gamepad 1", "Steam Virtual Gamepad 2", "Xbox"]);
    }
}
