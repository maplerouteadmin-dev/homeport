use anyhow::{Context, Result, bail};
use clap::Args;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};
use swrc_formats::arc::{Arc, nrr_hashes};

#[derive(Args)]
pub(crate) struct Nros {
    /// The game's unpacked RomFS folder containing data.arc and .nrr files
    #[arg(long)]
    romfs: PathBuf,
    /// Destination for the current NROs, nros.json and nrr/ copies
    #[arg(long)]
    out: PathBuf,
}

#[derive(Serialize)]
struct NroMetadata {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    hash40: String,
    sha256: String,
    size: u64,
    build_id: String,
}

struct NrrFile {
    name: String,
    data: Vec<u8>,
}

pub(crate) fn run(args: &Nros) -> Result<()> {
    let arc_path = args.romfs.join("data.arc");
    // Homeport runs this for the games that need it; anything else has
    // nothing to extract.
    if !arc_path.is_file() {
        println!("No data.arc in {}: no NROs to extract.", args.romfs.display());
        return Ok(());
    }
    let arc = Arc::open(&arc_path).with_context(|| format!("opening {}", arc_path.display()))?;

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

    let mut registered = HashSet::new();
    for nrr in &nrrs {
        let hashes = nrr_hashes(&nrr.data).with_context(|| format!("parsing NRR `{}`", nrr.name))?;
        registered.extend(hashes);
    }

    fs::create_dir_all(&args.out).with_context(|| format!("creating {}", args.out.display()))?;
    let nrr_out = args.out.join("nrr");
    fs::create_dir_all(&nrr_out).with_context(|| format!("creating {}", nrr_out.display()))?;
    for nrr in &nrrs {
        let destination = nrr_out.join(&nrr.name);
        fs::write(&destination, &nrr.data).with_context(|| format!("writing {}", destination.display()))?;
    }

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
            hash40: format!("{:010x}", entry.hash40),
            sha256: hex::encode(digest),
            size: data.len() as u64,
            build_id: hex::encode(&data[0x40..0x60]),
        });
    }
    metadata.sort_unstable_by(|a, b| a.name.cmp(&b.name));

    let json_path = args.out.join("nros.json");
    let json = serde_json::to_vec_pretty(&metadata)?;
    fs::write(&json_path, json).with_context(|| format!("writing {}", json_path.display()))?;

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

fn read_romfs_nrrs(romfs: &Path) -> Result<Vec<NrrFile>> {
    let mut paths = Vec::new();
    collect_nrr_paths(romfs, &mut paths)?;
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .context("NRR filename is not valid UTF-8")?
                .to_owned();
            let data = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            Ok(NrrFile { name, data })
        })
        .collect()
}

fn collect_nrr_paths(directory: &Path, output: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(directory).with_context(|| format!("reading {}", directory.display()))? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_dir() {
            collect_nrr_paths(&path, output)?;
        } else if file_type.is_file()
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("nrr"))
        {
            output.push(path);
        }
    }
    Ok(())
}
