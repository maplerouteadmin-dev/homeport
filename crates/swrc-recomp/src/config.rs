//! Per-program recompilation config (TOML).
//!
//! ```toml
//! load_base = 0x8000000        # guest address the module is loaded at
//! functions = [0x8001234]      # extra function starts
//! skip = [0x8005678]           # emit a call to swrc_stub() instead of the body
//! hle = ["nnMain"]             # the same for functions named by symbol (added to
//!                              # the built-in list, see HLE_DEFAULT)
//! hle_try = ["name"]           # the runtime is asked first; the body stays
//!                              # (see HLE_TRY_DEFAULT)
//! pointer_scan = true          # seed functions from code pointers in data
//! pointer_scan_relocated = true # ... only from slots relocations wrote
//! inline = [[0x8002000, 0x8003000]] # code only entered through its own
//!                              # function's branches: no weak starts there
//!
//! split_pads = [[0x8004000, 0x8005000]] # share the code behind C++ landing pads
//! end_at_starts = true         # a call followed by another function's start doesn't return
//! end_at_padded_starts = true  # the same across NOP padding, also for starts
//!                              # only known from code pointers in data
//! end_at_pointed = true        # end_at_starts also at a start known only from a code pointer in data
//! end_at_prologues = true      # nor one followed (past nop padding) by a frame push
//! scan_skips_relocs = true     # pointer_scan leaves out the relocation tables
//! noreturn = [0x8007000]       # calls to these never come back (no fall-through)
//! small = [0x8006000]          # compile these functions for size
//! setjmp = [0x8008000]         # setjmp without a symbol: its call sites can be resumed
//! setjmp_slots = [0x8f0]       # ... also `blr xN` after `ldr xN, [xM, #0x8f0]` (called through a pointer)
//! unused_modules = ["subsdk4"] # translate none of these modules' code (see Config)
//! plain = [0x8006100]          # compile these functions without optimisation
//!
//! [hle_at]                     # functions without a symbol replaced by the
//! my_switch = 0x8009000        # runtime, under a name of their own
//!
//! [[jump_tables]]
//! branch = 0x8002000           # address of the `br` instruction
//! targets = [0x8002010, 0x8002020]
//! ```

use serde::Deserialize;

pub const DEFAULT_LOAD_BASE: u64 = 0x800_0000;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub load_base: Option<u64>,
    pub functions: Vec<u64>,
    pub skip: Vec<u64>,
    /// Functions replaced by the runtime, by symbol name.
    pub hle: Vec<String>,
    /// Functions the runtime may handle call by call (the body stays).
    pub hle_try: Vec<String>,
    pub pointer_scan: Option<bool>,
    /// The pointer scan reads only the slots relocations wrote: in a
    /// position-independent module every real code pointer in data has a
    /// relocation, and other 8-byte values that happen to fall in the code
    /// (Pikmin 4: 1.1 million of them) are not functions.
    pub pointer_scan_relocated: bool,
    pub jump_tables: Vec<JumpTable>,
    /// Address ranges `[start, end)` of code entered only through the
    /// branches of the function holding it (an interpreter's computed-goto
    /// handlers). Code pointers in data or formed by `adr` that land there
    /// (the handler table, compact switch bases) don't start functions of
    /// their own: each such start was a whole copy of the interpreter.
    /// Strong starts (symbols, `bl` targets, `functions`) still do.
    pub inline: Vec<[u64; 2]>,
    /// Address ranges `[start, end)` whose C++ landing pads are lifted block
    /// by block, sharing the code they reach, as those of late modules are:
    /// for a huge function with many pads, each otherwise a copy of it.
    pub split_pads: Vec<[u64; 2]>,
    /// A function ends at a call right before another function's start (the
    /// call never returns: a throw or an abort). Otherwise the next function
    /// is lifted as part of this one, and the one after it: 100 small
    /// functions in a row, each ending so, became 75 MB of C.
    pub end_at_starts: bool,
    /// As `end_at_starts`, across the NOP padding (none to three `nop`s) up
    /// to a 16-byte aligned function start, also one only known as a seed
    /// (a code pointer in data: IL2CPP's method tables). IL2CPP functions
    /// end with a call to a throw helper, padded to the next function, which
    /// often nothing calls directly: each ran on into the next, and the one
    /// after it (Sports Story: 181 million instructions lifted from 12.6
    /// million, 15.6 GB of C). The code after the call still tail-calls the
    /// next function, so a call that returns after all runs on as before.
    pub end_at_padded_starts: bool,
    /// With `end_at_starts`: the starts a function ends at include those
    /// known only from code pointers in data. IL2CPP's methods are called
    /// through its tables of method pointers (no symbols, few `bl`s), and
    /// many end in a call that rethrows: 400 in a row were lifted each with
    /// all those after it (1 GB .c files in Final Fantasy XV Pocket Edition).
    /// A call that does return there just tail-calls the next function.
    pub end_at_pointed: bool,
    /// A function ends at a call followed, past any `nop` padding, by
    /// `stp x29, x30, [sp, #-n]!` (or, after padding, `sub sp, sp, #n`):
    /// the next function's frame push, which no function does in its middle.
    /// For starts known only from pointers in data, which `end_at_starts`
    /// doesn't see: Unity (IL2CPP) methods end in a call that throws and a
    /// `nop`, and each was lifted with every method after it (12 GB of C and
    /// still growing, Groove Coaster Future Performers).
    pub end_at_prologues: bool,
    /// `pointer_scan` leaves out the dynamic relocation tables. Their entries
    /// are offsets in the module, not pointers; in a main module over 128 MB
    /// the offsets of its data from 0x8000000 up read as code addresses.
    /// Theatrhythm Final Bar Line (148 MB): a start every 8 bytes over
    /// megabytes of code, each lifted with all the code after it (94 million
    /// instructions from 24 million, C files of 128 MB).
    pub scan_skips_relocs: bool,
    /// Functions that never return (they throw or abort): a call to one ends
    /// the straight line, as `b` does. Code after it is reached only through
    /// branches or as its own function (a landing pad, the next method).
    pub noreturn: std::collections::BTreeSet<u64>,
    /// The base address of a compact switch (`adr xB, base; ldrb ...; add xT,
    /// xB, ...; br xT`) doesn't start a function: each was a copy of the
    /// rest of the function around it.
    pub inline_switch_bases: bool,
    /// The code-pointer scan inside each function (an `adrp` and the `add`
    /// that completes it, some instructions later) no longer forgets the
    /// page when a SIMD/FP instruction in between writes the vector register
    /// of the same number (`adrp x7, ...; ldr q7, ...; add x7, x7, #off`).
    /// Dragon Ball FighterZ stored such a callback and stopped at its first
    /// call. Off: as games were built before it.
    pub vector_keeps_pages: bool,
    /// Look twice at compact switches whose table doesn't lead to the code
    /// right after them (jumptable::detect_compact).
    pub compact_switches: bool,
    /// A switch's table address is followed along the branches that lead to
    /// it, instead of only up the listing, where a set-up of the same
    /// register for another path may come first. Off: as games were built
    /// before it.
    pub follow_paths: bool,
    /// A switch's bounds check counts only on a register that still holds
    /// the index where it is compared: not an older value of the same
    /// register (FF XV Pocket Edition's 0x8573750: `cmp w8, #7; b.hi` above
    /// `lsr x8, x9, x8; ...; and x8, x8, #0x1f`, a 32-entry table read as 8).
    /// Off: as games were built before it.
    pub live_index: bool,
    /// Functions (by start address) clang compiles for size: long vector
    /// maths it doesn't get through at full optimisation.
    pub small: Vec<u64>,
    /// Functions (by start address) compiled without optimisation: giant
    /// straight-line code that runs once (Kirby's Return to Dream Land
    /// Deluxe's 415,000-instruction registration function: 37 MB of C that
    /// clang didn't get through in 15 minutes at -O2 nor at -O1, which held
    /// up the whole build for half an hour).
    pub plain: Vec<u64>,
    /// Functions that work as setjmp (save the registers and return twice)
    /// but have no symbol: the return address of each call to one is a place
    /// a later longjmp resumes its function (Super Mario 3D All-Stars'
    /// Sunshine: its emulator's own pair).
    pub setjmp: Vec<u64>,
    /// Offsets of a structure field holding a pointer to such a function:
    /// an indirect call through a register just loaded from one
    /// (`ldr xN, [xM, #off]; ...; blr xN`) can be resumed too.
    pub setjmp_slots: Vec<u64>,
    /// Functions without a symbol replaced by the runtime, by the name its
    /// handler is registered under (as `hle`, for an address).
    pub hle_at: std::collections::BTreeMap<String, u64>,
    /// Modules (as in the ExeFS: "subsdk0") whose code is compiled with
    /// lighter optimisation: it runs only while the game starts, and its
    /// size would make Prepare long (FireRed and LeafGreen: Nintendo's shader
    /// compiler is 18 MB of code beside the emulator's 1.4 MB).
    pub light_modules: Vec<String>,
    /// Modules (as in the ExeFS: "subsdk4") the program never runs once the
    /// runtime has taken over their entry points (`hle`): the console's
    /// graphics drivers and shader compiler of a title that draws through
    /// Vulkan (Super Mario Galaxy: 76 MB of its 92 MB of code). None of their
    /// code is translated. Their `hle` functions stay, and the functions the
    /// loader calls when a module starts and ends (DT_INIT, DT_FINI, the init
    /// and fini arrays) return at once; a call to anything else in them stops
    /// the game with the address, as a missing function does.
    pub unused_modules: Vec<String>,
    /// A V8 JavaScript engine linked into the program (see [`V8`]).
    pub v8: Option<V8>,
    /// Approximate number of instructions per generated .c file.
    pub file_insn_budget: Option<usize>,
    /// Where the generated C goes, when it is written as it is generated
    /// (not held in memory: Smash with its NROs is 7 GB of C).
    #[serde(skip)]
    pub stream_dir: Option<std::path::PathBuf>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JumpTable {
    pub branch: u64,
    pub targets: Vec<u64>,
}

/// V8's embedded builtins: machine code made by V8's own compiler when the
/// engine was built (the bytecode handlers of its interpreter, the entry and
/// exit stubs, most of the JavaScript library), in .text with a table of
/// offsets in .rodata. Consoles run V8 without its JIT, so this is all the
/// code there is. It needs three things ordinary code doesn't:
/// - starts from the table (no symbols, reached through computed addresses);
/// - real tail calls: each bytecode handler jumps to the next one, for as
///   long as the script runs;
/// - a throw: CEntry sets the stack pointer of the frame that catches and
///   jumps to its handler, dropping every frame between.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct V8 {
    /// The code (what `v8::internal::DefaultEmbeddedBlobCode` returns).
    pub code: u64,
    pub code_size: u64,
    /// The table: {u32 code offset, u32 code length, ...} every 16 bytes.
    pub table: u64,
    pub builtins: u64,
}

impl V8 {
    pub fn contains(&self, a: u64) -> bool {
        (self.code..self.code + self.code_size).contains(&a)
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }
    pub fn load_base(&self) -> u64 {
        self.load_base.unwrap_or(DEFAULT_LOAD_BASE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_example() {
        let c = Config::parse("load_base = 0x10000\nfunctions = [0x10010]\n[[jump_tables]]\nbranch = 0x10020\ntargets = [0x10030]\n").unwrap();
        assert_eq!(c.load_base(), 0x10000);
        assert_eq!(c.functions, vec![0x10010]);
        assert_eq!(c.jump_tables[0].targets, vec![0x10030]);
        assert!(Config::parse("bogus = 1").is_err());
        let c = Config::parse("inline = [[0x100, 0x200]]\n").unwrap();
        assert_eq!(c.inline, vec![[0x100, 0x200]]);
    }
}
