#![forbid(unsafe_code)]

pub mod bktr;
pub mod compressed;
pub mod acnh;
pub mod amiibo;
pub mod arc;
pub mod elf;
pub mod keys;
pub mod nca;
pub mod nro;
pub mod nso;
pub mod packed_nro;
pub mod pfs0;
pub mod romfs;
pub mod romfs_layer;
pub mod ticket;
pub mod xci;
pub mod zstd;

use std::io;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("invalid {format}: {message}")]
    Invalid { format: &'static str, message: String },
    #[error("unsupported {0}")]
    Unsupported(String),
    #[error("missing key `{0}`; dump it from your own console")]
    MissingKey(String),
    #[error("cryptographic operation failed: {0}")]
    Crypto(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Whether a name from a dump may become a file's or a folder's name: one
/// plain name, with nothing Windows gives another meaning (a drive or
/// stream's ':', a device's name, a dot or space at the end, which it
/// drops). The same everywhere, so a dump means the same on every system.
pub fn plain_name(name: &str) -> bool {
    let bad = |c: char| matches!(c, '/' | '\\' | ':') || c.is_control();
    // ("." and ".." end in a dot.)
    if name.is_empty() || name.ends_with(['.', ' ']) || name.contains(bad) {
        return false;
    }
    // A device's name is one with any extension too ("aux.txt").
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |s: &str| s.strip_prefix("COM").or(s.strip_prefix("LPT")).is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"));
    !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") && !numbered(&stem)
}

pub(crate) fn invalid(format: &'static str, message: impl Into<String>) -> Error {
    Error::Invalid {
        format,
        message: message.into(),
    }
}

pub(crate) fn checked_add(a: u64, b: u64, format: &'static str) -> Result<u64> {
    a.checked_add(b).ok_or_else(|| invalid(format, "offset overflow"))
}

#[cfg(test)]
mod tests {
    use super::plain_name;

    #[test]
    fn names_that_stay_inside_their_folder() {
        for ok in ["a", "main.npdm", ".hidden", "icon_AmericanEnglish.dat", "a b (1).bin", "ポケモン.arc", "console.txt", "com10", "com", "auxiliary", "null.bin", "x.con"] {
            assert!(plain_name(ok), "{ok}");
        }
        for bad in [
            "", ".", "..", "a/b", "a\\b", "C:", "C:x", "file:stream", "a.", "a ", "...", "a\n", "a\0", "con", "CON.txt", "Aux", "nul.tar.gz", "nul .txt", "prn", "COM1", "lpt9.bin", "COM²", "conin$",
        ] {
            assert!(!plain_name(bad), "{bad:?}");
        }
    }
}
