//! Prints a 32-bit program's function symbols ("addr name") and the imports
//! left unresolved ("U name"), for matching against the runtime's HLE names.
//!
//!     a32_syms <module>...   (NSO, NRO or the swrc extract ELF)

fn main() {
    let files: Vec<(String, Vec<u8>)> = std::env::args()
        .skip(1)
        .map(|p| {
            let name = std::path::Path::new(&p).file_stem().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read(&p).unwrap_or_else(|e| panic!("{p}: {e}")))
        })
        .collect();
    let inputs: Vec<(String, &[u8])> = files.iter().map(|(n, b)| (n.clone(), b.as_slice())).collect();
    let img = swrc_recomp::a32::image::load_set(&inputs, 0x20_0000).expect("load");
    for (a, n) in &img.symbols {
        println!("{a:x} {n}");
    }
    for i in &img.imports {
        println!("U {}", i.name);
    }
}
