//! The controller applet ("Connect controllers"): a game asking for players
//! (Animal Crossing's party play) waits while each player presses a button
//! on their controller in the window; the order they join in is the player
//! order. Headless runs (and SWRC_PLAYERS) answer at once with the players
//! connected.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// What the game asks for (ControllerSupportArg).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub min: u8,
    pub max: u8,
    /// One player, choosing their controller.
    pub single: bool,
}

impl Default for Request {
    fn default() -> Self {
        Request { min: 1, max: 4, single: false }
    }
}

/// Gets the number of players who joined, or None if player 1 cancelled.
type Reply = Box<dyn FnOnce(Option<u8>) + Send>;

static PENDING: Mutex<Option<(Request, Reply)>> = Mutex::new(None);
/// Counts requests, so the window starts each one fresh.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// Asks the players in the window; Err gives `reply` back when there is no
/// window to ask in (or a test fakes players with SWRC_PLAYERS).
pub fn ask(req: Request, reply: Reply) -> Result<(), Reply> {
    if !crate::swkbd::window_open() || crate::envs::var("SWRC_PLAYERS").is_some() {
        return Err(reply);
    }
    let old = PENDING.lock().unwrap_or_else(|e| e.into_inner()).replace((req, reply));
    ASKED.fetch_add(1, Ordering::SeqCst);
    if let Some((_, old)) = old {
        old(None);
    }
    Ok(())
}

/// The open request and its number.
pub fn current() -> Option<(u64, Request)> {
    let p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    p.as_ref().map(|(r, _)| (ASKED.load(Ordering::SeqCst), *r))
}

/// Answers the open request.
pub fn answer(players: Option<u8>) {
    let p = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some((_, reply)) = p {
        reply(players);
    }
}

/// Reads ControllerSupportArgPrivate (0x14 bytes: its size, the argument's
/// size, two flags, mode, caller, style set, hold type) and the
/// ControllerSupportArg after it (s8 min, s8 max, ..., enableSingleMode at
/// 5). None if `private` isn't one or the mode isn't "show controller
/// support" (strap guide, firmware update, remapping: nothing to ask).
pub fn parse(private: &[u8], arg: &[u8]) -> Option<Request> {
    let u32_at = |b: &[u8], o: usize| b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()));
    if u32_at(private, 0)? != 0x14 || *private.get(0xA)? != 0 {
        return None;
    }
    let (min, max) = (arg.first().copied()? as i8, arg.get(1).copied()? as i8);
    let max = max.clamp(1, crate::input::MAX_PLAYERS as i8) as u8;
    Some(Request {
        min: (min.max(1) as u8).min(max),
        max,
        single: arg.get(5).copied().unwrap_or(0) != 0,
    })
}

/// ControllerSupportResultInfo: s8 player count, 3 pad bytes, u32 selected
/// npad id; then the result (0 OK, 2 cancelled).
pub fn result(players: Option<u8>, selected_id: u32) -> Vec<u8> {
    let mut out = vec![0u8; 0xC];
    match players {
        Some(n) => {
            out[0] = n;
            out[4..8].copy_from_slice(&selected_id.to_le_bytes());
        }
        None => out[8] = 2,
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_request_and_answers() {
        let mut private = vec![0u8; 0x14];
        private[0] = 0x14;
        private[4..8].copy_from_slice(&0x21Cu32.to_le_bytes());
        let mut arg = vec![0u8; 0x21C];
        arg[0] = 2;
        arg[1] = 4;
        assert_eq!(parse(&private, &arg), Some(Request { min: 2, max: 4, single: false }));
        arg[5] = 1;
        assert!(parse(&private, &arg).unwrap().single);
        // Strap guide: nothing to ask.
        private[0xA] = 1;
        assert_eq!(parse(&private, &arg), None);
        assert_eq!(result(Some(3), 0), vec![3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(result(None, 0)[8], 2);
    }
}
