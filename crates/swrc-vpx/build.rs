//! Compiles the vendored libvpx decoders (third_party/libvpx, its C files as
//! listed in gen/csrc.txt) and the shim (src/shim.c) into one static library.

use std::path::PathBuf;

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../third_party/libvpx");
    let list = std::fs::read_to_string(root.join("gen/csrc.txt")).expect("third_party/libvpx/gen/csrc.txt");
    let mut b = cc::Build::new();
    b.include(&root).include(root.join("gen")).opt_level(2).warnings(false);
    // libvpx's own build defines NDEBUG (no assertion checks).
    b.define("NDEBUG", None);
    for f in list.lines().map(str::trim).filter(|l| !l.is_empty()) {
        // vpx_config.c is configure output (in gen/), the rest are sources.
        let p = if f.contains('/') { root.join(f) } else { root.join("gen").join(f) };
        b.file(p);
    }
    b.file("src/shim.c");
    let msvc = b.get_compiler().is_like_msvc();
    if msvc {
        // C11 for libvpx's declarations; quiet MSVC's secure-CRT warnings.
        b.flag("/std:c11").define("_CRT_SECURE_NO_WARNINGS", None);
    } else {
        b.flag("-std=gnu99");
    }
    b.compile("swrc_vpx");
    println!("cargo:rerun-if-changed=src/shim.c");
    println!("cargo:rerun-if-changed=../../third_party/libvpx/gen");
    if !msvc {
        println!("cargo:rustc-link-lib=pthread");
    }
}
