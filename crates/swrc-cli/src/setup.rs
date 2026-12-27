//! `swrc check-setup`: what Homeport's window checks as soon as the player
//! picks a game's files, before Prepare: the keys open them, each file is
//! what it was chosen as (the game, its update, its DLC, all of the same
//! game), the version is one Homeport prepares (Prepare's own version
//! check, `check_supported`), the game's folder can be written and holds
//! files this big, and the drive has room (the disk space step's estimate).
//! It reads headers only (NCA headers, the content list, the code's build
//! ID): a second or two. `--deep` also reads every byte of every file and
//! compares it with the file's own checksum (minutes).
//!
//! Its answer is one line (`readiness::LINE`, JSON); it exits 0 whatever it
//! found. Nothing here is ever a game stats report.

use super::{CheckSpace, Common, ContentType, Loaded, NcaList, dlc_base, is_update_nca, load, open_archive, space};
use anyhow::Result;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use swrc_formats::keys::KeySet;
use swrc_profiles::readiness::{Answer, Files, Folder, Space, missing_generation};

const GB4: u64 = 4 << 30;

pub(crate) fn run(c: &CheckSpace, deep: bool) -> Result<()> {
    let answer = check(&c.extract.common, &c.extract.out, c.programs, deep);
    println!("{}", answer.line());
    Ok(())
}

fn name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

/// A browser's or a download tool's name for a file not finished yet.
fn partial_name(p: &Path) -> bool {
    let n = name(p).to_ascii_lowercase();
    [".crdownload", ".part", ".partial", ".download", ".!qb", ".tmp"].iter().any(|x| n.ends_with(x))
}

fn answer(files: Files) -> Answer {
    Answer { files, space: None, folder: Vec::new(), base_release_differs: false, damaged: None }
}

/// The newest key generation in a prod.keys (master_key_XX), by its names.
fn keys_generation(text: &str) -> Option<u8> {
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("master_key_"))
        .filter_map(|rest| u8::from_str_radix(rest.split(|c: char| c.is_whitespace() || c == '=').next()?, 16).ok())
        .max()
}

/// What a file that didn't open says about the keys, if anything.
fn key_problem(e: &anyhow::Error, file: &Path, have: Option<u8>) -> Option<Files> {
    let f = e.chain().find_map(|c| c.downcast_ref::<swrc_formats::Error>())?;
    match f {
        swrc_formats::Error::MissingKey(k) if k.starts_with("title key") => Some(Files::NoTitleKey { file: name(file) }),
        swrc_formats::Error::MissingKey(k) if k == "header_key" => Some(Files::BadKeys { why: "it has no header_key".into() }),
        swrc_formats::Error::MissingKey(k) => Some(Files::KeysTooOld { file: name(file), need: missing_generation(k), have }),
        swrc_formats::Error::Crypto(m) if m.contains("header_key") => Some(Files::BadKeys { why: "its header_key doesn't open game files".into() }),
        _ => None,
    }
}

/// The answer for these files.
pub(crate) fn check(common: &Common, out: &Path, programs: u64, deep: bool) -> Answer {
    let all: Vec<&PathBuf> = std::iter::once(&common.nsp).chain(&common.update).chain(&common.dlc).collect();
    for p in &all {
        if !p.is_file() {
            return answer(Files::Missing { file: name(p) });
        }
        if partial_name(p) {
            return answer(Files::StillCopying { file: name(p) });
        }
    }
    let sizes: Vec<Option<u64>> = all.iter().map(|p| fs::metadata(p).ok().map(|m| m.len())).collect();
    let keys_text = fs::read(&common.keys).map(|b| String::from_utf8_lossy(&b).into_owned());
    let Ok(keys_text) = keys_text else {
        return answer(Files::BadKeys { why: "the file can't be read".into() });
    };
    let have = keys_generation(&keys_text);
    let mut keys = match KeySet::from_prod_file(&common.keys) {
        Ok(k) => k,
        Err(_) => return answer(Files::BadKeys { why: "it isn't a prod.keys file".into() }),
    };
    if keys.get::<32>("header_key").is_err() {
        return answer(Files::BadKeys { why: "it has no header_key".into() });
    }
    if let Some(t) = &common.title_keys {
        let _ = keys.add_title_keys_file(t);
    }
    let open = |p: &Path| -> std::result::Result<NcaList, Files> {
        match open_archive(p, &keys) {
            Ok((_, ncas, _)) => Ok(ncas),
            Err(e) => Err(key_problem(&e, p, have).unwrap_or(Files::NotADump { file: name(p) })),
        }
    };
    // Each file where its contents belong, as Prepare takes them
    // (`sorted_roles`): a file put in the wrong place is not a problem.
    let (sorted, _) = super::sorted_roles(common, &|p| open(p).ok().map(|n| super::holds(&n)));
    let common = &sorted;
    let mut files = match classify(common, &open) {
        Ok(()) => facts(common),
        Err(f) => (f, false),
    };
    // The size changed while it was read: still being copied.
    for (p, before) in all.iter().zip(&sizes) {
        if fs::metadata(p).ok().map(|m| m.len()) != *before {
            files = (Files::StillCopying { file: name(p) }, false);
        }
    }
    let mut a = answer(files.0);
    a.base_release_differs = files.1;
    if a.files.ready() {
        let mut loaded = Vec::new();
        let mut c = clone_common(common);
        for index in 0..programs.max(1) {
            c.program = (index > 0).then_some(index).or(common.program);
            let dir = if index == 0 { out.to_path_buf() } else { out.join("programs").join(index.to_string()) };
            if let Ok(l) = load(&c) {
                loaded.push((l, dir));
            }
        }
        a.space = space_of(&mut loaded);
        a.folder = folder_problems(out, biggest(&mut loaded));
        if deep {
            a.damaged = Some(all.iter().filter(|p| !whole(p, &keys)).map(|p| name(p)).collect());
        }
    }
    a
}

fn clone_common(c: &Common) -> Common {
    Common { keys: c.keys.clone(), title_keys: c.title_keys.clone(), nsp: c.nsp.clone(), update: c.update.clone(), dlc: c.dlc.clone(), program: c.program }
}

/// Each file is what it was chosen as, and of the same game.
fn classify(common: &Common, open: &dyn Fn(&Path) -> std::result::Result<NcaList, Files>) -> std::result::Result<(), Files> {
    let base = open(&common.nsp)?;
    let program = |n: &NcaList, update: bool| n.iter().filter(|(_, n)| n.content_type == ContentType::Program && is_update_nca(n) == update).map(|(_, n)| n.program_id).min();
    let has_data = |n: &NcaList| n.iter().any(|(_, n)| matches!(n.content_type, ContentType::Data | ContentType::PublicData));
    let Some(game) = program(&base, false) else {
        return Err(if program(&base, true).is_some() {
            Files::GameIsUpdate { file: name(&common.nsp) }
        } else if has_data(&base) {
            Files::GameIsDlc { file: name(&common.nsp) }
        } else {
            Files::NotADump { file: name(&common.nsp) }
        });
    };
    let game = game & !0xFFF;
    for u in &common.update {
        let n = open(u)?;
        match program(&n, true) {
            Some(id) if id & !0xFFF != game => return Err(Files::UpdateForOtherGame { file: name(u), game, other: id & !0xFFF }),
            Some(_) => {}
            None if program(&n, false).is_some() => return Err(Files::ExtraIsGame { file: name(u) }),
            None => return Err(Files::NotADump { file: name(u) }),
        }
    }
    for d in &common.dlc {
        let n = open(d)?;
        let ids: Vec<u64> = n.iter().filter(|(_, n)| matches!(n.content_type, ContentType::Data | ContentType::PublicData)).map(|(_, n)| n.program_id).collect();
        if ids.is_empty() {
            return Err(if program(&n, false).is_some() { Files::ExtraIsGame { file: name(d) } } else { Files::NotADump { file: name(d) } });
        }
        if let Some(other) = ids.iter().map(|id| dlc_base(*id)).find(|b| *b != game) {
            return Err(Files::DlcForOtherGame { file: name(d), game, other });
        }
    }
    Ok(())
}

/// The version check, as Prepare makes it; and whether the base game's own
/// code is another release than the tested one (with an update).
fn facts(common: &Common) -> (Files, bool) {
    let Ok(mut loaded) = load(common) else {
        return (Files::NotADump { file: name(&common.nsp) }, false);
    };
    let (title, version, build) = super::version_facts(&mut loaded);
    let files = Files::from_check(title, version, build.as_deref(), loaded.update_hint.as_deref());
    let differs = loaded.update.is_some()
        && swrc_profiles::support::tested(title).and_then(|t| t.builds.iter().find(|(n, _)| *n == 0)).is_some_and(|(_, want)| {
            super::base_build_id(&mut loaded).is_ok_and(|b| !b.to_ascii_uppercase().starts_with(want))
        });
    (files, differs)
}

fn space_of(loaded: &mut [(Loaded, PathBuf)]) -> Option<Space> {
    let mut need = space::Need::default();
    for (l, out) in loaded.iter_mut() {
        need += space::estimate(l, out, false).ok()?;
    }
    let (_, out) = loaded.first()?;
    let (free, drive) = space::free_at(out)?;
    Some(Space { need: need.total(), free, drive })
}

/// The biggest single file a Prepare writes (romfs.bin, expanded).
fn biggest(loaded: &mut [(Loaded, PathBuf)]) -> u64 {
    loaded.iter_mut().filter_map(|(l, out)| space::estimate(l, out, false).ok()).map(|n| n.romfs.max(n.dlc)).max().unwrap_or(0)
}

/// Whether Prepare can write what it writes into `out`.
fn folder_problems(out: &Path, biggest: u64) -> Vec<Folder> {
    let mut v = Vec::new();
    let mut at = out.to_path_buf();
    while !at.exists() {
        match at.parent() {
            Some(p) => at = p.to_path_buf(),
            None => return v,
        }
    }
    // A test write, where Prepare writes (a folder still to be made: its
    // nearest parent).
    let probe = at.join(format!(".homeport-write-check-{}", std::process::id()));
    match fs::write(&probe, b"homeport") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
        }
        Err(e) => v.push(Folder::NotWritable { why: plain_io(&e) }),
    }
    let (fs_name, remote) = filesystem(&at);
    if fs_name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case("FAT32") || n.eq_ignore_ascii_case("FAT") || n.eq_ignore_ascii_case("vfat") || n.eq_ignore_ascii_case("msdos"))
        && biggest >= GB4
    {
        v.push(Folder::FileLimit { biggest });
    }
    if remote {
        v.push(Folder::Network);
    }
    // recomp\swrc_funcs_1234.obj and the like under it.
    let length = out.as_os_str().len();
    if cfg!(windows) && length > 200 {
        v.push(Folder::LongPath { length });
    }
    v
}

fn plain_io(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => "not allowed: read-only, or blocked by Windows Security or an antivirus".into(),
        std::io::ErrorKind::ReadOnlyFilesystem => "the drive is read-only".into(),
        std::io::ErrorKind::StorageFull => "the drive is full".into(),
        _ => "the system refused the write".into(),
    }
}

/// The drive's file system name, and whether it is a network drive.
#[cfg(windows)]
fn filesystem(path: &Path) -> (Option<String>, bool) {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetVolumePathNameW(file: *const u16, out: *mut u16, len: u32) -> i32;
        fn GetVolumeInformationW(root: *const u16, name: *mut u16, nlen: u32, serial: *mut u32, maxc: *mut u32, flags: *mut u32, fs: *mut u16, fslen: u32) -> i32;
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    let w: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut root = [0u16; 520];
    // SAFETY: NUL-terminated input, a buffer and its length.
    if unsafe { GetVolumePathNameW(w.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
        return (None, false);
    }
    let mut fs = [0u16; 64];
    let (mut serial, mut maxc, mut flags) = (0u32, 0u32, 0u32);
    // SAFETY: the root from above; out-buffers with their lengths.
    let ok = unsafe { GetVolumeInformationW(root.as_ptr(), std::ptr::null_mut(), 0, &mut serial, &mut maxc, &mut flags, fs.as_mut_ptr(), fs.len() as u32) };
    let name = (ok != 0).then(|| String::from_utf16_lossy(&fs[..fs.iter().position(|c| *c == 0).unwrap_or(0)]));
    // SAFETY: as above. 4: DRIVE_REMOTE.
    let remote = unsafe { GetDriveTypeW(root.as_ptr()) } == 4 || path.to_string_lossy().starts_with(r"\\");
    (name, remote)
}

#[cfg(not(windows))]
fn filesystem(path: &Path) -> (Option<String>, bool) {
    let Ok(o) = std::process::Command::new("df").args(["--output=fstype"]).arg(path).output() else { return (None, false) };
    let text = String::from_utf8_lossy(&o.stdout);
    let fs = text.lines().nth(1).map(|l| l.trim().to_owned());
    let remote = fs.as_deref().is_some_and(|f| ["nfs", "nfs4", "cifs", "smb3", "smbfs", "sshfs", "fuse.sshfs", "9p"].contains(&f));
    (fs, remote)
}

/// `--deep`: every NCA in the file matches its name (an NCA's name is the
/// first half of its SHA-256, in .nsp and .xci dumps alike).
fn whole(p: &Path, keys: &KeySet) -> bool {
    use sha2::{Digest, Sha256};
    let Ok((mut file, ncas, _)) = open_archive(p, keys) else { return false };
    let mut buf = vec![0u8; 8 << 20];
    for (e, _) in &ncas {
        let Some(want) = e.name.split('.').next().filter(|n| n.len() == 32 && n.bytes().all(|b| b.is_ascii_hexdigit())) else { continue };
        if file.seek(SeekFrom::Start(e.offset)).is_err() {
            return false;
        }
        let mut h = Sha256::new();
        let mut left = e.size;
        while left > 0 {
            let n = left.min(buf.len() as u64) as usize;
            if file.read_exact(&mut buf[..n]).is_err() {
                return false;
            }
            h.update(&buf[..n]);
            left -= n as u64;
        }
        if !hex::encode(&h.finalize()[..16]).eq_ignore_ascii_case(want) {
            return false;
        }
    }
    true
}

