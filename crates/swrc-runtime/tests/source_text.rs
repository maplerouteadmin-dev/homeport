//! Source files must be plain text: a raw NUL byte makes grep treat the whole
//! file as binary and hide every hit in it (host.rs once did), and a file of
//! zeros is how damaged files on a full or failing drive look. Write `\0` in
//! byte strings instead.

use std::path::{Path, PathBuf};

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name();
        let name = name.to_string_lossy();
        if p.is_dir() {
            if name == "target" || name.starts_with('.') || name == "node_modules" {
                continue;
            }
            walk(&p, out);
        } else if matches!(p.extension().and_then(|x| x.to_str()), Some("rs" | "toml" | "c" | "h" | "cs" | "py" | "sh" | "ps1")) {
            out.push(p);
        }
    }
}

#[test]
fn no_source_file_holds_a_nul_byte() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
    let mut files = Vec::new();
    walk(&crates, &mut files);
    let tools = crates.parent().unwrap().join("tools");
    walk(&tools, &mut files);
    assert!(files.len() > 50, "found only {} source files under {}", files.len(), crates.display());
    let bad: Vec<String> = files
        .iter()
        .filter_map(|p| {
            let b = std::fs::read(p).ok()?;
            let n = b.iter().filter(|&&c| c == 0).count();
            (n > 0).then(|| format!("{} ({n} NUL bytes)", p.display()))
        })
        .collect();
    assert!(bad.is_empty(), "source files with raw NUL bytes (write \\0 instead):\n{}", bad.join("\n"));
}
