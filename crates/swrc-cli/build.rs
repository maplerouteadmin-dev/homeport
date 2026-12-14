//! Puts the git revision into the binary (`SWRC_GIT`), so every log and
//! crash report says which build it came from.

fn main() {
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-changed=../../.git/refs/heads");
    let git = std::process::Command::new("git")
        .args(["describe", "--always", "--dirty", "--tags"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=SWRC_GIT={git}");
    // The guest's main thread runs on the process's main thread, and
    // recompiled frames are bigger than the guest's: 1 MB (the default)
    // overflowed in Pokemon Scarlet/Violet's start-up. Reserved only;
    // pages are committed as used.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:0x4000000");
    }
}
