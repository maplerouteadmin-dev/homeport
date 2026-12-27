use aes::{
    Aes128,
    cipher::{BlockEncrypt, KeyInit, generic_array::GenericArray},
};
use std::{
    fs,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
use xts_mode::Xts128;

fn align(v: usize, a: usize) -> usize {
    (v + a - 1) & !(a - 1)
}
fn pfs0(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut strings = Vec::new();
    let mut names = Vec::new();
    for (name, _) in files {
        names.push(strings.len() as u32);
        strings.extend_from_slice(name.as_bytes());
        strings.push(0);
    }
    let head = 0x10 + files.len() * 0x18 + strings.len();
    let mut out = Vec::with_capacity(head + files.iter().map(|x| x.1.len()).sum::<usize>());
    out.extend_from_slice(b"PFS0");
    out.extend_from_slice(&(files.len() as u32).to_le_bytes());
    out.extend_from_slice(&(strings.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    let mut off = 0u64;
    for ((_, data), nameoff) in files.iter().zip(names) {
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&(data.len() as u64).to_le_bytes());
        out.extend_from_slice(&nameoff.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        off += data.len() as u64;
    }
    out.extend_from_slice(&strings);
    for (_, data) in files {
        out.extend_from_slice(data);
    }
    out
}
fn nso() -> Vec<u8> {
    let parts: [&[u8]; 3] = [b"TEXT", b"READONLY", b"DATA"];
    let mut out = vec![0u8; 0x100];
    out[..4].copy_from_slice(b"NSO0");
    let mut off = 0x100;
    for (i, p) in parts.iter().enumerate() {
        let h = 0x10 + i * 0x10;
        out[h..h + 4].copy_from_slice(&(off as u32).to_le_bytes());
        out[h + 4..h + 8].copy_from_slice(&((i as u32) * 0x1000).to_le_bytes());
        out[h + 8..h + 12].copy_from_slice(&(p.len() as u32).to_le_bytes());
        out[0x60 + i * 4..0x64 + i * 4].copy_from_slice(&(p.len() as u32).to_le_bytes());
        out.extend_from_slice(p);
        off += p.len();
    }
    out[0x3c..0x40].copy_from_slice(&0x20u32.to_le_bytes());
    out
}
fn romfs() -> Vec<u8> {
    let mut b = vec![0u8; 0x120];
    b[0..8].copy_from_slice(&0x50u64.to_le_bytes());
    b[0x18..0x20].copy_from_slice(&0x50u64.to_le_bytes());
    b[0x20..0x28].copy_from_slice(&0x18u64.to_le_bytes());
    b[0x38..0x40].copy_from_slice(&0x68u64.to_le_bytes());
    b[0x40..0x48].copy_from_slice(&0x28u64.to_le_bytes());
    b[0x48..0x50].copy_from_slice(&0x100u64.to_le_bytes());
    b[0x54..0x58].copy_from_slice(&u32::MAX.to_le_bytes());
    b[0x58..0x5c].copy_from_slice(&u32::MAX.to_le_bytes());
    b[0x5c..0x60].copy_from_slice(&0u32.to_le_bytes());
    b[0x6c..0x70].copy_from_slice(&u32::MAX.to_le_bytes());
    b[0x70..0x78].copy_from_slice(&0u64.to_le_bytes());
    b[0x78..0x80].copy_from_slice(&5u64.to_le_bytes());
    b[0x84..0x88].copy_from_slice(&5u32.to_le_bytes());
    b[0x88..0x8d].copy_from_slice(b"a.txt");
    b[0x100..0x105].copy_from_slice(b"hello");
    b
}
fn nca(header_key: [u8; 32], area_key: [u8; 16], content_key: [u8; 16]) -> Vec<u8> {
    let main = nso();
    let exefs = pfs0(&[("main.npdm", b"NPDM"), ("main", &main)]);
    let rom = romfs();
    let exesz = align(exefs.len(), 0x200);
    let romsz = align(rom.len(), 0x200);
    let romstart = 0xc00 + exesz;
    let total = romstart + romsz;
    let mut h = [0u8; 0xc00];
    h[0x200..0x204].copy_from_slice(b"NCA3");
    h[0x205] = 0;
    h[0x208..0x210].copy_from_slice(&(total as u64).to_le_bytes());
    h[0x210..0x218].copy_from_slice(&0x0102030405060708u64.to_le_bytes());
    h[0x240..0x244].copy_from_slice(&6u32.to_le_bytes());
    h[0x244..0x248].copy_from_slice(&((romstart / 0x200) as u32).to_le_bytes());
    h[0x250..0x254].copy_from_slice(&((romstart / 0x200) as u32).to_le_bytes());
    h[0x254..0x258].copy_from_slice(&((total / 0x200) as u32).to_le_bytes());
    h[0x402] = 1;
    h[0x403] = 2;
    h[0x404] = 1;
    h[0x440..0x448].copy_from_slice(&0u64.to_le_bytes());
    h[0x448..0x450].copy_from_slice(&(exefs.len() as u64).to_le_bytes());
    h[0x602] = 0;
    h[0x603] = 3;
    h[0x604] = 1;
    h[0x608..0x60c].copy_from_slice(b"IVFC");
    h[0x614..0x618].copy_from_slice(&2u32.to_le_bytes());
    h[0x618..0x620].copy_from_slice(&0u64.to_le_bytes());
    h[0x620..0x628].copy_from_slice(&(rom.len() as u64).to_le_bytes());
    // One level, 64 KiB blocks: the header's hash is the image's (padded
    // to a block), which `swrc extract` checks.
    h[0x628..0x62c].copy_from_slice(&16u32.to_le_bytes());
    let mut block = rom.clone();
    block.resize(1 << 16, 0);
    h[0x6c8..0x6e8].copy_from_slice(&<sha2::Sha256 as sha2::Digest>::digest(&block));
    let aes = Aes128::new(GenericArray::from_slice(&area_key));
    let mut slot = content_key;
    aes.encrypt_block(GenericArray::from_mut_slice(&mut slot));
    h[0x320..0x330].copy_from_slice(&slot);
    let xts = Xts128::new(
        Aes128::new(GenericArray::from_slice(&header_key[..16])),
        Aes128::new(GenericArray::from_slice(&header_key[16..])),
    );
    for (i, s) in h.as_chunks_mut::<0x200>().0.iter_mut().enumerate() {
        xts.encrypt_sector(s, (i as u128).to_be_bytes());
    }
    let mut out = h.to_vec();
    out.extend_from_slice(&exefs);
    out.resize(romstart, 0);
    out.extend_from_slice(&rom);
    out.resize(total, 0);
    out
}

#[test]
fn cli_extracts_synthetic_nsp() {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("swrc-roundtrip-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let hk = [0x11; 32];
    let ak = [0x22; 16];
    let ck = [0x33; 16];
    let archive = nca(hk, ak, ck);
    let nsp = pfs0(&[("program.nca", &archive)]);
    let nsp_path = root.join("game.nsp");
    let keys_path = root.join("prod.keys");
    let out = root.join("out");
    fs::write(&nsp_path, nsp).unwrap();
    fs::write(
        &keys_path,
        format!("header_key = {}\nkey_area_key_application_00 = {}\n", hex::encode(hk), hex::encode(ak)),
    )
    .unwrap();
    let bin = env!("CARGO_BIN_EXE_swrc");
    let info = Command::new(bin)
        .args(["info", "--keys"])
        .arg(&keys_path)
        .arg("--nsp")
        .arg(&nsp_path)
        .output()
        .unwrap();
    assert!(info.status.success(), "{}", String::from_utf8_lossy(&info.stderr));
    assert!(String::from_utf8_lossy(&info.stdout).contains("0102030405060708"));
    // Not a game Homeport supports: Prepare's first long step refuses it
    // before writing anything...
    let refused = Command::new(bin)
        .args(["extract", "--keys"])
        .arg(&keys_path)
        .arg("--nsp")
        .arg(&nsp_path)
        .arg("--out")
        .arg(&out)
        .env_remove("SWRC_ALLOW_UNSUPPORTED")
        .output()
        .unwrap();
    assert!(!refused.status.success());
    let err = String::from_utf8_lossy(&refused.stderr);
    assert!(err.contains("isn't supported by Homeport yet") && err.contains("only prepares the games"), "{err}");
    assert!(!out.join("exefs").exists());
    // Already by the first step of a Prepare, the space check.
    let refused = Command::new(bin)
        .args(["check-space", "--keys"])
        .arg(&keys_path)
        .arg("--nsp")
        .arg(&nsp_path)
        .arg("--out")
        .arg(&out)
        .env_remove("SWRC_ALLOW_UNSUPPORTED")
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("only prepares the games"));
    // ...unless the developer override is set.
    let status = Command::new(bin)
        .args(["extract", "--keys"])
        .arg(&keys_path)
        .arg("--nsp")
        .arg(&nsp_path)
        .arg("--out")
        .arg(&out)
        .env("SWRC_ALLOW_UNSUPPORTED", "1")
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(fs::read(out.join("exefs/main.npdm")).unwrap(), b"NPDM");
    assert_eq!(&fs::read(out.join("exefs/main.nso")).unwrap()[..4], b"NSO0");
    assert_eq!(&fs::read(out.join("exefs/main.elf")).unwrap()[..4], b"\x7fELF");
    // The game runs from romfs.bin: no browsable copy unless asked for.
    assert!(out.join("romfs.bin").is_file());
    assert!(!out.join("romfs").exists());
    assert!(out.join("meta.json").is_file());
    let run = |args: &[&str], extra: &[&std::ffi::OsStr]| {
        Command::new(bin).args(args).args(extra).env("SWRC_ALLOW_UNSUPPORTED", "1").output().unwrap()
    };
    let game: [&std::ffi::OsStr; 6] = ["--keys".as_ref(), keys_path.as_os_str(), "--nsp".as_ref(), nsp_path.as_os_str(), "--out".as_ref(), out.as_os_str()];
    // The space check says what it needs, and writes nothing.
    let check = run(&["check-space"], &game);
    assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));
    assert!(String::from_utf8_lossy(&check.stdout).contains("Disk space: this game needs about"));
    // --browse: the copy too.
    assert!(run(&["extract", "--browse"], &game).status.success());
    assert_eq!(fs::read(out.join("romfs/a.txt")).unwrap(), b"hello");
    // The shaders step reads the image in place.
    let shaders = run(&["shaders", "--check", "--romfs"], &[out.join("romfs.bin").as_os_str(), "--out".as_ref(), out.join("shader_cache").as_os_str()]);
    assert!(shaders.status.success(), "{}", String::from_utf8_lossy(&shaders.stderr));
    assert!(String::from_utf8_lossy(&shaders.stdout).contains("0 shader files"));
    // The cleanup: a dry run leaves it, the real one removes only the copy.
    let dry = run(&["remove-romfs-folder", "--dry-run", "--game"], &[out.as_os_str()]);
    assert!(String::from_utf8_lossy(&dry.stdout).contains("would free"));
    assert!(out.join("romfs/a.txt").is_file());
    assert!(run(&["remove-romfs-folder", "--game"], &[out.as_os_str()]).status.success());
    assert!(!out.join("romfs").exists() && out.join("romfs.bin").is_file());
    // A new extract removes an earlier one's copy.
    assert!(run(&["extract", "--browse"], &game).status.success());
    assert!(run(&["extract"], &game).status.success());
    assert!(!out.join("romfs").exists());
    // The same files once more (a Prepare that carries on after one that
    // stopped): what was taken out of them is kept, not copied again.
    assert!(out.join("extract.stamp").is_file());
    let written = fs::metadata(out.join("romfs.bin")).unwrap().modified().unwrap();
    let again = run(&["extract"], &game);
    assert!(again.status.success(), "{}", String::from_utf8_lossy(&again.stderr));
    let said = String::from_utf8_lossy(&again.stdout).into_owned();
    assert!(said.contains("not copied again") && said.contains("extracted title 0102030405060708"), "{said}");
    assert_eq!(fs::metadata(out.join("romfs.bin")).unwrap().modified().unwrap(), written);
    // A piece of it gone (or cut short): done again.
    fs::remove_file(out.join("exefs/main.elf")).unwrap();
    let again = run(&["extract"], &game);
    assert!(!String::from_utf8_lossy(&again.stdout).contains("not copied again"));
    assert_eq!(&fs::read(out.join("exefs/main.elf")).unwrap()[..4], b"\x7fELF");
    // Asked not to (Homeport does for a game whose last Prepare finished).
    let again = Command::new(bin).args(["extract"]).args(game).env("SWRC_ALLOW_UNSUPPORTED", "1").env("SWRC_NO_RESUME", "1").output().unwrap();
    assert!(again.status.success() && !String::from_utf8_lossy(&again.stdout).contains("not copied again"));
    // The dump replaced by another file: done again.
    let mut other = fs::read(&nsp_path).unwrap();
    other.extend_from_slice(&[0u8; 16]);
    fs::write(&nsp_path, other).unwrap();
    let again = run(&["extract"], &game);
    assert!(again.status.success(), "{}", String::from_utf8_lossy(&again.stderr));
    assert!(!String::from_utf8_lossy(&again.stdout).contains("not copied again"));
    fs::remove_dir_all(root).unwrap();
}

/// An HFS0 of (name, bytes), as game card images hold their partitions.
fn hfs0(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut strings = Vec::new();
    let mut table = Vec::new();
    let mut data = Vec::new();
    for (name, bytes) in files {
        table.extend_from_slice(&(data.len() as u64).to_le_bytes());
        table.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        table.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        table.extend_from_slice(&[0u8; 0x40 - 20]);
        strings.extend_from_slice(name.as_bytes());
        strings.push(0);
        data.extend_from_slice(bytes);
    }
    let mut b = b"HFS0".to_vec();
    b.extend_from_slice(&(files.len() as u32).to_le_bytes());
    b.extend_from_slice(&(strings.len() as u32).to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend(table);
    b.extend(strings);
    b.extend(data);
    b
}

/// A game card image whose secure partition holds `files`.
fn xci(files: &[(&str, &[u8])]) -> Vec<u8> {
    let root = hfs0(&[("update", &hfs0(&[])), ("normal", &hfs0(&[])), ("secure", &hfs0(files))]);
    let mut b = vec![0u8; 0xF000];
    b[0x100..0x104].copy_from_slice(b"HEAD");
    b[0x130..0x138].copy_from_slice(&0xF000u64.to_le_bytes());
    b.extend(root);
    b
}

#[test]
fn cli_extracts_synthetic_xci() {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("swrc-xci-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let hk = [0x11; 32];
    let ak = [0x22; 16];
    let ck = [0x33; 16];
    let image = xci(&[("program.nca", &nca(hk, ak, ck))]);
    let xci_path = root.join("game.xci");
    let keys_path = root.join("prod.keys");
    let out = root.join("out");
    fs::write(&xci_path, image).unwrap();
    fs::write(
        &keys_path,
        format!("header_key = {}\nkey_area_key_application_00 = {}\n", hex::encode(hk), hex::encode(ak)),
    )
    .unwrap();
    let bin = env!("CARGO_BIN_EXE_swrc");
    let info = Command::new(bin)
        .args(["info", "--keys"])
        .arg(&keys_path)
        .arg("--nsp")
        .arg(&xci_path)
        .output()
        .unwrap();
    assert!(info.status.success(), "{}", String::from_utf8_lossy(&info.stderr));
    assert!(String::from_utf8_lossy(&info.stdout).contains("0102030405060708"));
    let status = Command::new(bin)
        .args(["extract", "--keys"])
        .arg(&keys_path)
        .arg("--nsp")
        .arg(&xci_path)
        .arg("--out")
        .arg(&out)
        .env("SWRC_ALLOW_UNSUPPORTED", "1")
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(fs::read(out.join("exefs/main.npdm")).unwrap(), b"NPDM");
    assert!(out.join("romfs.bin").is_file() && !out.join("romfs").exists());
    fs::remove_dir_all(root).unwrap();
}

/// `swrc remove-build-files`: a dry run says how much; the real one
/// removes the C and object files and keeps what playing reads.
#[test]
fn cli_removes_build_files() {
    let bin = env!("CARGO_BIN_EXE_swrc");
    let game = std::env::temp_dir().join(format!("swrc_rbf_{}", std::process::id()));
    let _ = fs::remove_dir_all(&game);
    let r = game.join("recomp");
    fs::create_dir_all(&r).unwrap();
    let module = if cfg!(windows) { "game.dll" } else if cfg!(target_os = "macos") { "game.dylib" } else { "game.so" };
    for f in [module, "swrc_image.bin", "swrc_modules.json", "swrc_hle.json"] {
        fs::write(r.join(f), b"keep").unwrap();
    }
    fs::write(r.join("swrc_funcs_0.c"), vec![b'x'; 3000]).unwrap();
    fs::write(r.join("swrc_funcs_0.obj"), vec![0u8; 2000]).unwrap();
    let run = |extra: &[&str]| Command::new(bin).arg("remove-build-files").args(extra).arg("--game").arg(&game).output().unwrap();
    let dry = run(&["--dry-run"]);
    assert!(String::from_utf8_lossy(&dry.stdout).contains("Removing 2 build files"), "{}", String::from_utf8_lossy(&dry.stdout));
    assert!(r.join("swrc_funcs_0.c").is_file());
    let done = run(&[]);
    assert!(done.status.success());
    assert!(String::from_utf8_lossy(&done.stdout).contains("Removed 2 build files"), "{}", String::from_utf8_lossy(&done.stdout));
    assert!(!r.join("swrc_funcs_0.c").exists() && !r.join("swrc_funcs_0.obj").exists());
    for f in [module, "swrc_image.bin", "swrc_modules.json", "swrc_hle.json"] {
        assert!(r.join(f).is_file(), "{f}");
    }
    assert!(String::from_utf8_lossy(&run(&[]).stdout).contains("nothing to remove"));
    fs::remove_dir_all(&game).unwrap();
}
