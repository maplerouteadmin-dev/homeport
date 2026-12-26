//! The whole 32-bit recompile (as `crate::recompile_set_with` for AArch64):
//! load, analyze, emit, and the same report and side files, so `swrc
//! recomp` writes the usual output folder for a 32-bit program.

use super::{analyze, emit, image};
use crate::{Config, Layout, Output, Progress, Report, Result};
use std::collections::BTreeMap;

/// Where Horizon maps a 32-bit program's code (both 32-bit address-space
/// types).
pub const LOAD_BASE_32: u32 = 0x20_0000;

/// `swrc_modules.json`'s `kind` for a 32-bit program, so a runtime that
/// can't run one says so instead of starting it as AArch64.
pub const KIND_32: &str = "nso32";

pub fn recompile_set_with(inputs: &[(String, &[u8])], cfg: &Config, progress: Progress) -> Result<Output> {
    progress("load", 0, inputs.len() as u64);
    let base = cfg.load_base.map(|b| b as u32).unwrap_or(LOAD_BASE_32);
    let img = image::load_set(inputs, base)?;
    progress("load", inputs.len() as u64, inputs.len() as u64);
    let prog = analyze::analyze(&img, cfg);
    progress("analyze", prog.functions.len() as u64, prog.functions.len() as u64);
    if let Some(d) = &cfg.stream_dir {
        std::fs::create_dir_all(d)?;
    }
    let (mut files, streamed) = emit::generate(&prog, &img, cfg.file_insn_budget.unwrap_or(20_000), cfg.stream_dir.as_deref())?;
    progress("emit", prog.functions.len() as u64, prog.functions.len() as u64);
    let hle: BTreeMap<String, String> = crate::analyze::hle_addresses(&img, cfg)
        .into_iter()
        .chain(crate::analyze::hle_try_addresses(&img, cfg))
        .map(|(a, n)| (format!("0x{a:x}"), n))
        .collect();
    files.push(crate::emit::OutFile { path: "swrc_hle.json".into(), contents: serde_json::to_vec_pretty(&hle).expect("hle list serialises") });
    let mut syms: Vec<(u64, &String)> = img.exports.iter().map(|(n, a)| (*a, n)).collect();
    syms.sort();
    let text: String = syms.iter().map(|(a, n)| format!("{a:x} {n}\n")).collect();
    files.push(crate::emit::OutFile { path: "swrc_symbols.txt".into(), contents: text.into_bytes() });
    let layout = Layout { kind: KIND_32.into(), modules: img.modules.clone() };
    files.push(crate::emit::OutFile {
        path: "swrc_modules.json".into(),
        contents: serde_json::to_vec_pretty(&layout).expect("layout serialises"),
    });
    let by_class: BTreeMap<String, usize> = prog.unimpl_counts().into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    let insns = prog.instruction_count();
    let unimpl: usize = by_class.values().sum();
    let hex = |v: u64| format!("0x{v:x}");
    let report = Report {
        load_base: hex(img.base),
        entry: hex(img.entry),
        text: [hex(img.text.0), hex(img.text.1)],
        functions: prog.functions.len(),
        instructions: insns,
        unimplemented_total: unimpl,
        supported_percent: if insns == 0 { 100.0 } else { ((insns - unimpl) as f64 * 10000.0 / insns as f64).floor() / 100.0 },
        unimplemented_by_class: by_class,
        unresolved_indirect_jumps: prog.unresolved_indirect_jumps.iter().map(|a| hex(*a)).collect(),
        suspect_jump_tables: Vec::new(),
        symbols: img.symbols.len(),
        landing_pads: img.landing_pads.len(),
        relocs_applied: img.relocs_applied,
        relocs_unhandled: img.relocs_unhandled.clone(),
        imports: img.imports.clone(),
        modules: img.modules.clone(),
        files: files.iter().map(|f| f.path.clone()).collect(),
        // Code patches are 64-bit only for now.
        applied_patches: Vec::new(),
        code_patches: Vec::new(),
    };
    Ok(Output { report, files, streamed })
}
