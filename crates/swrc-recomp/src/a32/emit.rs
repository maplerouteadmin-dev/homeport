//! C generation for 32-bit ARM programs: a separate copy of `crate::emit`'s
//! approach (same file layout, function names, table and lookups, so the
//! build and the runtime can treat the output alike), with A32's own
//! control flow:
//!
//! - LR is r14 (x[14]); a function remembers it on entry (`ra`) and a
//!   return leaves its target in x[15] (`SWRC_A32_RET`).
//! - Any instruction can be conditional: its code and its control flow run
//!   inside `if (swrc_cond(c, k))`, and execution falls through otherwise.

use super::analyze::{Function, Program};
use super::lift::{Flow, lift_folding};
use crate::emit::{OutFile, fn_name, write_if_changed};
use crate::image::Image;
use std::fmt::Write as _;

/// The header every generated A32 file includes after swrc_runtime.h.
pub const A32_HEADER: &str = "swrc_a32.h";

fn call(prog: &Program, t: u64) -> String {
    if prog.functions.contains_key(&t) {
        format!("{}(c, m);", fn_name(t))
    } else {
        format!("swrc_icall(c, m, 0x{t:x}ull);")
    }
}

/// A branch out of the function: the callee returns for this one.
fn tail(prog: &Program, t: u64) -> String {
    format!("{} SWRC_A32_RET();", call(prog, t))
}

/// What follows a call returning to `ret`: an unwind stops there, and in a
/// function that called setjmp, an unwind to one of its setjmp return
/// addresses (a longjmp from deeper down another call) resumes there.
fn after_call(f: &Function, ret: u64) -> String {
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

fn emit_function(out: &mut String, prog: &Program, img: &Image, f: &Function) {
    if let Some(n) = &f.name {
        let _ = writeln!(out, "/* {} */", n.replace("*/", "* /"));
    }
    let _ = writeln!(out, "void {}(SwrcCpu *c, uint8_t *m) {{", fn_name(f.start));
    out.push_str("    const uint32_t ra = (uint32_t)c->x[14]; (void)ra;\n");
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
    let entry_after_code = f.insns.keys().next().is_some_and(|first| *first < f.start);
    if entry_after_code {
        let _ = writeln!(out, "    goto L_{:x};", f.start);
    }
    let local = |t: u64| f.labels.contains(&t) && f.insns.contains_key(&t);
    for (&a, l) in &f.insns {
        if f.labels.contains(&a) || (entry_after_code && a == f.start) {
            let _ = writeln!(out, "L_{a:x}:;");
        }
        let full = lift_folding(l.word, a as u32, &|p, n| literal_value(img, p, n));
        let mut s = full.code;
        let (action, falls) = match l.flow {
            Flow::Next => (String::new(), true),
            Flow::Branch(t) => {
                let t = t as u64;
                (if local(t) { format!("goto L_{t:x};") } else { tail(prog, t) }, false)
            }
            Flow::Call(t) => (format!("{} {}", call(prog, t as u64), after_call(f, a + 4)), true),
            Flow::IndirectCall => (format!("swrc_icall(c, m, (uint32_t)c->x[15]); {}", after_call(f, a + 4)), true),
            Flow::IndirectJump => {
                // `lr_at`: a tail jump (rtld's lazy-binding resolver: `pop {..., lr}; bx ip`)
                // has the callee return to the LR of the jump, which this function's
                // caller checks for: a plain return then, whatever this one's entry LR.
                let (lo, hi) = (*f.insns.keys().next().unwrap(), *f.insns.keys().next_back().unwrap());
                let mut j = String::from("{ uint32_t t = (uint32_t)c->x[15]; const uint32_t lr_at = (uint32_t)c->x[14]; (void)lr_at;");
                if let Some(ts) = f.jump_tables.get(&a) {
                    j.push_str(" switch (t) {");
                    let mut seen = std::collections::BTreeSet::new();
                    for t in ts {
                        if seen.insert(*t) {
                            if local(*t) {
                                let _ = write!(j, " case 0x{t:x}u: goto L_{t:x};");
                            } else {
                                let _ = write!(j, " case 0x{t:x}u: {}", tail(prog, *t));
                            }
                        }
                    }
                    j.push_str(" default: break; }");
                }
                let _ = write!(j, " swrc_a32_ijump(c, m, t, 0x{a:x}ull, 0x{:x}ull); SWRC_A32_TAIL_RET(lr_at, 0x{lo:x}u, 0x{hi:x}u); }}", f.start);
                (j, false)
            }
            Flow::Return => ("SWRC_A32_RET();".to_string(), false),
            Flow::Stop => ("return;".to_string(), false),
        };
        if !action.is_empty() {
            if !s.is_empty() {
                s.push(' ');
            }
            s.push_str(&action);
        }
        let falls = match full.cond {
            Some(k) => {
                s = format!("if (swrc_cond(c, {k})) {{ {s} }}");
                true
            }
            None => falls,
        };
        let _ = writeln!(out, "    /* {a:x}: {:08x} */ {s}", l.word);
        if falls && !f.insns.contains_key(&(a + 4)) {
            if prog.functions.contains_key(&(a + 4)) {
                let _ = writeln!(out, "    {}", tail(prog, a + 4));
            } else {
                let _ = writeln!(out, "    swrc_unimpl(c, 0x{:x}ull, 0); return;", a + 4);
            }
        }
    }
    out.push_str("}\n\n");
}

/// The `n` bytes at `p` when they are constants: inside a module's text
/// (read-only) and not written by a relocation (the loader's copy equals
/// the file's), as a little-endian number.
pub fn literal_value(img: &Image, p: u32, n: u32) -> Option<u64> {
    let (p, n) = (p as u64, n as u64);
    if n == 0 || n > 8 || !img.modules.iter().any(|m| m.text.0 <= p && p + n <= m.text.1) {
        return None;
    }
    let o = p.checked_sub(img.base)? as usize;
    let mem = img.mem.get(o..o + n as usize)?;
    if img.raw.get(o..o + n as usize)? != mem {
        return None;
    }
    let mut b = [0u8; 8];
    b[..n as usize].copy_from_slice(mem);
    Some(u64::from_le_bytes(b))
}

/// The generated files (like `crate::emit::generate_streamed`): with
/// `stream`, the function files are written there as they are made and
/// only their names and sizes are returned.
pub fn generate(
    prog: &Program,
    img: &Image,
    insn_budget: usize,
    stream: Option<&std::path::Path>,
) -> std::io::Result<(Vec<OutFile>, Vec<(String, u64)>)> {
    let mut streamed = Vec::new();
    let mut files = Vec::new();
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
    let mut image_h = String::from("/* Generated by swrc-recomp. Do not edit. */\n#ifndef SWRC_IMAGE_H\n#define SWRC_IMAGE_H\n#include \"swrc_runtime.h\"\n\n");
    let _ = writeln!(image_h, "#define SWRC_IMAGE_BASE 0x{:x}ull", img.base);
    let _ = writeln!(image_h, "#define SWRC_IMAGE_SIZE 0x{:x}ull", img.mem.len());
    let _ = writeln!(image_h, "#define SWRC_ENTRY 0x{:x}ull", img.entry);
    image_h.push_str("#define SWRC_AARCH32 1\n\n#endif\n");
    files.push(OutFile { path: "swrc_image.h".into(), contents: image_h.into_bytes() });
    let mut h = String::from("/* Generated by swrc-recomp. Do not edit. */\n#ifndef SWRC_FUNCS_H\n#define SWRC_FUNCS_H\n#include \"swrc_image.h\"\n\n");
    for f in prog.functions.values() {
        let _ = writeln!(h, "void {}(SwrcCpu *c, uint8_t *m);", fn_name(f.start));
    }
    h.push_str("\n#endif\n");
    files.push(OutFile { path: "swrc_funcs.h".into(), contents: h.into_bytes() });

    let granule = ((insn_budget.max(256) as u64) * 4).next_power_of_two();
    let mut cur = String::new();
    let mut key: Option<u64> = None;
    for f in prog.functions.values() {
        let k = f.start.wrapping_sub(img.base) / granule;
        if let Some(prev) = key
            && prev != k
        {
            put(&mut files, format!("swrc_funcs_{prev}.c"), with_declarations(&std::mem::take(&mut cur)))?;
        }
        key = Some(k);
        emit_function(&mut cur, prog, img, f);
    }
    put(&mut files, format!("swrc_funcs_{}.c", key.unwrap_or(0)), with_declarations(&cur))?;
    let fns: Vec<u64> = prog.functions.keys().copied().collect();
    files.push(OutFile { path: "swrc_table.c".into(), contents: with_declarations(&table_c(&fns)).into_bytes() });
    files.push(OutFile { path: "swrc_runtime.h".into(), contents: crate::emit::RUNTIME_H.as_bytes().to_vec() });
    files.push(OutFile { path: A32_HEADER.into(), contents: super::A32_H.as_bytes().to_vec() });
    files.push(OutFile { path: "swrc_glue.c".into(), contents: crate::emit::GLUE_C.as_bytes().to_vec() });
    files.push(OutFile { path: "swrc_image.bin".into(), contents: img.raw.clone() });
    Ok((files, streamed))
}

/// A generated C file: the headers, a declaration of each function `body`
/// names, then `body` (as `crate::emit` does).
fn with_declarations(body: &str) -> String {
    let named = function_names(body);
    let mut out = String::with_capacity(body.len() + named.len() * 48 + 160);
    let _ = writeln!(out, "/* Generated by swrc-recomp. Do not edit. */\n#include \"swrc_runtime.h\"\n#include \"{A32_HEADER}\"\n");
    for name in &named {
        let _ = writeln!(out, "void {name}(SwrcCpu *c, uint8_t *m);");
    }
    out.push('\n');
    out.push_str(body);
    out
}

/// Every `swrc_f_<hex>` identifier in `text`, in address order.
fn function_names(text: &str) -> Vec<String> {
    const PREFIX: &str = "swrc_f_";
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = text.as_bytes();
    let mut found = std::collections::BTreeSet::new();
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
            found.insert((a, text[at..end].to_string()));
        }
    }
    found.into_iter().map(|(_, n)| n).collect()
}

/// The function table and the lookups over it (as in `crate::emit`).
fn table_c(fns: &[u64]) -> String {
    let mut t = String::new();
    t.push_str("const SwrcFnEntry swrc_functions[] = {\n");
    for a in fns {
        let _ = writeln!(t, "    {{0x{a:x}ull, {}}},", fn_name(*a));
    }
    let _ = writeln!(t, "}};\nconst size_t swrc_function_count = {};\n", fns.len());
    t.push_str(
        r#"#define SWRC_ICACHE_BITS 16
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
    use super::super::analyze::{analyze, tests::image_at};
    use super::*;
    use crate::config::Config;

    #[test]
    fn conditional_flow_shapes() {
        // push {r4, lr}; cmp r0, #0; bleq 0x1014; popne {r4, pc}; pop {r4, pc}; bx lr
        let img = image_at(0x1000, &[0xE92D_4010, 0xE350_0000, 0x0B00_0001, 0x18BD_8010, 0xE8BD_8010, 0xE12F_FF1E]);
        let prog = analyze(&img, &Config::default());
        let (files, _) = generate(&prog, &img, 20_000, None).unwrap();
        let c = files.iter().find(|f| f.path.starts_with("swrc_funcs_")).unwrap();
        let c = String::from_utf8(c.contents.clone()).unwrap();
        assert!(c.contains("#include \"swrc_a32.h\""), "{c}");
        assert!(c.contains("if (swrc_cond(c, 0)) { c->x[14] = (uint32_t)(0x100cu); swrc_f_1014(c, m); SWRC_AFTER_CALL(0x100cull); }"), "{c}");
        assert!(c.contains("if (swrc_cond(c, 1)) {"), "{c}");
        assert!(c.contains("SWRC_A32_RET(); }\n    /* 1010"), "{c}");
        assert!(c.contains("void swrc_f_1014(SwrcCpu *c, uint8_t *m) {"), "{c}");
    }
}

/// Writes one of the files `generate` returns into `dir` (unchanged files
/// are left alone).
pub fn write_file(dir: &std::path::Path, f: &OutFile) {
    write_if_changed(&dir.join(&f.path), &f.contents).unwrap_or_else(|e| panic!("{}: {e}", f.path));
}
