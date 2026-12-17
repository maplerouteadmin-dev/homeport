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
//! inline = [[0x8002000, 0x8003000]] # code only entered through its own
//!                              # function's branches: no weak starts there
//!
//! split_pads = [[0x8004000, 0x8005000]] # share the code behind C++ landing pads
//! end_at_starts = true         # a call followed by another function's start doesn't return
//! small = [0x8006000]          # compile these functions for size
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
    /// Functions (by start address) clang compiles for size: long vector
    /// maths it doesn't get through at full optimisation.
    pub small: Vec<u64>,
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
