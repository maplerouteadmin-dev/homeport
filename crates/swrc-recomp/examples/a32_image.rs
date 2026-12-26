//! Loads a 32-bit program's modules with `swrc_recomp::a32::image` and
//! prints what was found (segments, symbols, relocations, imports left).
//!
//!     a32_image <base hex> <module>...   (NSO, NRO or the swrc extract ELF)

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: a32_image <base hex> <module>...");
        std::process::exit(2);
    }
    let base = u32::from_str_radix(args[1].trim_start_matches("0x"), 16).expect("base");
    let files: Vec<(String, Vec<u8>)> = args[2..]
        .iter()
        .map(|p| {
            let name = std::path::Path::new(p).file_stem().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read(p).unwrap_or_else(|e| panic!("{p}: {e}")))
        })
        .collect();
    let inputs: Vec<(String, &[u8])> = files.iter().map(|(n, b)| (n.clone(), b.as_slice())).collect();
    let img = swrc_recomp::a32::image::load_set(&inputs, base).expect("load");
    for m in &img.modules {
        println!(
            "{:<8} base {:#010x} size {:#09x} text {:#010x}-{:#010x} rodata {:#010x}-{:#010x} data {:#010x}-{:#010x}",
            m.name, m.base, m.size, m.text.0, m.text.1, m.rodata.0, m.rodata.1, m.data.0, m.data.1
        );
    }
    println!("function symbols: {}", img.symbols.len());
    println!("exports: {}", img.exports.len());
    println!("relocations applied: {}", img.relocs_applied);
    println!("relocations unhandled (type: count): {:?}", img.relocs_unhandled);
    println!("entry points from dynamic/PLT: {}", img.entry_points.len());
    println!("landing pads: {}", img.landing_pads.len());
    println!("imports left unresolved: {}", img.imports.len());
    let mut names: Vec<&str> = img.imports.iter().map(|i| i.name.as_str()).collect();
    names.sort();
    names.dedup();
    for n in names.iter().take(40) {
        println!("    {n}");
    }
    for (a, n) in img.symbols.iter().filter(|(_, n)| n.contains("nnMain") || n.as_str() == "_start" || n.contains("nninitStartup")).take(10) {
        println!("symbol {a:#010x} {n}");
    }
}
