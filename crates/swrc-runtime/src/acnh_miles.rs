//! Animal Crossing: New Horizons 3.0.3: free Nook Miles Tickets, an option
//! in F1 > Game (off unless turned on).
//!
//! The Nook Stop's event flow ends a purchase with the action
//! EventFlowActionSonkatsuBuyDone (its name's MurmurHash3 is in the action
//! table). Its run method (0x8ce7710 in 3.0.3 at the usual load address)
//! looks the price up for the item on its stack (`price(item)`, the item
//! id at sp+0x10), and if the price isn't 0 hands it to the function that
//! takes Nook Miles from the player (`spend(player, price)`, which subtracts
//! from the encrypted balance and stops at 0). The recompiler hooks the
//! instruction between the two (swrc-recomp hooks.rs, `mov w1, w0`): with
//! the option on and the item a Nook Miles Ticket, the price becomes 0, so
//! nothing is taken; the ticket is given as usual.

use crate::hle::{GuestCall, Hle};
use crate::options::GameOption;

/// The site's name (hooks.rs).
const SITE: &str = "acnh:nook_stop_price";

/// The Nook Miles Ticket's item id.
const TICKET: u32 = 0x16db;

pub static FREE_TICKETS: GameOption = GameOption::new(
    "acnh_free_nook_miles_tickets",
    "Free Nook Miles Tickets",
    "Free Nook Miles Tickets: the Nook Stop gives tickets without taking Nook Miles. Other things there still cost miles.",
);

fn price_ready(c: &mut GuestCall) {
    c.decline(); // the purchase goes on either way
    if !FREE_TICKETS.on() || c.cpu.x[0] == 0 {
        return;
    }
    let item = c.r32(c.cpu.x[31] + 0x10) & 0xffff;
    if item == TICKET {
        static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 8 {
            eprintln!("[acnh] Nook Miles Ticket: free (was {} miles)", c.cpu.x[0] as u32);
        }
        c.cpu.x[0] = 0;
    }
}

pub fn install(h: &mut Hle) {
    h.register_guest(SITE, price_ready);
}

/// After the program's hook list is read: the option is offered only where
/// the site is hooked (Animal Crossing 3.0.3, prepared with this build).
pub fn hooks_loaded<'a>(mut names: impl Iterator<Item = &'a String>) {
    if names.any(|n| n == SITE) {
        crate::options::offer(&FREE_TICKETS);
    }
}
