//! Gives swrc-gui.exe Homeport's anchor icon (Explorer, the taskbar and
//! shortcuts show it): a Windows resource file made here from icon.rs and
//! handed to the MSVC linker, with no resource compiler needed.

include!("src/icon.rs");

fn main() {
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-changed=build.rs");
    // The git revision, for crash reports and the version shown.
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    let git = std::process::Command::new("git")
        .args(["describe", "--always", "--dirty", "--tags"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=SWRC_GIT={git}");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os != "windows" || env != "msvc" {
        return;
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("homeport.res");
    std::fs::write(&out, icon_res(&[16, 24, 32, 48, 64, 128, 256])).unwrap();
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// One icon image as a 32-bit DIB (bottom-up BGRA, then an empty AND mask).
fn dib(n: usize) -> Vec<u8> {
    let rgba = anchor_rgba(n);
    let mask_row = n.div_ceil(32) * 4;
    let mut b = Vec::new();
    for v in [40u32, n as u32, 2 * n as u32] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&32u16.to_le_bytes());
    for v in [0u32, (n * n * 4 + mask_row * n) as u32, 0, 0, 0, 0] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    for y in (0..n).rev() {
        for x in 0..n {
            let i = (y * n + x) * 4;
            b.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    b.resize(b.len() + mask_row * n, 0);
    b
}

/// A resource entry: header (numeric type and name), data, padding.
fn entry(out: &mut Vec<u8>, kind: u16, id: u16, flags: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // data version
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&0x0409u16.to_le_bytes()); // US English
    out.extend_from_slice(&0u32.to_le_bytes()); // version
    out.extend_from_slice(&0u32.to_le_bytes()); // characteristics
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn icon_res(sizes: &[usize]) -> Vec<u8> {
    let mut out = Vec::new();
    // The empty first entry every .res file starts with.
    entry(&mut out, 0, 0, 0, &[]);
    let mut group = Vec::new();
    group.extend_from_slice(&[0, 0, 1, 0]);
    group.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    for (i, &n) in sizes.iter().enumerate() {
        let data = dib(n);
        let id = i as u16 + 1;
        entry(&mut out, 3, id, 0x1010, &data); // RT_ICON
        let side = if n >= 256 { 0 } else { n as u8 };
        group.extend_from_slice(&[side, side, 0, 0]);
        group.extend_from_slice(&1u16.to_le_bytes());
        group.extend_from_slice(&32u16.to_le_bytes());
        group.extend_from_slice(&(data.len() as u32).to_le_bytes());
        group.extend_from_slice(&id.to_le_bytes());
    }
    entry(&mut out, 14, 1, 0x1030, &group); // RT_GROUP_ICON, the app icon
    out
}
