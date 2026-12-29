use anyhow::{Context, Result, bail};
use clap::Args;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};
use swrc_formats::{
    arc::{Arc, nrr_hashes},
    nso, packed_nro,
    romfs::RomFs,
};

#[derive(Args)]
pub(crate) struct Nros {
    /// The game's RomFS image (romfs.bin), or an unpacked RomFS folder
    /// (romfs/ from `extract --browse`): its data.arc and .nrr files
    #[arg(long)]
    romfs: PathBuf,
    /// The game's ExeFS folder, for a game that keeps its NRO packed in
    /// `main` (default: exefs beside the RomFS)
    #[arg(long)]
    exefs: Option<PathBuf>,
    /// Destination for the current NROs, nros.json and nrr/ copies
    #[arg(long)]
    out: PathBuf,
    /// Say what went wrong and go on (for a game whose title isn't known)
    #[arg(long)]
    optional: bool,
}

#[derive(Serialize)]
struct NroMetadata {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hash40: Option<String>,
    sha256: String,
    size: u64,
    build_id: String,
}

struct NrrFile {
    name: String,
    data: Vec<u8>,
}

pub(crate) fn run(args: &Nros) -> Result<()> {
    match extract(args) {
        Err(e) if args.optional => {
            println!("No code modules taken out: {e:#}");
            Ok(())
        }
        r => r,
    }
}

fn extract(args: &Nros) -> Result<()> {
    let arc = if args.romfs.is_file() {
        // The image: its data.arc is read in place.
        let mut image = fs::File::open(&args.romfs).with_context(|| format!("opening {}", args.romfs.display()))?;
        let files = RomFs::parse(&mut image)
            .and_then(|r| r.files(&mut image))
            .with_context(|| format!("reading {}", args.romfs.display()))?;
        let Some((_, at, size)) = files.into_iter().find(|(p, _, _)| p == Path::new("data.arc")) else {
            return run_packed(args);
        };
        Arc::open_at(&args.romfs, at, size).with_context(|| format!("opening data.arc in {}", args.romfs.display()))?
    } else {
        let arc_path = args.romfs.join("data.arc");
        if !arc_path.is_file() {
            return run_packed(args);
        }
        Arc::open(&arc_path).with_context(|| format!("opening {}", arc_path.display()))?
    };

    let mut nrrs = read_romfs_nrrs(&args.romfs)?;
    if nrrs.is_empty() {
        for entry in arc.list_paths_with_ext("nrr") {
            let data = arc
                .read_hash(entry.hash40)
                .with_context(|| format!("reading archive NRR {:010x}", entry.hash40))?;
            nrrs.push(NrrFile {
                name: format!("{:010x}.nrr", entry.hash40),
                data,
            });
        }
    }
    if nrrs.is_empty() {
        bail!("no .nrr files were found in {} or data.arc", args.romfs.display());
    }

    let registered = registered_hashes(&nrrs)?;
    write_nrrs(&args.out, &nrrs)?;

    let candidates = arc.list_paths_with_ext("nro");
    if candidates.is_empty() {
        bail!("data.arc has no current entries with the .nro extension");
    }
    let candidate_count = candidates.len();
    let mut found_hashes = HashSet::new();
    let mut metadata = Vec::new();
    let mut total_bytes = 0u64;
    for entry in candidates {
        let data = arc
            .read_hash(entry.hash40)
            .with_context(|| format!("reading archive NRO {:010x}", entry.hash40))?;
        if data.get(0x10..0x14) != Some(b"NRO0") {
            continue;
        }
        if data.len() < 0x60 {
            bail!("archive file {:010x} has a truncated NRO header", entry.hash40);
        }
        let digest: [u8; 32] = Sha256::digest(&data).into();
        if !registered.contains(&digest) || !found_hashes.insert(digest) {
            continue;
        }

        let name = format!("{:010x}", entry.hash40);
        let destination = args.out.join(format!("{name}.nro"));
        fs::write(&destination, &data).with_context(|| format!("writing {}", destination.display()))?;
        total_bytes += data.len() as u64;
        metadata.push(NroMetadata {
            name,
            path: None,
            hash40: Some(format!("{:010x}", entry.hash40)),
            sha256: hex::encode(digest),
            size: data.len() as u64,
            build_id: hex::encode(&data[0x40..0x60]),
        });
    }
    metadata.sort_unstable_by(|a, b| a.name.cmp(&b.name));

    write_metadata(&args.out, &metadata)?;

    println!("Read {} NRR files with {} unique registered NRO hashes.", nrrs.len(), registered.len());
    println!(
        "Checked {candidate_count} current .nro entries and extracted {} NROs ({total_bytes} bytes) to {}.",
        metadata.len(),
        args.out.display()
    );
    let missing = registered.len().saturating_sub(found_hashes.len());
    if missing != 0 {
        println!("{missing} registered hashes were not present as current .nro files in data.arc.");
    }
    Ok(())
}

/// An .nrolz file's NRO: a big-endian size, then one LZ4 block of that size.
fn unpack_nrolz(data: &[u8]) -> Option<Vec<u8>> {
    let size = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
    let out = lz4_flex::block::decompress(data.get(4..)?, size).ok()?;
    (out.len() == size && out.get(0x10..0x14) == Some(b"NRO0")).then_some(out)
}

/// A game without a data.arc: Civilization VII has its NRO as a file of its
/// RomFS, Mario Golf: Super Rush packed in `main`. Nothing to do for a game that registers no NROs.
fn run_packed(args: &Nros) -> Result<()> {
    let nrrs = read_romfs_nrrs(&args.romfs)?;
    let registered = registered_hashes(&nrrs)?;
    if registered.is_empty() {
        println!("No data.arc or .nrr files in {}: no NROs to extract.", args.romfs.display());
        return Ok(());
    }
    let mut files = read_romfs_files(&args.romfs, "nro")?;
    // Super Mario Sunshine (Super Mario 3D All-Stars) keeps its translated
    // game code as an LZ4-compressed NRO (.nrolz: the size big-endian, then
    // one LZ4 block), which its emulator unpacks before loading it.
    for f in read_romfs_files(&args.romfs, "nrolz")? {
        if let Some(data) = unpack_nrolz(&f.data) {
            files.push(NrrFile { name: f.name, data });
        }
    }
    let loose = registered_files(files, &registered);
    if !loose.is_empty() {
        write_nrrs(&args.out, &nrrs)?;
        let mut metadata = Vec::new();
        for (name, data) in &loose {
            let destination = args.out.join(format!("{name}.nro"));
            fs::write(&destination, data).with_context(|| format!("writing {}", destination.display()))?;
            metadata.push(NroMetadata {
                name: name.clone(),
                path: None,
                hash40: None,
                sha256: hex::encode(Sha256::digest(data)),
                size: data.len() as u64,
                build_id: hex::encode(&data[0x40..0x60]),
            });
        }
        write_metadata(&args.out, &metadata)?;
        println!("Extracted {} NROs to {}.", loose.len(), args.out.display());
        if registered.len() > loose.len() {
            println!("{} other registered NROs were not found.", registered.len() - loose.len());
        }
        return Ok(());
    }
    let exefs = match &args.exefs {
        Some(p) => p.clone(),
        None => args.romfs.parent().unwrap_or(Path::new("")).join("exefs"),
    };
    let main_path = exefs.join("main.nso");
    let main = fs::read(&main_path).with_context(|| format!("reading {}", main_path.display()))?;
    let main = nso::parse(&main).with_context(|| format!("parsing {}", main_path.display()))?;
    println!("Looking for the game's code module in its main program...");
    let nro = [&main.data, &main.rodata]
        .into_iter()
        .find_map(|s| packed_nro::find(&s.bytes, |h| registered.contains(h)))
        .with_context(|| {
            format!(
                "the game has code modules of its own ({} in its .nrr files), and none was found in {}: \
                 is this a version of the game Homeport was tested with?",
                registered.len(),
                main_path.display()
            )
        })?;
    write_nrrs(&args.out, &nrrs)?;
    // Named by its module ID, as the runtime's SWRC_SAVE_NRO does.
    let name = hex::encode(nro.get(0x40..0x48).context("the NRO's header is truncated")?);
    let destination = args.out.join(format!("{name}.nro"));
    fs::write(&destination, &nro).with_context(|| format!("writing {}", destination.display()))?;
    write_metadata(
        &args.out,
        &[NroMetadata {
            name,
            path: None,
            hash40: None,
            sha256: hex::encode(Sha256::digest(&nro)),
            size: nro.len() as u64,
            build_id: hex::encode(&nro[0x40..0x60]),
        }],
    )?;
    println!("Unpacked the game's NRO ({} bytes) from its main program to {}.", nro.len(), args.out.display());
    if registered.len() > 1 {
        println!("{} other registered NROs were not found.", registered.len() - 1);
    }
    Ok(())
}

/// The NROs among `files` whose hash an NRR registers, each once, as (name
/// without extension, contents), by name.
fn registered_files(files: Vec<NrrFile>, registered: &HashSet<[u8; 32]>) -> Vec<(String, Vec<u8>)> {
    let mut seen = HashSet::new();
    let mut out: Vec<(String, Vec<u8>)> = files
        .into_iter()
        .filter(|f| f.data.len() >= 0x60 && f.data[0x10..0x14] == *b"NRO0")
        .filter(|f| {
            let digest: [u8; 32] = Sha256::digest(&f.data).into();
            registered.contains(&digest) && seen.insert(digest)
        })
        .map(|f| (Path::new(&f.name).file_stem().unwrap_or_default().to_string_lossy().into_owned(), f.data))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    // Two of one name in different folders: told apart by their module ID.
    for i in 1..out.len() {
        if out[..i].iter().any(|o| o.0.eq_ignore_ascii_case(&out[i].0)) {
            out[i].0 = format!("{}-{}", out[i].0, hex::encode(&out[i].1[0x40..0x48]));
        }
    }
    out
}

fn registered_hashes(nrrs: &[NrrFile]) -> Result<HashSet<[u8; 32]>> {
    let mut registered = HashSet::new();
    for nrr in nrrs {
        let hashes = nrr_hashes(&nrr.data).with_context(|| format!("parsing NRR `{}`", nrr.name))?;
        registered.extend(hashes);
    }
    Ok(registered)
}

/// Creates the output folder, with copies of the NRRs in nrr/.
fn write_nrrs(out: &Path, nrrs: &[NrrFile]) -> Result<()> {
    let nrr_out = out.join("nrr");
    fs::create_dir_all(&nrr_out).with_context(|| format!("creating {}", nrr_out.display()))?;
    for nrr in nrrs {
        let destination = nrr_out.join(&nrr.name);
        fs::write(&destination, &nrr.data).with_context(|| format!("writing {}", destination.display()))?;
    }
    Ok(())
}

fn write_metadata(out: &Path, metadata: &[NroMetadata]) -> Result<()> {
    let json_path = out.join("nros.json");
    fs::write(&json_path, serde_json::to_vec_pretty(metadata)?).with_context(|| format!("writing {}", json_path.display()))
}

/// The .nrr files of a RomFS folder or image.
fn read_romfs_nrrs(romfs: &Path) -> Result<Vec<NrrFile>> {
    read_romfs_files(romfs, "nrr")
}

/// Files of an image by their own names, which are written to disk.
fn named(files: Vec<(PathBuf, Vec<u8>)>) -> Result<Vec<NrrFile>> {
    files
        .into_iter()
        .map(|(path, data)| match path.file_name().and_then(|n| n.to_str()) {
            Some(n) if swrc_formats::plain_name(n) => Ok(NrrFile { name: n.to_owned(), data }),
            _ => bail!("unsafe file name `{}`", path.display()),
        })
        .collect()
}

/// The files with an extension in a RomFS folder or image.
fn read_romfs_files(romfs: &Path, ext: &str) -> Result<Vec<NrrFile>> {
    if romfs.is_file() {
        let mut image = fs::File::open(romfs).with_context(|| format!("opening {}", romfs.display()))?;
        let files = RomFs::parse(&mut image)
            .and_then(|r| r.read_with_ext(&mut image, ext))
            .with_context(|| format!("reading {}", romfs.display()))?;
        return named(files);
    }
    let mut paths = Vec::new();
    collect_paths(romfs, ext, &mut paths)?;
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .context("a filename is not valid UTF-8")?
                .to_owned();
            let data = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            Ok(NrrFile { name, data })
        })
        .collect()
}

fn collect_paths(directory: &Path, ext: &str, output: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(directory).with_context(|| format!("reading {}", directory.display()))? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_dir() {
            collect_paths(&path, ext, output)?;
        } else if file_type.is_file()
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case(ext))
        {
            output.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_names_that_are_not_plain() {
        let one = |n: &str| named(vec![(PathBuf::from("nro").join(n), vec![1])]);
        assert_eq!(one("game.nrr").unwrap()[0].name, "game.nrr");
        for bad in ["file:stream.nrr", "con.nrr", "a.nrr "] {
            assert!(one(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn keeps_registered_nros_once() {
        let nro = |fill: u8| {
            let mut d = vec![fill; 0x80];
            d[0x10..0x14].copy_from_slice(b"NRO0");
            d
        };
        let file = |name: &str, data: Vec<u8>| NrrFile { name: name.into(), data };
        let registered = HashSet::from([Sha256::digest(nro(1)).into(), Sha256::digest(nro(2)).into()]);
        let files = vec![file("b.nro", nro(2)), file("a.N.nro", nro(1)), file("copy.nro", nro(1)), file("other.nro", nro(3)), file("short.nro", vec![0; 4])];
        let names: Vec<String> = registered_files(files, &registered).into_iter().map(|f| f.0).collect();
        assert_eq!(names, ["a.N", "b"]);
    }
}
