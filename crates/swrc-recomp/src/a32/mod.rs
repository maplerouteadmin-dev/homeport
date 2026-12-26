//! AArch32 (32-bit ARM) support, for the few Switch titles built as 32-bit
//! programs (Tokyo Mirage Sessions #FE Encore). Nothing here is used by the
//! AArch64 path: 64-bit games never reach this module.
//!
//! - `decode`: A32 (ARM-mode) instructions, VFP and Advanced SIMD (NEON),
//!   following the Arm Architecture Reference Manual for ARMv7-A/R (A5, A7)
//!   plus the ARMv8 AArch32 additions compilers emit (VSEL, VRINT, VCVTA..,
//!   VMAXNM, load-acquire/store-release).
//! - `lift`: A32 instructions to C (`runtime/swrc_a32.h` holds the helpers
//!   and the register mapping).
//!
//! - `image`: 32-bit modules (MOD0, ELF32 dynamic section, REL relocations).
//!
//! Thumb (T32) is not decoded: the surveyed titles contain none.

pub mod analyze;
pub mod decode;
pub mod ehabi;
pub mod emit;
pub mod image;
pub mod lift;
pub mod recomp;
pub mod switches;

/// C helpers for lifted A32 code (include after swrc_runtime.h).
pub const A32_H: &str = concat!(include_str!("../runtime/swrc_a32.h"), include_str!("../runtime/swrc_a32_neon.h"));
