//! Pokémon Scarlet and Violet 4.0.0: plants missing or doubled in places.
//!
//! Plants are drawn in square cells, and each cell has a signal that says
//! "out of view" or "in view". Three handlers hang on it: one stores the
//! new state in the cell's entity, the others read that state from the
//! entity (not from the signal) and show or hide the cell's plants. The
//! signal calls them in the order they were connected, and worker threads
//! connect them while the area loads: a reader connected before the writer
//! reads the state from before the change every time, so its cell is shown
//! while it is out of view and missing once the player walks up to it.
//! With few cores free that was up to half of the cells.
//!
//! So a reader called by the signal first has the signal's writers run (the
//! title's own function, which stores the same state again when its turn
//! comes). The readers are only ever called through pointers, so they are
//! replaced in the module's function table: nothing is recompiled.
//!
//! SWRC_SV_PLANTS=0 turns it off; SWRC_SV_PLANTS=log prints each call
//! whose writer wasn't connected first.

use crate::cpu::Cpu;
use std::sync::OnceLock;

type GuestFn = unsafe extern "C" fn(*mut Cpu, *mut u8);

/// A module's function table entry (SwrcFnEntry).
#[repr(C)]
pub struct Entry {
    pub addr: u64,
    pub fn_ptr: usize,
}

const WRITER: u64 = 0xa963628;
const READERS: [(u64, GuestFn); 3] = [(0x8d66780, reader::<0>), (0x8c9dfac, reader::<1>), (0x8f59b30, reader::<2>)];
/// The signal's calls of its handlers (their return addresses).
const CALLS: [u64; 3] = [0x99c6440, 0x99c6574, 0x99c65bc];
/// The functions this relies on: (start, end, FNV-1a of their code). The
/// same in both games; any other version is left alone.
const CODE: [(u64, u64, u64); 5] = [
    (0x99c5e54, 0x99c664c, 0x8989aa346cdc237),
    (0xa963628, 0xa96371c, 0x86cf4a6728f5ebdc),
    (0x8d66780, 0x8d66980, 0xf091144f16767514),
    (0x8c9dfac, 0x8c9e238, 0xa4b522d1329a8713),
    (0x8f59b30, 0x8f59cf0, 0xe3a52dc02a6ec0b9),
];

struct Originals {
    writer: GuestFn,
    readers: [GuestFn; 3],
    log: bool,
}
static ORIGINALS: OnceLock<Originals> = OnceLock::new();

fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, x| (h ^ u64::from(*x)).wrapping_mul(0x100_0000_01b3))
}

fn is_the_build(image_base: u64, image: &[u8]) -> bool {
    CODE.iter().all(|&(from, to, hash)| {
        let at = |a: u64| a.checked_sub(image_base).map(|o| o as usize);
        let (Some(from), Some(to)) = (at(from), at(to)) else { return false };
        image.get(from..to).is_some_and(|b| fnv(b) == hash)
    })
}

/// Puts the wrapped readers into the module's function table.
pub fn install(table: &[Entry], image_base: u64, image: &[u8]) {
    let mode = crate::envs::var("SWRC_SV_PLANTS");
    if mode.as_deref() == Some("0") || !is_the_build(image_base, image) {
        return;
    }
    let find = |a: u64| table.binary_search_by_key(&a, |e| e.addr).ok().map(|i| &table[i]);
    let (Some(writer), [Some(a), Some(b), Some(c)]) = (find(WRITER), READERS.map(|r| find(r.0))) else { return };
    // Safety: the table's entries are recompiled functions of this type.
    let function = |e: &Entry| unsafe { std::mem::transmute::<usize, GuestFn>(e.fn_ptr) };
    let originals = Originals {
        writer: function(writer),
        readers: [function(a), function(b), function(c)],
        log: mode.as_deref() == Some("log"),
    };
    if ORIGINALS.set(originals).is_err() {
        return;
    }
    for (e, (_, with)) in [a, b, c].into_iter().zip(READERS) {
        if !replace(&raw const e.fn_ptr, with as usize) {
            eprintln!("swrc: Scarlet/Violet's plant cells stay as they are (the function table can't be written)");
            return;
        }
    }
}

/// Writes one word of the module's read-only data.
fn replace(at: *const usize, value: usize) -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
        let mut old = 0;
        if VirtualProtect(at as _, 8, PAGE_READWRITE, &mut old) == 0 {
            return false;
        }
        (at as *mut usize).write_volatile(value);
        VirtualProtect(at as _, 8, old, &mut old);
        true
    }
    #[cfg(unix)]
    unsafe {
        // Pages stay writable: what they were isn't known here (the table
        // holds relocations, so it is in memory of this process alone).
        let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
        let from = at as usize & !(page - 1);
        let len = at as usize + 8 - from;
        if libc::mprotect(from as _, len, libc::PROT_READ | libc::PROT_WRITE) != 0 {
            return false;
        }
        (at as *mut usize).write_volatile(value);
        true
    }
}

unsafe extern "C" fn reader<const I: usize>(c: *mut Cpu, m: *mut u8) {
    let Some(o) = ORIGINALS.get() else { return };
    unsafe {
        if CALLS.contains(&(*c).x[30]) {
            writers_first(o, c, m);
        }
        (o.readers[I])(c, m);
    }
}

/// Runs the writers on the signal that is calling a reader. Its lock is
/// held, so its list of handlers stays as it is.
///
/// Safety: called from the signal's loop, where x19 is the signal.
unsafe fn writers_first(o: &Originals, c: *mut Cpu, m: *mut u8) {
    unsafe {
        let read = |a: u64| (m.add(a as usize) as *const u64).read_volatile();
        let list = read((*c).x[19] + 0x1f8);
        if list == 0 {
            return;
        }
        // Handlers: 0x80 bytes each, the function first, its data at 0x20.
        let (first, count) = (read(list + 8), read(list + 0xb0).min(64));
        for i in 0..count {
            let h = first + 0x80 * i;
            if read(h) != WRITER {
                continue;
            }
            let saved = (*c).x;
            if o.log && i > 0 {
                eprintln!("[plants] frame {} signal {:x}: the writer is handler {}", crate::nvn::presents(), saved[19], i + 1);
            }
            (*c).x[0] = h + 0x20;
            (o.writer)(c, m);
            if (*c).halt != 0 || (*c).unwind != 0 {
                return;
            }
            (*c).x = saved;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_programs_are_left_alone() {
        assert_eq!(fnv(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert!(!is_the_build(0x800_0000, &[0; 64]));
        assert!(!is_the_build(0x1000_0000, &[0; 64]));
    }

    #[test]
    fn replaces_a_word() {
        let word = Box::new(1usize);
        assert!(replace(&raw const *word, 7));
        assert_eq!(unsafe { (&raw const *word).read_volatile() }, 7);
    }
}
