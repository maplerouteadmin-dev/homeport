//! Compiles the vendored libvpx decoders (third_party/libvpx, its C files as
//! listed in gen/csrc.txt plus, on x86-64, the SIMD files in
//! gen/csrc_x86_64.txt) and the shim (src/shim.c, src/simd_check.c) into
//! static libraries.
//!
//! The SIMD files are intrinsics C (no assembler); each is compiled with the
//! instruction set its name ends in (`_ssse3.c` with -mssse3, `_avx2.c` with
//! -mavx2 or /arch:AVX2), in a library of its own since the `cc` crate's flags
//! are per build. libvpx picks among them at run time (CONFIG_RUNTIME_CPU_DETECT
//! in gen/vpx_config.h).

use std::path::{Path, PathBuf};

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../third_party/libvpx");
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if arch != "x86_64" {
        // gen/ (vpx_config.h, the *_rtcd.h) is configured for x86-64; see
        // third_party/libvpx/README.homeport.md for regenerating it.
        panic!("swrc-vpx: third_party/libvpx/gen is configured for x86-64, not {arch}");
    }
    let base = common(&root);
    let msvc = base.get_compiler().is_like_msvc();

    // The portable C files and the shim.
    let mut b = base.clone();
    for f in list(&root.join("gen/csrc.txt")) {
        // vpx_config.c is configure output (in gen/), the rest are sources.
        let p = if f.contains('/') { root.join(&f) } else { root.join("gen").join(&f) };
        b.file(p);
    }
    b.file("src/shim.c").file("src/simd_check.c");
    b.compile("swrc_vpx");

    // The SIMD files, grouped by the instruction set they need.
    let mut groups: Vec<(&str, Vec<PathBuf>)> = vec![("sse2", vec![]), ("ssse3", vec![]), ("avx2", vec![])];
    for f in list(&root.join("gen/csrc_x86_64.txt")) {
        let set = groups
            .iter_mut()
            .find(|(set, _)| f.ends_with(&format!("_{set}.c")))
            .unwrap_or_else(|| panic!("swrc-vpx: {f}: which instruction set? name it _sse2.c, _ssse3.c or _avx2.c"));
        set.1.push(root.join(&f));
    }
    for (set, files) in groups {
        if files.is_empty() {
            continue;
        }
        let mut b = base.clone();
        b.files(files);
        match (set, msvc) {
            // SSE2 is x86-64's baseline; MSVC takes SSSE3 intrinsics without a flag.
            ("sse2", _) | ("ssse3", true) => {}
            ("ssse3", false) => {
                b.flag("-mssse3");
            }
            ("avx2", true) => {
                b.flag("/arch:AVX2");
            }
            ("avx2", false) => {
                b.flag("-mavx2");
            }
            _ => unreachable!(),
        }
        b.compile(&format!("swrc_vpx_{set}"));
    }

    println!("cargo:rerun-if-changed=src/shim.c");
    println!("cargo:rerun-if-changed=src/simd_check.c");
    println!("cargo:rerun-if-changed=../../third_party/libvpx/gen");
    println!("cargo:rerun-if-changed=../../third_party/libvpx/homeport");
    if !msvc {
        println!("cargo:rustc-link-lib=pthread");
    }
}

/// The compiler settings every libvpx file gets.
fn common(root: &Path) -> cc::Build {
    let mut b = cc::Build::new();
    b.include(root).include(root.join("gen")).opt_level(2).warnings(false);
    // libvpx's own build defines NDEBUG (no assertion checks).
    b.define("NDEBUG", None);
    if b.get_compiler().is_like_msvc() {
        // C11 for libvpx's declarations; quiet MSVC's secure-CRT warnings.
        b.flag("/std:c11").define("_CRT_SECURE_NO_WARNINGS", None);
    } else {
        b.flag("-std=gnu99");
    }
    b
}

/// The non-empty lines of a source list.
fn list(p: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    text.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
}
