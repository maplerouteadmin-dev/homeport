//! Static recompiler: AArch64 Switch executables (NRO, NSO, or the ELF written
//! by `swrc extract`) to portable C operating on an explicit CPU context.

pub mod a32;
pub mod analyze;
pub mod compile;
pub mod config;
pub mod eh;
pub mod fastcc;
pub mod emit;
pub mod hooks;
pub mod image;
pub mod incremental;
pub mod jumptable;
pub mod lift;
pub mod oldsched;
pub mod patch;
pub mod portcc;
pub mod remote;
pub mod source_check;
pub mod tidy;

use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;

pub use config::Config;

/// Progress reports: (phase, done, total). `total` is 0 when unknown.
/// Phases: "load", "analyze", "emit", "write", "compiler.setup",
/// "compile", "link".
pub type Progress<'a> = &'a mut dyn FnMut(&str, u64, u64);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Format(#[from] swrc_formats::Error),
    #[error("invalid image: {0}")]
    Image(String),
    #[error("C build failed: {0}")]
    Compile(String),
    #[error("invalid code patch: {0}")]
    Patch(String),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Serialize)]
pub struct Report {
    pub load_base: String,
    pub entry: String,
    pub text: [String; 2],
    pub functions: usize,
    pub instructions: usize,
    pub unimplemented_total: usize,
    pub supported_percent: f64,
    pub unimplemented_by_class: BTreeMap<String, usize>,
    pub unresolved_indirect_jumps: Vec<String>,
    /// The unresolved jumps that still look like a switch (a table the
    /// analysis missed): each stops the game the first time it is taken.
    pub suspect_jump_tables: Vec<String>,
    pub symbols: usize,
    /// C++ exception landing pads found in the exception tables.
    pub landing_pads: usize,
    pub relocs_applied: usize,
    pub relocs_unhandled: BTreeMap<u32, usize>,
    pub imports: Vec<image::Import>,
    pub modules: Vec<image::ModuleLayout>,
    pub files: Vec<String>,
    /// User-supplied IPS/pchtxt files whose build ID matched an NSO.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_patches: Vec<patch::AppliedPatch>,
    /// Every IPS/pchtxt file given (`--patches`), applied or not.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub code_patches: Vec<patch::GivenPatch>,
}

/// `swrc_modules.json`: how `swrc run` maps and starts the image.
#[derive(Debug, Serialize, serde::Deserialize)]
pub struct Layout {
    /// "nro" (homebrew loader ABI) or "nso" (started like a Horizon process).
    pub kind: String,
    pub modules: Vec<image::ModuleLayout>,
}

pub struct Output {
    pub report: Report,
    pub files: Vec<emit::OutFile>,
    /// Generated files already written (Config::stream_dir): name, size.
    pub streamed: Vec<(String, u64)>,
}

/// Recompiles an executable image in memory, returning generated files and a report.
pub fn recompile(bytes: &[u8], cfg: &Config) -> Result<Output> {
    recompile_set(&[("main".to_string(), bytes)], cfg)
}

/// Recompiles one program made of several modules (in load order; for a
/// retail title rtld, main, subsdk0-9, sdk) into one image.
pub fn recompile_set(inputs: &[(String, &[u8])], cfg: &Config) -> Result<Output> {
    recompile_set_with(inputs, cfg, &mut |_, _, _| {})
}

/// [`recompile_set`] reporting progress.
pub fn recompile_set_with(inputs: &[(String, &[u8])], cfg: &Config, progress: Progress) -> Result<Output> {
    recompile_set_with_patches(inputs, cfg, &[], progress)
}

/// [`recompile_set_with`] with code patches applied before analysis.
pub fn recompile_set_with_patches(inputs: &[(String, &[u8])], cfg: &Config, patches: &[patch::Patch], progress: Progress) -> Result<Output> {
    progress("load", 0, inputs.len() as u64);
    let (mut img, applied_patches) = image::load_set_patched(inputs, cfg.load_base(), patches)?;
    // Game-specific instruction patches (hooks.rs), before analysis.
    let patched = hooks::patch(inputs, &mut img);
    if patched > 0 {
        eprintln!("swrc-recomp: applied {patched} instruction patches for this build");
    }
    progress("load", inputs.len() as u64, inputs.len() as u64);
    let mut prog = analyze::analyze_with(&img, cfg, progress);
    // Game-specific hook sites (hooks.rs).
    let (hook_sites, mismatched) = hooks::sites(inputs, &img);
    for (a, w) in &mismatched {
        eprintln!("swrc-recomp: hook site 0x{a:x} holds 0x{w:08x}, not the instruction expected; this build gets no hooks");
    }
    prog.small = cfg.small.iter().copied().collect();
    prog.plain = cfg.plain.iter().copied().collect();
    prog.hooks = hook_sites.iter().filter(|(_, n)| !n.starts_with("data:")).map(|(a, _)| *a).collect();
    if let Some(d) = &cfg.stream_dir {
        std::fs::create_dir_all(d)?;
    }
    let (mut files, streamed) = emit::generate_streamed(&prog, &img, cfg.file_insn_budget.unwrap_or(20_000), progress, cfg.stream_dir.as_deref(), &cfg.light_modules)?;
    let nro = inputs.len() == 1 && inputs[0].1.get(0x10..0x14) == Some(b"NRO0");
    // Homebrew reads its embedded assets (icon, NACP, RomFS) from its own NRO.
    if nro {
        files.push(emit::OutFile {
            path: "program.nro".into(),
            contents: inputs[0].1.to_vec(),
        });
    }
    // Functions the runtime replaces or may handle (hle_try): address -> symbol name.
    let hle: BTreeMap<String, String> = analyze::hle_addresses(&img, cfg)
        .into_iter()
        .chain(analyze::hle_try_addresses(&img, cfg))
        .chain(hook_sites)
        .map(|(a, n)| (format!("0x{a:x}"), n))
        .collect();
    files.push(emit::OutFile {
        path: "swrc_hle.json".into(),
        contents: serde_json::to_vec_pretty(&hle).expect("hle list serialises"),
    });
    // Exported symbols ("address name" lines, sorted) for diagnostics.
    let mut syms: Vec<(u64, &String)> = img.exports.iter().map(|(n, a)| (*a, n)).collect();
    syms.sort();
    let text: String = syms
        .iter()
        .map(|(a, n)| {
            format!(
                "{a:x} {n}
"
            )
        })
        .collect();
    files.push(emit::OutFile {
        path: "swrc_symbols.txt".into(),
        contents: text.into_bytes(),
    });
    let layout = Layout {
        kind: if nro { "nro" } else { "nso" }.into(),
        modules: img.modules.clone(),
    };
    files.push(emit::OutFile {
        path: "swrc_modules.json".into(),
        contents: serde_json::to_vec_pretty(&layout).expect("layout serialises"),
    });
    let mut by_class: BTreeMap<String, usize> = BTreeMap::new();
    let mut insns = 0;
    let mut unimpl = 0;
    for f in prog.functions.values() {
        for (&a, l) in &f.insns {
            insns += 1;
            if l.unsupported {
                unimpl += 1;
                // Analysis keeps no class (see analyze::Insn): lifted again.
                let c = lift::lift(l.word, a).unimpl.unwrap_or("unknown");
                *by_class.entry(c.to_string()).or_default() += 1;
            }
        }
    }
    let hex = |v: u64| format!("0x{v:x}");
    let report = Report {
        load_base: hex(img.base),
        entry: hex(img.entry),
        text: [hex(img.text.0), hex(img.text.1)],
        functions: prog.functions.len(),
        instructions: insns,
        unimplemented_total: unimpl,
        supported_percent: if insns == 0 {
            100.0
        } else {
            // Rounded down, so anything unsupported never shows as 100%.
            ((insns - unimpl) as f64 * 10000.0 / insns as f64).floor() / 100.0
        },
        unimplemented_by_class: by_class,
        unresolved_indirect_jumps: prog.unresolved_indirect_jumps.iter().map(|a| hex(*a)).collect(),
        suspect_jump_tables: prog
            .unresolved_indirect_jumps
            .iter()
            .filter(|a| jumptable::looks_like_table(&img, **a))
            .map(|a| hex(*a))
            .collect(),
        symbols: img.symbols.len(),
        landing_pads: img.landing_pads.len(),
        relocs_applied: img.relocs_applied,
        relocs_unhandled: img.relocs_unhandled.clone(),
        imports: img.imports.clone(),
        modules: img.modules.clone(),
        files: files.iter().map(|f| f.path.clone()).collect(),
        code_patches: patches
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mine = || applied_patches.iter().filter(move |a| a.patch == i);
                patch::GivenPatch {
                    applied: mine().any(|a| a.left_out.is_none()),
                    left_out: mine().find_map(|a| a.left_out.clone()),
                    file: p.file.display().to_string(),
                    sha256: p.sha256.clone(),
                    build_id: p.build_id_hex(),
                }
            })
            .collect(),
        applied_patches,
    };
    Ok(Output { report, files, streamed })
}

/// Module names of an ExeFS in Horizon's load order.
pub const EXEFS_ORDER: [&str; 13] = [
    "rtld", "main", "subsdk0", "subsdk1", "subsdk2", "subsdk3", "subsdk4", "subsdk5", "subsdk6", "subsdk7", "subsdk8", "subsdk9", "sdk",
];

/// Reads the NSO modules of an ExeFS folder (as written by `swrc extract`:
/// `main.nso`, ...; bare `main` files are accepted too) in load order.
pub fn read_exefs(dir: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    let mut out = Vec::new();
    for name in EXEFS_ORDER {
        for file in [format!("{name}.nso"), name.to_string()] {
            let path = dir.join(&file);
            if path.is_file() {
                let bytes = std::fs::read(&path)?;
                if bytes.get(..4) == Some(b"NSO0") {
                    out.push((name.to_string(), bytes));
                    break;
                }
            }
        }
    }
    if out.is_empty() {
        return Err(Error::Image(format!("{} holds no ExeFS modules (main.nso, ...)", dir.display())));
    }
    Ok(out)
}

/// Writes generated sources and `recomp_report.json` into `dir`.
pub fn write_output(out: &Output, dir: &Path) -> Result<()> {
    write_output_with(out, dir, &mut |_, _, _| {})
}

/// [`write_output`] reporting progress by bytes written.
pub fn write_output_with(out: &Output, dir: &Path, progress: Progress) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let total: u64 = out.files.iter().map(|f| f.contents.len() as u64).sum();
    let mut done = 0;
    for f in &out.files {
        let path = dir.join(&f.path);
        emit::write_if_changed(&path, &f.contents)?;
        done += f.contents.len() as u64;
        progress("write", done, total);
    }
    // Generated files from an earlier run that this one no longer produces.
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            // An object too (kept after Prepare for the next, quicker one,
            // without its C): one whose C this run doesn't write.
            let Some(stem) = name.strip_suffix(".c").or_else(|| name.strip_suffix(".obj")).or_else(|| name.strip_suffix(".o")) else { continue };
            let c = format!("{stem}.c");
            if name.starts_with("swrc_funcs_") && !out.files.iter().any(|f| f.path == c) && !out.streamed.iter().any(|(p, _)| *p == c) {
                let _ = std::fs::remove_file(e.path().with_file_name(&c));
                let _ = std::fs::remove_file(e.path().with_file_name(format!("{stem}.obj")));
                let _ = std::fs::remove_file(e.path().with_file_name(format!("{stem}.o")));
            }
        }
    }
    let json = serde_json::to_vec_pretty(&out.report).expect("report serialises");
    std::fs::write(dir.join("recomp_report.json"), json)?;
    Ok(())
}
