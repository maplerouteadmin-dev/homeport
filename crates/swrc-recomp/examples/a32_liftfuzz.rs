//! Differential testing of the A32 lifter: lifts instruction words to C and
//! builds a DLL of one test function per word (tools/fuzz_lift_a32.py runs
//! them against Unicorn).
//!
//! usage: cargo run --release -p swrc-recomp --example a32_liftfuzz -- <words.txt> <out dir> <code address>
//!
//! Word j of words.txt is lifted as if it sat at <code address> + 4 * j (the
//! harness places the words there too, so PC-relative instructions agree).
//! Each test leaves the address of the next instruction in x[15]. Words that
//! call the host, read system registers or use exclusives are skipped, and
//! memory accesses unless SWRC_FUZZ_MEM is set. index.txt lists "j word"
//! per test, in order.

use std::fmt::Write as _;
use std::path::PathBuf;
use swrc_recomp::a32::lift::{Flow, lift};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (words_path, out) = (PathBuf::from(&args[1]), PathBuf::from(&args[2]));
    let base = u32::from_str_radix(args[3].trim_start_matches("0x"), 16).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    let words: Vec<u32> = std::fs::read_to_string(&words_path)
        .unwrap()
        .lines()
        .filter_map(|l| u32::from_str_radix(l.trim().trim_start_matches("0x"), 16).ok())
        .collect();
    let mem_ok = std::env::var_os("SWRC_FUZZ_MEM").is_some();
    let mut kept = Vec::new();
    for (j, &w) in words.iter().enumerate() {
        let pc = base + 4 * j as u32;
        let l = lift(w, pc);
        if l.unimpl.is_some() || l.flow == Flow::Stop {
            continue;
        }
        let c = &l.code;
        if (!mem_ok && (c.contains("(m,") || c.contains(", m,")))
            || c.contains("swrc_svc")
            || c.contains("swrc_brk")
            || c.contains("tpidr")
            || c.contains("excl_")
            || c.contains("swrc_stx")
            || c.contains("swrc_unimpl")
        {
            continue;
        }
        let action = match l.flow {
            Flow::Branch(t) | Flow::Call(t) => format!(" c->x[15] = 0x{t:x}u;"),
            _ => String::new(),
        };
        let body = format!("{c}{action}");
        let body = match l.cond_expr() {
            Some(k) => format!("if ({k}) {{ {body} }}"),
            None => body,
        };
        kept.push((j, w, format!("c->x[15] = 0x{:x}u; {body}", pc + 4)));
    }
    let per_file = 4000;
    let mut sources = Vec::new();
    for (fi, chunk) in kept.chunks(per_file).enumerate() {
        let mut s = String::from("#include \"swrc_runtime.h\"\n#include \"swrc_a32.h\"\n");
        for (i, (_, w, code)) in chunk.iter().enumerate() {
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
    let _ = writeln!(table, "}};\nSWRC_EXPORT const size_t swrc_fuzz_count = {};", kept.len().max(1));
    table += "void swrc_unimpl(SwrcCpu *c, uint64_t pc, uint32_t word) { (void)c; (void)pc; (void)word; }\n";
    // FPSCR controls as the runtime's glue sets them (host rounding mode and
    // FTZ/DAZ), and an export that runs one test under them: the host mode
    // is put back after it, so the reference (Unicorn's softfloat, whose
    // fast paths use the host FPU) is not affected.
    table += "#include <xmmintrin.h>\n\
void swrc_set_fpcr(SwrcCpu *c, uint32_t v) {\n\
    static const unsigned rc[4] = { 0x0000u, 0x4000u, 0x2000u, 0x6000u };\n\
    unsigned mx = 0x1F80u | rc[(v >> 22) & 3];\n\
    c->fpcr = v;\n\
    if (v & (1u << 24)) mx |= 0x8040u;\n\
    _mm_setcsr(mx);\n\
}\n\
SWRC_EXPORT void swrc_fuzz_run(SwrcFn fn, SwrcCpu *c, uint8_t *m, uint32_t ctl) {\n\
    unsigned old = _mm_getcsr();\n\
    SwrcCpu t;\n\
    swrc_set_fpcr(&t, ctl);\n\
    fn(c, m);\n\
    _mm_setcsr(old);\n\
}\n";
    std::fs::write(out.join("fuzz_table.c"), table).unwrap();
    sources.push("fuzz_table.c".into());
    std::fs::write(out.join("swrc_runtime.h"), swrc_recomp::emit::RUNTIME_H).unwrap();
    std::fs::write(out.join("swrc_a32.h"), swrc_recomp::a32::A32_H).unwrap();
    let index: String = kept.iter().map(|(j, w, _)| format!("{j} {w:08x}\n")).collect();
    std::fs::write(out.join("index.txt"), index).unwrap();
    let dll = out.join("a32fuzz.dll");
    swrc_recomp::compile::build(&out, &sources, &dll, swrc_recomp::compile::Kind::SharedLibrary, 2).unwrap();
    eprintln!("{} of {} words lifted and built into {}", kept.len(), words.len(), dll.display());
}
