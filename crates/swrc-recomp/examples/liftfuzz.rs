//! Differential testing support: lifts instruction words to C and builds a
//! DLL of one test function per word (tools/fuzz_lift.py runs them against
//! a reference emulator).
//!
//! usage: cargo run --release -p swrc-recomp --example liftfuzz -- <words.txt> <out dir>
//!
//! words.txt holds one hex instruction word per line. Words that need memory,
//! change control flow or call the host are skipped. The out dir gets
//! liftfuzz.dll (export `swrc_fuzz_tests`, `swrc_fuzz_count`) and index.txt
//! (the word of each test, in order).

use std::fmt::Write as _;
use std::path::PathBuf;
use swrc_recomp::lift::{Flow, lift};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (words_path, out) = (PathBuf::from(&args[1]), PathBuf::from(&args[2]));
    std::fs::create_dir_all(&out).unwrap();
    let words: Vec<u32> = std::fs::read_to_string(&words_path)
        .unwrap()
        .lines()
        .filter_map(|l| u32::from_str_radix(l.trim().trim_start_matches("0x"), 16).ok())
        .collect();
    let mut kept = Vec::new();
    for w in words {
        let mut l = lift(w, 0x10_0000);
        if l.unimpl.is_some() {
            continue;
        }
        // Conditional branches: the test stores whether it was taken in
        // x[31]'s neighbour, c->halt (1 taken, 2 not).
        if let Flow::CondBranch { cond, .. } = &l.flow {
            l.code = format!("c->halt = ({cond}) ? 1 : 2;");
            l.flow = Flow::Next;
        }
        if !matches!(l.flow, Flow::Next) {
            continue;
        }
        let c = &l.code;
        // Memory (unless SWRC_FUZZ_MEM), the host and other state the
        // harness does not model.
        let mem_ok = std::env::var_os("SWRC_FUZZ_MEM").is_some();
        if (!mem_ok && (c.contains("(m,") || c.contains(", m,")))
            || (!mem_ok && (c.contains("swrc_cas") || c.contains("swrc_stx")))
            || c.contains("swrc_icall")
            || c.contains("swrc_svc")
            || c.contains("swrc_msr")
            || c.contains("swrc_mrs")
            || c.contains("tpidr")
            || (!mem_ok && c.contains("excl_"))
            || c.contains("cntvct")
            || c.contains("swrc_unimpl")
            || c.contains("fpcr")
            || c.contains("fpsr")
            || c.contains("swrc_brk")
            || (!mem_ok && c.contains("FENCE"))
        {
            continue;
        }
        kept.push((w, l.code));
    }
    // Several source files so the compiler can work in parallel.
    let per_file = 4000;
    let mut sources = Vec::new();
    for (fi, chunk) in kept.chunks(per_file).enumerate() {
        let mut s = String::from("#include \"swrc_runtime.h\"\n");
        for (i, (w, code)) in chunk.iter().enumerate() {
            let n = fi * per_file + i;
            let _ = writeln!(s, "/* {w:08x} */ void swrc_fuzz_{n}(SwrcCpu *c, uint8_t *m) {{ (void)m; {code} }}");
        }
        let name = format!("fuzz_{fi}.c");
        std::fs::write(out.join(&name), s).unwrap();
        sources.push(name);
    }
    let mut table = String::from("#include \"swrc_runtime.h\"\n#define SWRC_EXPORT __declspec(dllexport)\n");
    for n in 0..kept.len() {
        let _ = writeln!(table, "void swrc_fuzz_{n}(SwrcCpu *c, uint8_t *m);");
    }
    table += "SWRC_EXPORT const SwrcFn swrc_fuzz_tests[] = {\n";
    for n in 0..kept.len() {
        let _ = writeln!(table, "    swrc_fuzz_{n},");
    }
    let _ = writeln!(table, "}};\nSWRC_EXPORT const size_t swrc_fuzz_count = {};", kept.len());
    // Never called by the tests; defined so the module links.
    table += "void swrc_unimpl(SwrcCpu *c, uint64_t pc, uint32_t word) { (void)c; (void)pc; (void)word; }\n";
    std::fs::write(out.join("fuzz_table.c"), table).unwrap();
    sources.push("fuzz_table.c".into());
    std::fs::write(out.join("swrc_runtime.h"), swrc_recomp::emit::RUNTIME_H).unwrap();
    let index: String = kept.iter().map(|(w, _)| format!("{w:08x}\n")).collect();
    std::fs::write(out.join("index.txt"), index).unwrap();
    let dll = out.join("liftfuzz.dll");
    swrc_recomp::compile::build(&out, &sources, &dll, swrc_recomp::compile::Kind::SharedLibrary, 2).unwrap();
    eprintln!("{} tests built into {}", kept.len(), dll.display());
}
