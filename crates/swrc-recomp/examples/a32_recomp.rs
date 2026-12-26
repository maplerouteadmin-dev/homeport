//! Recompiles a 32-bit program's modules to C with the A32 path
//! (`swrc_recomp::a32`), and prints what was found.
//!
//!     a32_recomp <out dir | -> <module>...    (`-`: analysis only, no files)

use std::collections::BTreeMap;
use swrc_recomp::a32::{analyze, emit, image, lift::Flow};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: a32_recomp <out dir | -> <module>...");
        std::process::exit(2);
    }
    let files: Vec<(String, Vec<u8>)> = args[2..]
        .iter()
        .map(|p| {
            let name = std::path::Path::new(p).file_stem().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read(p).unwrap_or_else(|e| panic!("{p}: {e}")))
        })
        .collect();
    let inputs: Vec<(String, &[u8])> = files.iter().map(|(n, b)| (n.clone(), b.as_slice())).collect();
    let t0 = std::time::Instant::now();
    let img = image::load_set(&inputs, 0x20_0000).expect("load");
    let prog = analyze::analyze(&img, &swrc_recomp::Config::default());
    let insns = prog.instruction_count();
    let text: u64 = img.modules.iter().map(|m| (m.text.1 - m.text.0) / 4).sum();
    println!("analysis: {:.1}s", t0.elapsed().as_secs_f64());
    println!("functions: {}", prog.functions.len());
    println!("instructions: {insns} ({:.1}% of {text} text words)", 100.0 * insns as f64 / text as f64);
    let mut distinct = std::collections::BTreeSet::new();
    for f in prog.functions.values() {
        distinct.extend(f.insns.keys().copied());
    }
    println!("distinct instruction addresses: {} ({:.2}x duplication)", distinct.len(), insns as f64 / distinct.len().max(1) as f64);
    // Which starts lie inside another function (code lifted twice).
    let mut inside: BTreeMap<&str, usize> = BTreeMap::new();
    let mut owner: BTreeMap<u64, u64> = BTreeMap::new();
    for f in prog.functions.values() {
        for a in f.insns.keys() {
            if *a != f.start {
                owner.entry(*a).or_insert(f.start);
            }
        }
    }
    let pads: std::collections::BTreeSet<u64> = img.landing_pads.iter().copied().collect();
    let mut big: Vec<(usize, u64)> = Vec::new();
    for f in prog.functions.values() {
        if owner.contains_key(&f.start) {
            let kind = if img.symbols.contains_key(&f.start) {
                "symbol"
            } else if pads.contains(&f.start) {
                "landing pad"
            } else if img.entry_points.contains(&f.start) {
                "entry point"
            } else {
                "other (BL target, pointer, tail)"
            };
            *inside.entry(kind).or_default() += 1;
            big.push((f.insns.len(), f.start));
        }
    }
    println!("starts inside another function: {inside:?}");
    big.sort();
    big.reverse();
    let dup: usize = big.iter().map(|b| b.0).sum();
    println!("  their instructions: {dup}; largest: {:x?}", &big[..big.len().min(8)]);
    let unimpl = prog.unimpl_counts();
    let total: usize = unimpl.values().sum();
    println!("unsupported: {total} ({:.4}%)", 100.0 * total as f64 / insns.max(1) as f64);
    let mut by: Vec<_> = unimpl.iter().collect();
    by.sort_by(|a, b| b.1.cmp(a.1));
    for (k, v) in by.iter().take(15) {
        let eg: Vec<String> = prog
            .functions
            .values()
            .flat_map(|f| f.insns.iter().filter(|(_, l)| l.unimpl == Some(**k)).map(|(a, l)| format!("{a:x}:{:08x}", l.word)))
            .take(4)
            .collect();
        println!("    {v:>7} {k}  e.g. {}", eg.join(" "));
    }
    let tables: usize = prog.functions.values().map(|f| f.jump_tables.len()).sum();
    let ijumps: usize = prog.functions.values().map(|f| f.insns.values().filter(|l| l.flow == Flow::IndirectJump).count()).sum();
    println!("computed jumps: {ijumps}, switch tables found: {tables}, unresolved: {}", prog.unresolved_indirect_jumps.len());
    // The unresolved ones by instruction shape (word with registers masked).
    let mut shapes: BTreeMap<u32, (usize, u64)> = BTreeMap::new();
    for a in &prog.unresolved_indirect_jumps {
        let w = img.read_u32(*a).unwrap_or(0);
        let e = shapes.entry(w & 0x0FF0_0FF0).or_insert((0, *a));
        e.0 += 1;
    }
    let mut sh: Vec<_> = shapes.into_iter().collect();
    sh.sort_by(|a, b| b.1.0.cmp(&a.1.0));
    for (s, (n, a)) in sh.iter().take(12) {
        println!("    {n:>6} x{s:08x}  e.g. {a:#x}: {:08x}", img.read_u32(*a).unwrap_or(0));
    }
    if let Some(path) = std::env::var_os("SWRC_A32_TABLES") {
        let mut t = String::new();
        for f in prog.functions.values() {
            for (a, ts) in &f.jump_tables {
                t += &format!("{a:x} {}\n", ts.len());
            }
        }
        std::fs::write(path, t).unwrap();
    }
    // The unresolved computed jumps with their function's code around them
    // and the branches into that code (for looking at with a disassembler):
    // lines "J <jump> <function>", then "<addr> <word> [<- from...]".
    if let Some(path) = std::env::var_os("SWRC_A32_UNRESOLVED") {
        let mut t = String::new();
        for f in prog.functions.values() {
            for (&a, l) in &f.insns {
                if l.flow != Flow::IndirectJump || f.jump_tables.contains_key(&a) {
                    continue;
                }
                t += &format!("J {a:x} {:x}\n", f.start);
                let mut from: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
                for (&b, lb) in &f.insns {
                    if let Flow::Branch(tg) = lb.flow {
                        from.entry(tg as u64).or_default().push(b);
                    }
                }
                for (&b, lb) in f.insns.range(a.saturating_sub(4 * 40)..=a + 8) {
                    let fr: Vec<String> = from.get(&b).map(|v| v.iter().map(|x| format!("{x:x}")).collect()).unwrap_or_default();
                    t += &format!("{b:x} {:08x} {}\n", lb.word, fr.join(" "));
                }
                // The blocks branching in, 12 instructions each.
                let lo = a.saturating_sub(4 * 40);
                let srcs: Vec<u64> = from.range(lo..=a).flat_map(|(_, v)| v.iter().copied()).filter(|s| *s < lo || *s > a).collect();
                for s in srcs {
                    t += &format!("P {s:x}\n");
                    for (&b, lb) in f.insns.range(s.saturating_sub(4 * 12)..=s) {
                        t += &format!("{b:x} {:08x}\n", lb.word);
                    }
                }
            }
        }
        std::fs::write(path, t).unwrap();
    }
    if args[1] != "-" {
        let dir = std::path::Path::new(&args[1]);
        std::fs::create_dir_all(dir).unwrap();
        let t1 = std::time::Instant::now();
        let (files, streamed) = emit::generate(&prog, &img, 20_000, Some(dir)).expect("emit");
        for f in &files {
            emit::write_file(dir, f);
        }
        let c_bytes: u64 = streamed.iter().map(|(_, n)| n).sum();
        println!("C: {} function files, {:.1} MB, in {:.1}s", streamed.len(), c_bytes as f64 / 1e6, t1.elapsed().as_secs_f64());
    }
}
