#![forbid(unsafe_code)]

pub mod bktr;
pub mod compressed;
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

pub(crate) fn invalid(format: &'static str, message: impl Into<String>) -> Error {
    Error::Invalid {
        format,
        message: message.into(),
    }
}

pub(crate) fn checked_add(a: u64, b: u64, format: &'static str) -> Result<u64> {
    a.checked_add(b).ok_or_else(|| invalid(format, "offset overflow"))
}
