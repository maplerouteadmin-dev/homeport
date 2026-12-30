//! C source generation.

use crate::analyze::{Function, Program};
use crate::image::Image;
use crate::lift::Flow;
use std::fmt::Write as _;

pub const RUNTIME_H: &str = include_str!("runtime/swrc_runtime.h");
pub const GLUE_C: &str = include_str!("runtime/swrc_glue.c");

pub fn fn_name(addr: u64) -> String {
    format!("swrc_f_{addr:x}")
}

/// A generated file: relative path and contents.
pub struct OutFile {
    pub path: String,
    pub contents: Vec<u8>,
}

fn call(prog: &Program, t: u64) -> String {
    if prog.functions.contains_key(&t) {
        format!("{}(c, m);", fn_name(t))
    } else {
        format!("swrc_icall(c, m, 0x{t:x}ull);")
    }
}

/// Spill / reload markers placed in a function body, replaced by
/// `register_locals` (or dropped when guest registers stay in the struct).
const SPILL: &str = "/*@S*/";
const RELOAD: &str = "/*@R*/";

/// Helpers that read or write the general registers through `c`: the
/// registers are written back before them, and reloaded after those that
/// may change them (system calls, breakpoint hooks).
fn sync_markers(code: &str) -> (bool, bool) {
    let full = ["swrc_svc(", "swrc_brk(", "swrc_unimpl(", "swrc_stub(", "swrc_missing_function("];
    let spill_only = ["swrc_mrs(", "swrc_msr("];
    if full.iter().any(|k| code.contains(k)) {
        (true, true)
    } else {
        (spill_only.iter().any(|k| code.contains(k)), false)
    }
}

/// Guest registers in C locals: MSVC must otherwise assume every guest
/// store (a byte pointer) may change `c->x[]` and reload it, so each
/// instruction went through memory. The locals are written back to `c` at
/// calls, returns and register-reading helpers, and reloaded after calls.
/// Opt-in (SWRC_RECOMP_LOCALS=1 at recompile time): on Shield it made the
/// module 2.2x larger and was no faster, as most functions are call-dense.
fn register_locals(body: &str) -> (String, String) {
    let mut used = [false; 32];
    let bytes = body.as_bytes();
    let mut i = 0;
    let pat = b"c->x[";
    let mut out = String::with_capacity(body.len());
    let mut last = 0;
    while let Some(off) = body[i..].find("c->x[") {
        let at = i + off;
        let num_start = at + pat.len();
        let mut j = num_start;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > num_start && j < bytes.len() && bytes[j] == b']' {
            let n: usize = body[num_start..j].parse().unwrap_or(99);
            if n < 32 {
                used[n] = true;
                out.push_str(&body[last..at]);
                out.push_str(&format!("gx{n}"));
                last = j + 1;
                i = j + 1;
                continue;
            }
        }
        i = num_start;
    }
    out.push_str(&body[last..]);
    let regs: Vec<usize> = (0..32).filter(|n| used[*n]).collect();
    let mut decl = String::new();
    let mut spill = String::from("{");
    let mut reload = String::from("{");
    for n in &regs {
        let _ = write!(decl, " uint64_t gx{n} = c->x[{n}];");
        let _ = write!(spill, " c->x[{n}] = gx{n};");
        let _ = write!(reload, " gx{n} = c->x[{n}];");
    }
    spill.push_str(" }");
    reload.push_str(" }");
    let out = if regs.is_empty() {
        out.replace(SPILL, "").replace(RELOAD, "")
    } else {
        out.replace(SPILL, &spill).replace(RELOAD, &reload)
    };
    (if regs.is_empty() { String::new() } else { format!("   {decl}\n") }, out)
}

/// What follows a call returning to `ret`: an unwind stops there, and in a
/// function that called setjmp, an unwind to one of its setjmp return
/// addresses (a longjmp from deeper down another call) resumes there.
fn after_call(f: &Function, ret: u64) -> String {
    if f.v8 {
        return format!("SWRC_V8_AFTER_CALL(0x{ret:x}ull);");
    }
    if f.resume.is_empty() {
        return format!("SWRC_AFTER_CALL(0x{ret:x}ull);");
    }
    let mut s = format!("if (c->unwind) {{ if (c->unwind == 0x{ret:x}ull) c->unwind = 0; else switch (c->unwind) {{");
    for r in &f.resume {
        let _ = write!(s, " case 0x{r:x}ull: c->unwind = 0; goto L_{r:x};");
    }
    s.push_str(" default: return; } }");
    s
}

/// A branch out of the function: the callee returns to this one's caller. In
/// V8's builtins a real tail call (`SWRC_V8_TAIL`), as a script is one long
/// chain of them.
fn tail(prog: &Program, f: &Function, t: u64) -> String {
    if f.v8 && prog.functions.contains_key(&t) {
        format!("SWRC_V8_TAIL({});", fn_name(t))
    } else {
        format!("{SPILL}{} SWRC_RETURN();", call(prog, t))
    }
}

/// `ldr x17, [x17]; br x17`: how V8's CEntry leaves for the handler of an
/// exception, once the stack pointer is the catching frame's.
fn v8_throws(f: &Function, a: u64) -> bool {
    f.v8 && f.insns.get(&a).is_some_and(|l| l.word == 0xd61f_0220) && f.insns.get(&(a - 4)).is_some_and(|l| l.word == 0xf940_0231)
}

/// Libraries whose functions one thread at a time may run (by symbol
/// prefix): the SDK's font engine (nn::fontll over iType's FSS_*) keeps
/// shared state with no lock of its own. On the console the threads using it
/// share a core and never run it at once; on PC two did (Animal Crossing
/// crashed reading a font another thread had just reset).
const SERIALIZED: &[&str] = &["_ZN2nn6fontll", "FSS_"];

/// C run before one instruction of one game build: a race the console's
/// thread order never shows, guarded where it bites. Matched by address
/// and the exact words from there on, so any other build is left alone.
struct Guard {
    at: u64,
    words: &'static [u32],
    code: &'static str,
    why: &'static str,
}

const GUARDS: &[Guard] = &[
    // Animal Crossing 3.0.2/3.0.3, main+0x6d659c (`cbz x8` on the Phive
    // world singleton): a Havok job worker can run while the singleton is
    // half built (its system pointer still null) and fault on address 8,
    // about one start in twelve during the Nook Inc. scene load. Treated
    // as not there yet, as the cbz already does for a null singleton.
    // Found by Project Dodo (MIT), games/acnh/game.cpp phive_half_built.
    Guard {
        at: 0x86d_c59c,
        words: &[0xb400_0108, 0xf940_0508, 0xf940_0500, 0xf940_0008],
        code: "if (c->x[8] != 0) { uint64_t s_ = swrc_ld64(m, c->x[8] + 8); if (s_ == 0 || swrc_ld64(m, s_ + 8) == 0) c->x[8] = 0; }",
        why: "Animal Crossing 3.0.x: Phive singleton half built",
    },
];

fn guard_at(f: &Function, a: u64) -> Option<&'static Guard> {
    let g = GUARDS.iter().find(|g| g.at == a)?;
    let matches = g
        .words
        .iter()
        .enumerate()
        .all(|(i, w)| f.insns.get(&(a + 4 * i as u64)).is_some_and(|l| l.word == *w));
    matches.then_some(g)
}

fn serialized(f: &Function) -> bool {
    f.name.as_deref().is_some_and(|n| SERIALIZED.iter().any(|p| n.starts_with(p)))
}

/// Backward branches closing a loop that reads guest memory: they get a
/// compiler barrier. With SWRC_RESTRICT the compiler could otherwise read a
/// value that doesn't change inside the loop only once, and a loop waiting
/// for another thread to write it (a plain load, as a volatile read
/// compiles to) would never see the write. Before, every write of a guest
/// register (`c`) might have changed guest memory, which forced the reads.
fn polling_back_edges(f: &Function) -> std::collections::BTreeSet<u64> {
    let mut out = std::collections::BTreeSet::new();
    // Guest loads up to each instruction (prefix counts), lifted once.
    let mut loads = std::collections::BTreeMap::new();
    let mut edges = Vec::new();
    let mut n = 0u32;
    for (&a, l) in &f.insns {
        let lifted = crate::lift::lift(l.word, a);
        n += lifted.code.contains("swrc_ld") as u32;
        loads.insert(a, n);
        if let Flow::Branch(t) | Flow::CondBranch { target: t, .. } = lifted.flow
            && t <= a
            && f.labels.contains(&t)
            && f.insns.contains_key(&t)
        {
            edges.push((t, a));
        }
    }
    for (t, a) in edges {
        let before = loads.range(..t).next_back().map_or(0, |(_, k)| *k);
        if loads[&a] > before {
            out.insert(a);
        }
    }
    out
}

fn emit_function(out: &mut String, prog: &Program, f: &Function) {
    if let Some(n) = &f.name {
        let _ = writeln!(out, "/* {} */", n.replace("*/", "* /"));
    }
    if prog.small.contains(&f.start) {
        out.push_str("#ifdef __clang__\n__attribute__((minsize))\n#endif\n");
    }
    if prog.plain.contains(&f.start) {
        out.push_str("#if defined(__clang__)\n__attribute__((optnone, noinline))\n#elif defined(__GNUC__)\n__attribute__((optimize(\"O0\"), noinline))\n#endif\n");
    }
    // Serialized: the function runs under one recursive host lock (taken and
    // released around the body, which keeps its own returns and unwinds).
    if serialized(f) && !f.skipped {
        let name = fn_name(f.start);
        let _ = writeln!(out, "static void {name}_body(SwrcCpu *c, uint8_t *m);");
        let _ = writeln!(
            out,
            "void {name}(SwrcCpu *c, uint8_t *m) {{ swrc_serial_enter(); {name}_body(c, m); swrc_serial_leave(); }}"
        );
        let _ = writeln!(out, "static void {name}_body(SwrcCpu *SWRC_RESTRICT c, uint8_t *SWRC_RESTRICT m) {{");
    } else {
        // SWRC_RESTRICT: guest memory never holds the CPU state, so the
        // compiler may keep guest registers in host registers across guest
        // stores (see swrc_runtime.h).
        let _ = writeln!(out, "void {}(SwrcCpu *SWRC_RESTRICT c, uint8_t *SWRC_RESTRICT m) {{", fn_name(f.start));
    }
    // Return address on entry: a `ret` to anywhere else continues there.
    out.push_str("    const uint64_t ra = c->x[30]; (void)ra;\n");
    if f.v8 {
        out.push_str("    const uint64_t esp = c->x[31]; (void)esp;\n");
    }
    // Call tracing (SWRC_CALLTRACE): reports the entry when enabled.
    let _ = writeln!(out, "    SWRC_TRACE(0x{:x}ull);", f.start);
    if f.hle_try && !f.skipped {
        let _ = writeln!(out, "    if (swrc_hle_try(c, m, 0x{:x}ull)) return;", f.start);
    }
    if f.empty {
        out.push_str("    (void)c; (void)m;\n}\n\n");
        return;
    }
    if f.skipped {
        let _ = writeln!(out, "    swrc_stub(c, m, 0x{:x}ull);\n}}\n", f.start);
        return;
    }
    let mut body = String::new();
    // Code before the entry (a jump table pointing back into the code
    // before a split-off tail): instructions are written in address order,
    // so start at the entry, not the first of them. Without this the
    // loader's relocation function ran from the wrong instruction.
    let entry_after_code = f.insns.keys().next().is_some_and(|first| *first < f.start);
    if entry_after_code {
        let _ = writeln!(body, "    goto L_{:x};", f.start);
    }
    let polls = polling_back_edges(f);
    for (&a, l) in &f.insns {
        if f.labels.contains(&a) || (entry_after_code && a == f.start) {
            let _ = writeln!(body, "L_{a:x}:;");
        }
        // Analysis keeps no C (see analyze.rs): lifted again here.
        let lifted = crate::lift::lift(l.word, a);
        let code = lifted.code;
        let (pre, post) = sync_markers(&code);
        let mut s = String::new();
        // A hook site (hooks.rs): the runtime first; nonzero returns here.
        if prog.hooks.contains(&a) {
            let _ = write!(s, "{SPILL}{{ if (swrc_hle_try(c, m, 0x{a:x}ull)) SWRC_RETURN(); }}{RELOAD} ");
        }
        if pre {
            s.push_str(SPILL);
        }
        s.push_str(&code);
        if post {
            s.push_str(RELOAD);
        }
        let local = |t: u64| f.labels.contains(&t) && f.insns.contains_key(&t);
        let falls = match &lifted.flow {
            Flow::Next => true,
            Flow::Branch(t) => {
                if local(*t) && polls.contains(&a) {
                    let _ = write!(s, " SWRC_CBARRIER(); goto L_{t:x};");
                } else if local(*t) {
                    let _ = write!(s, " goto L_{t:x};");
                } else {
                    let _ = write!(s, " {}", tail(prog, f, *t));
                }
                false
            }
            Flow::CondBranch { cond, target } => {
                if local(*target) && polls.contains(&a) {
                    let _ = write!(s, " if ({cond}) {{ SWRC_CBARRIER(); goto L_{target:x}; }}");
                } else if local(*target) {
                    let _ = write!(s, " if ({cond}) goto L_{target:x};");
                } else {
                    let _ = write!(s, " if ({cond}) {{ {} }}", tail(prog, f, *target));
                }
                true
            }
            Flow::Call(t) => {
                let _ = write!(s, " c->x[30] = 0x{:x}ull; {SPILL}{}{RELOAD} {}", a + 4, call(prog, *t), after_call(f, a + 4));
                true
            }
            Flow::IndirectCall(e) => {
                let _ = write!(
                    s,
                    " {{ uint64_t t = {e}; c->x[30] = 0x{:x}ull; {SPILL}swrc_icall(c, m, t);{RELOAD} }} {}",
                    a + 4,
                    after_call(f, a + 4)
                );
                true
            }
            Flow::IndirectJump(e) => {
                if let Some(ts) = f.jump_tables.get(&a) {
                    let _ = write!(s, " {{ uint64_t t = {e}; switch (t) {{");
                    let mut seen = std::collections::BTreeSet::new();
                    for t in ts {
                        if seen.insert(*t) {
                            if local(*t) {
                                let _ = write!(s, " case 0x{t:x}ull: goto L_{t:x};");
                            } else {
                                // Lifted on its own (analyze's `stops`).
                                let _ = write!(s, " case 0x{t:x}ull: {SPILL}{} SWRC_RETURN();", call(prog, *t));
                            }
                        }
                    }
                    let _ = write!(s, " default: {SPILL}swrc_ijump(c, m, t, 0x{a:x}ull, 0x{:x}ull); SWRC_RETURN(); }} }}", f.start);
                } else if v8_throws(f, a) {
                    let _ = write!(s, " SWRC_V8_THROW({e});");
                } else if f.v8 {
                    let _ = write!(s, " {{ uint64_t t = {e}; SWRC_V8_JUMP(t); swrc_ijump(c, m, t, 0x{a:x}ull, 0x{:x}ull); SWRC_RETURN(); }}", f.start);
                } else {
                    let _ = write!(
                        s,
                        " {{ uint64_t t = {e}; {SPILL}swrc_ijump(c, m, t, 0x{a:x}ull, 0x{:x}ull); SWRC_RETURN(); }}",
                        f.start
                    );
                }
                false
            }
            Flow::Return => {
                let _ = write!(s, " {SPILL}SWRC_RETURN();");
                false
            }
            Flow::Stop => {
                let _ = write!(s, " {SPILL}return;");
                false
            }
        };
        if let Some(g) = guard_at(f, a) {
            let _ = writeln!(body, "    /* guard: {} */ {}", g.why, g.code);
        }
        let _ = writeln!(body, "    /* {a:x}: {:08x} */ {}", l.word, s.trim_start());
        if falls && !f.insns.contains_key(&(a + 4)) {
            if prog.functions.contains_key(&(a + 4)) {
                // Runs on into another function (a late module's landing pad).
                let _ = writeln!(body, "    {SPILL}{} SWRC_RETURN();", call(prog, a + 4));
            } else {
                let _ = writeln!(body, "    {SPILL}swrc_unimpl(c, 0x{:x}ull, 0); return;", a + 4);
            }
        }
    }
    if std::env::var_os("SWRC_RECOMP_LOCALS").is_some() {
        let (decl, body) = register_locals(&body);
        out.push_str(&decl);
        out.push_str(&body);
    } else {
        out.push_str(&body.replace(SPILL, "").replace(RELOAD, ""));
    }
    out.push_str("}\n\n");
}

pub fn generate(prog: &Program, img: &Image, insn_budget: usize) -> Vec<OutFile> {
    generate_with(prog, img, insn_budget, &mut |_, _, _| {})
}

/// [`generate`] reporting functions translated.
pub fn generate_with(prog: &Program, img: &Image, insn_budget: usize, progress: crate::Progress) -> Vec<OutFile> {
    generate_streamed(prog, img, insn_budget, progress, None, &[]).map(|(f, _)| f).unwrap_or_default()
}

/// Writes a generated file unless it already holds these bytes (so the
/// next build recompiles only what changed).
pub fn write_if_changed(path: &std::path::Path, contents: &[u8]) -> std::io::Result<()> {
    let same = std::fs::metadata(path).is_ok_and(|m| m.len() == contents.len() as u64) && std::fs::read(path).is_ok_and(|old| old == contents);
    if same { Ok(()) } else { std::fs::write(path, contents) }
}

/// [`generate_with`]; with `stream`, the function files are written there
/// as they are made instead of returned (their names and sizes are).
pub fn generate_streamed(
    prog: &Program,
    img: &Image,
    insn_budget: usize,
    progress: crate::Progress,
    stream: Option<&std::path::Path>,
    light: &[String],
) -> std::io::Result<(Vec<OutFile>, Vec<(String, u64)>)> {
    let mut streamed = Vec::new();
    let mut put = |files: &mut Vec<OutFile>, path: String, contents: String| -> std::io::Result<()> {
        match stream {
            Some(dir) => {
                write_if_changed(&dir.join(&path), contents.as_bytes())?;
                streamed.push((path, contents.len() as u64));
            }
            None => files.push(OutFile { path, contents: contents.into_bytes() }),
        }
        Ok(())
    };
    let total = prog.functions.len() as u64;
    let mut files = Vec::new();
    // The image's place in memory, for the glue.
    let mut image_h = String::from("/* Generated by swrc-recomp. Do not edit. */\n#ifndef SWRC_IMAGE_H\n#define SWRC_IMAGE_H\n#include \"swrc_runtime.h\"\n\n");
    let _ = writeln!(image_h, "#define SWRC_IMAGE_BASE 0x{:x}ull", img.base);
    let _ = writeln!(image_h, "#define SWRC_IMAGE_SIZE 0x{:x}ull", img.mem.len());
    let _ = writeln!(image_h, "#define SWRC_ENTRY 0x{:x}ull\n", img.entry);
    image_h.push_str("#endif\n");
    files.push(OutFile {
        path: "swrc_image.h".into(),
        contents: image_h.into_bytes(),
    });
    // Every function declared, for tools and tests: the generated files
    // don't include it (see `with_declarations`).
    let mut h = String::from("/* Generated by swrc-recomp. Do not edit. */\n#ifndef SWRC_FUNCS_H\n#define SWRC_FUNCS_H\n#include \"swrc_image.h\"\n\n");
    for f in prog.functions.values() {
        let _ = writeln!(h, "void {}(SwrcCpu *c, uint8_t *m);", fn_name(f.start));
    }
    h.push_str("\n#endif\n");
    files.push(OutFile {
        path: "swrc_funcs.h".into(),
        contents: h.into_bytes(),
    });

    // Code of modules the program loads itself (NROs through nn::ro) goes
    // in a second shared module, game_late: with Smash's 98 NROs one module
    // came to 2 GB, which Windows does not load. The two never call each
    // other directly (an NRO reaches the main program through its GOT: an
    // indirect call), and an address one module's table lacks the host
    // looks up in the other's.
    let late: Vec<(u64, u64)> = img.modules.iter().filter(|m| m.late).map(|m| (m.base, m.base + m.size)).collect();
    let is_late = |a: u64| late.iter().any(|&(b, e)| a >= b && a < e);
    let mut late_files = Vec::new();
    // Files of modules to compile with lighter optimisation (Config::
    // light_modules) say so in their first line. A granule shared with
    // another module is compiled as usual.
    let light: Vec<(u64, u64)> = img.modules.iter().filter(|m| light.contains(&m.name)).map(|m| (m.base, m.base + m.size)).collect();
    let is_light = |a: u64| light.iter().any(|&(b, e)| a >= b && a < e);
    let marked = |body: &str, light: bool| {
        let c = with_declarations(body);
        if light { format!("{}\n{c}", crate::compile::LIGHT_MARK) } else { c }
    };
    let mut all_light = true;
    // Each function goes in the file of the code granule it starts in, so a
    // change to one function only changes that file (incremental builds).
    // Granules are sized from the instruction budget (4 bytes each).
    let granule = ((insn_budget.max(256) as u64) * 4).next_power_of_two();
    let mut cur = String::new();
    let mut key: Option<(u64, bool)> = None;
    // A granule split between the main program and a late module puts the
    // late part in a file of its own.
    let file_name = |(k, late): (u64, bool), split: bool| {
        if late && split { format!("swrc_funcs_{k}_late.c") } else { format!("swrc_funcs_{k}.c") }
    };
    let mut split = false;
    // Where each function of `cur` starts: a granule's file over
    // SPLIT_OVER is cut there into pieces (see pieces).
    let mut starts: Vec<usize> = Vec::new();
    let mut flush = |files: &mut Vec<OutFile>, late_files: &mut Vec<String>, path: String, late: bool, body: &str, starts: &[usize], light: bool| {
        let all = pieces(body, starts);
        let split = all.len() > 1;
        for (n, piece) in all.into_iter().enumerate() {
            let path = if n == 0 { path.clone() } else { format!("{}_p{}.c", path.trim_end_matches(".c"), n + 1) };
            if late {
                late_files.push(path.clone());
            }
            let c = marked(piece, light);
            // Pieces of a giant granule say so (MSVC builds them lighter,
            // see compile::SPLIT_MARK).
            let c = if split && !light { format!("{}\n{c}", crate::compile::SPLIT_MARK) } else { c };
            put(files, path, c)?;
        }
        Ok::<(), std::io::Error>(())
    };
    for (n, f) in prog.functions.values().enumerate() {
        if n.is_multiple_of(2000) {
            progress("emit", n as u64, total);
        }
        let k = (f.start.wrapping_sub(img.base) / granule, is_late(f.start));
        if let Some(prev) = key
            && prev != k
        {
            let path = file_name(prev, split);
            split = prev.0 == k.0;
            let light = std::mem::replace(&mut all_light, true);
            flush(&mut files, &mut late_files, path, prev.1, &std::mem::take(&mut cur), &std::mem::take(&mut starts), light)?;
        }
        key = Some(k);
        all_light &= is_light(f.start);
        starts.push(cur.len());
        emit_function(&mut cur, prog, f);
    }
    let last = key.unwrap_or((0, false));
    let path = file_name(last, split);
    flush(&mut files, &mut late_files, path, last.1, &cur, &starts, all_light && key.is_some())?;
    drop(flush);

    progress("emit", total, total);
    let (late_fns, main_fns): (Vec<u64>, Vec<u64>) = prog.functions.keys().partition(|&&a| is_late(a));
    files.push(OutFile {
        path: "swrc_table.c".into(),
        contents: with_declarations(&table_c(&main_fns)).into_bytes(),
    });
    if !late_fns.is_empty() {
        files.push(OutFile {
            path: "swrc_table_late.c".into(),
            contents: with_declarations(&table_c(&late_fns)).into_bytes(),
        });
        let mut list = late_files.join("\n");
        list.push('\n');
        files.push(OutFile {
            path: LATE_SOURCES.into(),
            contents: list.into_bytes(),
        });
    }
    files.push(OutFile {
        path: "swrc_runtime.h".into(),
        contents: RUNTIME_H.as_bytes().to_vec(),
    });
    files.push(OutFile {
        path: "swrc_glue.c".into(),
        contents: GLUE_C.as_bytes().to_vec(),
    });
    files.push(OutFile {
        path: "swrc_image.bin".into(),
        contents: pack_image(&img.raw).unwrap_or_else(|| img.raw.clone()),
    });
    Ok((files, streamed))
}

/// What a packed image file starts with (the runtime's image.rs reads it).
pub const PACKED_MAGIC: &[u8; 8] = b"SWRCIMG\x01";

/// The image file of a program with a great deal of zero-filled memory
/// inside it, packed: only the pieces that hold something, each with its
/// place. Super Mario Galaxy's main program has 3 GB of zero-filled memory
/// (the emulated console's) before its libraries: written whole, the file
/// was 3.2 GB, read and copied whole each time the game started. `None`
/// (the image is written whole, as always) unless at least 64 MB of it is
/// in zero runs of a megabyte or more.
///
/// Format: the magic, the image's size, the number of pieces, each piece's
/// offset and length (u64s, little endian), then the pieces' bytes.
pub fn pack_image(raw: &[u8]) -> Option<Vec<u8>> {
    const PAGE: usize = 0x1000;
    const HOLE: usize = 1 << 20;
    const WORTH: usize = 64 << 20;
    // Runs of zero pages of at least HOLE bytes.
    let mut holes: Vec<(usize, usize)> = Vec::new();
    let mut run: Option<usize> = None;
    let mut close = |run: &mut Option<usize>, end: usize| {
        if let Some(start) = run.take()
            && end - start >= HOLE
        {
            holes.push((start, end));
        }
    };
    for (i, page) in raw.chunks(PAGE).enumerate() {
        if page.iter().all(|b| *b == 0) {
            run.get_or_insert(i * PAGE);
        } else {
            close(&mut run, i * PAGE);
        }
    }
    close(&mut run, raw.len());
    if holes.iter().map(|(a, b)| b - a).sum::<usize>() < WORTH {
        return None;
    }
    let mut pieces: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    for (a, b) in holes {
        if a > at {
            pieces.push((at, a));
        }
        at = b;
    }
    if raw.len() > at {
        pieces.push((at, raw.len()));
    }
    let mut out = Vec::with_capacity(24 + pieces.len() * 16 + pieces.iter().map(|(a, b)| b - a).sum::<usize>());
    out.extend_from_slice(PACKED_MAGIC);
    out.extend((raw.len() as u64).to_le_bytes());
    out.extend((pieces.len() as u64).to_le_bytes());
    for (a, b) in &pieces {
        out.extend((*a as u64).to_le_bytes());
        out.extend(((b - a) as u64).to_le_bytes());
    }
    for (a, b) in &pieces {
        out.extend_from_slice(&raw[*a..*b]);
    }
    Some(out)
}

/// A generated C file: the runtime header, a declaration of each function
/// `body` names (calls, tail calls, table entries), then `body`. Once every
/// file included swrc_funcs.h, which declares all functions: 190 MB for
/// Smash with its NROs, 21 s and 3 GB of each of its 1,800 compiles. The
/// object files are the same. The names are read from the text itself, so
/// none can be left out (C would take a missing one as an old-style
/// declaration returning int).
/// A granule's C over this many bytes is written as several files, cut
/// between functions (see pieces): Animal Crossing 3.0.3 put 92 functions of
/// about 4 MB each, all starting in one state machine, into one 372 MB file,
/// which a compiler can't build on a 16 GB PC. Smaller files are unchanged.
const SPLIT_OVER: usize = 128 << 20;
/// The most C a piece of such a granule holds (one function may be more).
/// MSVC took 5.4 GB for 36 MB of that state machine's functions: pieces of
/// 8 MB (two of its functions) take about 1.5 GB, so several fit side by
/// side on a 16 GB PC.
const PIECE: usize = 8 << 20;

/// `body` as one piece, or, over SPLIT_OVER, cut at the function `starts`
/// into pieces of up to PIECE bytes each (a single bigger function stays
/// whole).
fn pieces<'a>(body: &'a str, starts: &[usize]) -> Vec<&'a str> {
    if body.len() <= SPLIT_OVER {
        return vec![body];
    }
    let mut out = Vec::new();
    let mut from = 0;
    for &at in starts.iter().skip(1) {
        if at - from >= PIECE {
            out.push(&body[from..at]);
            from = at;
        }
    }
    if from < body.len() || out.is_empty() {
        out.push(&body[from..]);
    }
    out
}

fn with_declarations(body: &str) -> String {
    let named = function_names(body);
    let mut out = String::with_capacity(body.len() + named.len() * 48 + 128);
    out.push_str("/* Generated by swrc-recomp. Do not edit. */\n#include \"swrc_runtime.h\"\n\n");
    for (_, name) in &named {
        let _ = writeln!(out, "void {name}(SwrcCpu *c, uint8_t *m);");
    }
    out.push('\n');
    out.push_str(body);
    out
}

/// Every `swrc_f_<hex>` identifier in `text`, in address order.
fn function_names(text: &str) -> std::collections::BTreeSet<(u64, &str)> {
    const PREFIX: &str = "swrc_f_";
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = text.as_bytes();
    let mut out = std::collections::BTreeSet::new();
    let mut i = 0;
    while let Some(off) = text[i..].find(PREFIX) {
        let at = i + off;
        let start = at + PREFIX.len();
        let mut end = start;
        while end < bytes.len() && bytes[end].is_ascii_hexdigit() && !bytes[end].is_ascii_uppercase() {
            end += 1;
        }
        i = end.max(at + 1);
        if end == start || (at > 0 && ident(bytes[at - 1])) || (end < bytes.len() && ident(bytes[end])) {
            continue;
        }
        if let Ok(a) = u64::from_str_radix(&text[start..end], 16) {
            out.insert((a, &text[at..end]));
        }
    }
    out
}

/// The list of generated files that make up the second module (game_late).
pub const LATE_SOURCES: &str = "swrc_late_sources.txt";

/// The function table of one module and the lookups over it.
fn table_c(fns: &[u64]) -> String {
    let mut t = String::new();
    t.push_str("const SwrcFnEntry swrc_functions[] = {\n");
    for a in fns {
        let _ = writeln!(t, "    {{0x{a:x}ull, {}}},", fn_name(*a));
    }
    let _ = writeln!(t, "}};\nconst size_t swrc_function_count = {};\n", fns.len());
    t.push_str(
        r#"/* Indirect calls (virtual calls: very many per frame) look their target
 * up through a cache in front of the binary search. An entry is one 64-bit
 * word, (addr >> 2) << 32 | (index + 1), so threads may race on it: a torn
 * pair cannot happen, and a lost update only costs another search. */
#define SWRC_ICACHE_BITS 16
static volatile uint64_t swrc_icache[1u << SWRC_ICACHE_BITS];

SwrcFn swrc_lookup(uint64_t addr) {
    uint64_t k = addr >> 2;
    size_t h = (size_t)((k * 0x9E3779B97F4A7C15ull) >> (64 - SWRC_ICACHE_BITS));
    uint64_t e = swrc_icache[h];
    if ((e >> 32) == k && (e & 0xffffffffu)) return swrc_functions[(e & 0xffffffffu) - 1].fn;
    size_t lo = 0, hi = swrc_function_count;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        if (swrc_functions[mid].addr < addr) lo = mid + 1;
        else hi = mid;
    }
    if (lo < swrc_function_count && swrc_functions[lo].addr == addr) {
        if (k >> 32 == 0 && (addr & 3) == 0) swrc_icache[h] = (k << 32) | (uint64_t)(lo + 1);
        return swrc_functions[lo].fn;
    }
    return 0;
}

void swrc_icall(SwrcCpu *c, uint8_t *m, uint64_t addr) {
    SwrcFn fn = swrc_lookup(addr);
    if (fn) fn(c, m);
    else swrc_missing_function(c, m, addr);
}
"#,
    );
    t
}

#[cfg(test)]
mod tests {
    use super::{PIECE, SPLIT_OVER, function_names, pieces, with_declarations};

    /// An ordinary image is written whole; one with a great hole of zeros is
    /// packed into its pieces, each at its place.
    #[test]
    fn an_image_with_much_zero_memory_is_packed() {
        use super::{PACKED_MAGIC, pack_image};
        let mut raw = vec![0u8; 80 << 20];
        raw[..4].copy_from_slice(&[1, 2, 3, 4]);
        // Small gaps of zeros don't split the image (63 MB of them here).
        assert_eq!(pack_image(&raw[..63 << 20]), None);
        assert_eq!(pack_image(&vec![7u8; 1 << 20]), None);
        let last = raw.len() - 0x1000;
        raw[last] = 9;
        let packed = pack_image(&raw).unwrap();
        let u = |at: usize| u64::from_le_bytes(packed[at..at + 8].try_into().unwrap());
        assert_eq!(&packed[..8], PACKED_MAGIC);
        assert_eq!((u(8), u(16)), (80 << 20, 2));
        assert_eq!((u(24), u(32)), (0, 0x1000));
        assert_eq!((u(40), u(48)), (last as u64, 0x1000));
        assert_eq!(packed.len(), 56 + 0x2000);
        assert_eq!(&packed[56..60], &[1, 2, 3, 4]);
        assert_eq!(packed[56 + 0x1000], 9);
    }

    #[test]
    fn huge_granules_are_cut_between_functions() {
        // Under the limit: one piece, whatever its functions.
        let small = "a".repeat(1000);
        assert_eq!(pieces(&small, &[0, 10, 500]), vec![small.as_str()]);
        // Over it: cut at function starts into pieces of about PIECE.
        let f = 4 << 20;
        let n = SPLIT_OVER / f + 8;
        let big = "x".repeat(n * f);
        let starts: Vec<usize> = (0..n).map(|i| i * f).collect();
        let p = pieces(&big, &starts);
        assert_eq!(p.iter().map(|s| s.len()).sum::<usize>(), big.len());
        assert!(p.len() > 1 && p.iter().all(|s| s.len() <= PIECE + f), "{:?}", p.iter().map(|s| s.len()).collect::<Vec<_>>());
        // One function bigger than the limit stays whole.
        assert_eq!(pieces(&big, &[0]).len(), 1);
    }

    #[test]
    fn declares_each_function_a_file_names() {
        let body = "/* swrc_f_ZZ */\nvoid swrc_f_10(SwrcCpu *c, uint8_t *m) { swrc_f_2000(c, m); SWRC_V8_TAIL(swrc_f_8); swrc_f_2000(c, m); xswrc_f_9(); swrc_f_7_body(c, m); }\n";
        let names: Vec<&str> = function_names(body).into_iter().map(|(_, n)| n).collect();
        assert_eq!(names, ["swrc_f_8", "swrc_f_10", "swrc_f_2000"]);
        let c = with_declarations(body);
        assert!(c.starts_with("/* Generated by swrc-recomp. Do not edit. */\n#include \"swrc_runtime.h\"\n\nvoid swrc_f_8(SwrcCpu *c, uint8_t *m);\nvoid swrc_f_10(SwrcCpu *c, uint8_t *m);\nvoid swrc_f_2000(SwrcCpu *c, uint8_t *m);\n\n"), "{c}");
        assert!(c.ends_with(body));
        assert!(!c.contains("swrc_funcs.h"));
    }
}
