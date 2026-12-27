//! Nintendo Switch executable code patches.
//!
//! Atmosphere and Switch emulators address an uncompressed NSO as though its
//! 0x100-byte header were followed by the in-memory text/rodata/data image.
//! Consequently IPS offsets include 0x100, while [`apply`] subtracts 0x100
//! before looking up the target byte in an NSO segment.

use crate::{Error, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};
use swrc_formats::nso::{Nso, Segment};

const NSO_HEADER_SIZE: u64 = 0x100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// Offset in the conventional uncompressed NSO image, including header.
    pub offset: u64,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Patch {
    pub file: PathBuf,
    build_id: Vec<u8>,
    pub records: Vec<Record>,
    /// SHA-256 of the file's bytes (hex), so a front end can tell whether
    /// the patches it would pass now are the ones a build was made with.
    pub sha256: String,
}

/// A patch given to the recompiler, matched or not (`code_patches` in
/// recomp_report.json).
#[derive(Clone, Debug, Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct GivenPatch {
    pub file: String,
    pub sha256: String,
    pub build_id: String,
    /// Whether its build ID matched one of the modules (else it changed
    /// nothing: it is for another game or version).
    pub applied: bool,
    /// Why it was left out although its build ID matched (bytes outside
    /// the program's code and data).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_out: Option<String>,
}

/// SHA-256 of a patch file's bytes, as in [`Patch::sha256`].
pub fn file_hash(bytes: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(bytes))
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct AppliedPatch {
    pub file: String,
    pub module: String,
    pub bytes_changed: usize,
    /// Matched but left out, and why (nothing of it applied).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_out: Option<String>,
    /// Which of the given patches (a pchtxt can hold several).
    #[serde(skip)]
    pub patch: usize,
}

fn invalid(file: &Path, message: impl std::fmt::Display) -> Error {
    Error::Patch(format!("{}: {message}", file.display()))
}

fn parse_build_id(file: &Path, text: &str) -> Result<Vec<u8>> {
    let id = text.trim();
    // Any whole number of bytes from 8 to 32, matched as a prefix of the
    // module's ID: 40 characters (the 20-byte GNU build ID, zeros after it
    // left off) is the most common, 32 and 64 are seen too, and Atmosphère
    // and the emulators take them all.
    if !(16..=64).contains(&id.len()) || id.len() % 2 != 0 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid(file, "build ID must be 16 to 64 hexadecimal characters (whole bytes)"));
    }
    hex::decode(id).map_err(|e| invalid(file, format!("invalid build ID: {e}")))
}

impl Patch {
    /// Whether this patch is for the module: its build ID with zeros after
    /// it is the module's whole 32-byte ID (as Atmosphère and Ryujinx
    /// compare them).
    pub fn matches(&self, module_id: &[u8; 32]) -> bool {
        let mut id = [0u8; 32];
        id[..self.build_id.len()].copy_from_slice(&self.build_id);
        id == *module_id
    }

    pub fn build_id_hex(&self) -> String {
        hex::encode(&self.build_id)
    }

    pub fn from_ips(file: PathBuf, bytes: &[u8]) -> Result<Self> {
        let stem = file
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| invalid(&file, "patch filename is not valid Unicode"))?;
        let build_id = parse_build_id(&file, stem)?;
        let records = parse_ips(&file, bytes)?;
        Ok(Self { file, build_id, records, sha256: file_hash(bytes) })
    }

    /// A pchtxt's patches, one per build ID it names.
    pub fn pchtxt(file: PathBuf, text: &str) -> Result<Vec<Self>> {
        let sha256 = file_hash(text.as_bytes());
        Ok(parse_pchtxt(&file, text)?
            .into_iter()
            .map(|(build_id, records)| Self { file: file.clone(), build_id, records, sha256: sha256.clone() })
            .collect())
    }

    /// A pchtxt for one build ID (an error if it names more).
    pub fn from_pchtxt(file: PathBuf, text: &str) -> Result<Self> {
        let mut all = Self::pchtxt(file.clone(), text)?;
        if all.len() != 1 {
            return Err(invalid(&file, "names more than one build ID"));
        }
        Ok(all.remove(0))
    }
}

fn take<'a>(file: &Path, bytes: &'a [u8], pos: &mut usize, count: usize) -> Result<&'a [u8]> {
    let end = pos.checked_add(count).ok_or_else(|| invalid(file, "offset overflow"))?;
    let out = bytes.get(*pos..end).ok_or_else(|| invalid(file, "truncated IPS record"))?;
    *pos = end;
    Ok(out)
}

fn be_u16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes(bytes.try_into().unwrap())
}

/// Parses classic IPS (`PATCH`/`EOF`) and IPS32 (`IPS32`/`EEOF`).
pub fn parse_ips(file: &Path, bytes: &[u8]) -> Result<Vec<Record>> {
    let (wide, mut pos) = if bytes.starts_with(b"PATCH") {
        (false, 5)
    } else if bytes.starts_with(b"IPS32") {
        (true, 5)
    } else {
        return Err(invalid(file, "expected PATCH or IPS32 header"));
    };
    let marker: &[u8] = if wide { b"EEOF" } else { b"EOF" };
    let offset_size = if wide { 4 } else { 3 };
    let mut records = Vec::new();
    loop {
        if bytes.get(pos..pos + marker.len()) == Some(marker) {
            break;
        }
        let raw_offset = take(file, bytes, &mut pos, offset_size)?;
        let offset = raw_offset.iter().fold(0u64, |v, b| (v << 8) | u64::from(*b));
        let size = be_u16(take(file, bytes, &mut pos, 2)?) as usize;
        let data = if size == 0 {
            let run = be_u16(take(file, bytes, &mut pos, 2)?) as usize;
            if run == 0 {
                return Err(invalid(file, "zero-length RLE record"));
            }
            let value = take(file, bytes, &mut pos, 1)?[0];
            vec![value; run]
        } else {
            take(file, bytes, &mut pos, size)?.to_vec()
        };
        records.push(Record { offset, data });
    }
    Ok(records)
}

fn parse_hex_u64(file: &Path, line: usize, value: &str) -> Result<u64> {
    let value = value.trim().trim_start_matches("0x").trim_start_matches("0X");
    u64::from_str_radix(value, 16).map_err(|e| invalid(file, format!("line {line}: invalid hexadecimal number: {e}")))
}

/// `@flag offset_shift`'s value: `0x…` is hexadecimal, anything else
/// decimal (as libpchtxt's and Ryujinx's readers take it), maybe negative.
fn parse_shift(file: &Path, line: usize, value: &str) -> Result<i64> {
    let bad = || invalid(file, format!("line {line}: invalid offset_shift {value:?}"));
    let v = value.trim();
    let (negative, v) = v.strip_prefix('-').map_or((false, v), |v| (true, v));
    let magnitude = match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
        Some(hex) => i64::from_str_radix(hex, 16).map_err(|_| bad())?,
        None => v.parse::<i64>().map_err(|_| bad())?,
    };
    Ok(if negative { -magnitude } else { magnitude })
}

/// A line without its `//` comment (one outside a quoted string), as
/// libpchtxt and Ryujinx cut it.
fn without_comment(line: &str) -> &str {
    let mut in_string = false;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if in_string => escaped = true,
            '"' => in_string = !in_string,
            '/' if !in_string && line[i + 1..].starts_with('/') => return line[..i].trim_end(),
            _ => {}
        }
    }
    line.trim_end()
}

/// A quoted string's bytes (after its opening `"`), with IPSwitch's escapes
/// (`\n`, `\t`, `\0`, `\\`, `\"`, ...), and the text after the closing quote.
fn parse_string(s: &str) -> Option<(Vec<u8>, &str)> {
    let mut out = Vec::new();
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, &s[i + 1..])),
            '\\' => {
                let (_, e) = chars.next()?;
                let b = match e {
                    'a' => 0x07,
                    'b' => 0x08,
                    'f' => 0x0c,
                    'n' => b'\n',
                    'r' => b'\r',
                    't' => b'\t',
                    'v' => 0x0b,
                    '0' => 0,
                    '\\' | '\'' | '"' | '?' => e as u8,
                    _ => return None,
                };
                out.push(b);
            }
            c => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    None
}

/// The patches of a pchtxt: one per build ID it names (`@nsobid-<id>`, or
/// libpchtxt's `@flag nsobid <id>`), each with the records of its enabled
/// sections. As libpchtxt and Ryujinx read it:
/// - `//` starts a comment (outside strings), also after a tag;
/// - a quoted string is written with a 0 byte after it;
/// - `@flag offset_shift` is hexadecimal with `0x`, else decimal;
/// - `@flag be` writes each hex value byte-reversed (a big-endian number),
///   `@flag le` (the default) as written. The old IPSwitch tags
///   `@little-endian`/`@big-endian` are ignored, as Ryujinx ignores them.
fn parse_pchtxt(file: &Path, text: &str) -> Result<Vec<(Vec<u8>, Vec<Record>)>> {
    let mut out: Vec<(Vec<u8>, Vec<Record>)> = Vec::new();
    let mut shift = 0i64;
    let mut enabled = false;
    let mut reversed = false;
    let start = |out: &mut Vec<(Vec<u8>, Vec<Record>)>, id: Vec<u8>| {
        if let Some(i) = out.iter().position(|(b, _)| *b == id) {
            // Named again: its records go on in the same patch.
            let again = out.remove(i);
            out.push(again);
        } else {
            out.push((id, Vec::new()));
        }
    };
    for (index, original) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line_no = index + 1;
        let full = original.trim();
        if full.is_empty() || full.starts_with('#') || full.starts_with(';') || full.starts_with("//") {
            continue;
        }
        let line = without_comment(full);
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if line.starts_with('@') {
            let tag = lower.split_whitespace().next().unwrap_or_default();
            if let Some(id) = lower.strip_prefix("@nsobid-") {
                start(&mut out, parse_build_id(file, id)?);
                enabled = false;
            } else if tag == "@enabled" {
                enabled = true;
            } else if tag == "@disabled" {
                enabled = false;
            } else if tag == "@stop" {
                break;
            } else if tag == "@flag" {
                let fields: Vec<&str> = line.split_whitespace().collect();
                match fields.get(1).map(|f| f.to_ascii_lowercase()).as_deref() {
                    Some("offset_shift") if fields.len() == 3 => shift = parse_shift(file, line_no, fields[2])?,
                    Some("be") => reversed = true,
                    Some("le") => reversed = false,
                    Some("nsobid") if fields.len() == 3 => {
                        start(&mut out, parse_build_id(file, fields[2])?);
                        enabled = false;
                    }
                    Some("nrobid") => return Err(invalid(file, format!("line {line_no}: NRO patches aren't supported"))),
                    _ => {}
                }
            }
            // Other IPSwitch metadata does not affect patch bytes.
            continue;
        }
        if !enabled {
            continue;
        }
        let records = &mut out.last_mut().ok_or_else(|| invalid(file, format!("line {line_no}: a patch before any @nsobid")))?.1;
        let (offset, rest) = line.split_once(char::is_whitespace).ok_or_else(|| invalid(file, format!("line {line_no}: missing patch bytes")))?;
        let offset = parse_hex_u64(file, line_no, offset)?
            .checked_add_signed(shift)
            .ok_or_else(|| invalid(file, format!("line {line_no}: offset overflow")))?;
        let rest = rest.trim_start();
        let data = if let Some(quoted) = rest.strip_prefix('"') {
            let (mut text, after) = parse_string(quoted).ok_or_else(|| invalid(file, format!("line {line_no}: unfinished string")))?;
            if !after.trim().is_empty() {
                return Err(invalid(file, format!("line {line_no}: unexpected text after the string")));
            }
            text.push(0);
            text
        } else {
            // One or more hex values, written one after the other.
            let mut data = Vec::new();
            for value in rest.split_whitespace() {
                if !value.len().is_multiple_of(2) || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(invalid(file, format!("line {line_no}: patch bytes must be hexadecimal byte pairs")));
                }
                let mut bytes = hex::decode(value).map_err(|e| invalid(file, format!("line {line_no}: invalid patch bytes: {e}")))?;
                if reversed {
                    bytes.reverse();
                }
                data.extend(bytes);
            }
            data
        };
        if data.is_empty() {
            return Err(invalid(file, format!("line {line_no}: empty patch")));
        }
        records.push(Record { offset, data });
    }
    if out.is_empty() {
        return Err(invalid(file, "missing @nsobid-<build id>"));
    }
    Ok(out)
}

/// Reads `.ips` and `.pchtxt` files directly inside each directory and its
/// `exefs` child, matching the layouts used by Switch emulators. Any file
/// that can't be read is an error (a front end showing what a mod holds).
pub fn read_dirs(dirs: &[PathBuf]) -> Result<Vec<Patch>> {
    let mut patches = Vec::new();
    for file in patch_files(dirs)? {
        patches.extend(read_file(file)?);
    }
    Ok(patches)
}

/// `read_dirs` for a recompile: a file (or folder) that can't be read is
/// left out and named in the second list, so one broken patch doesn't stop
/// the game being prepared with the others.
pub fn read_dirs_lenient(dirs: &[PathBuf]) -> (Vec<Patch>, Vec<String>) {
    let (mut patches, mut skipped) = (Vec::new(), Vec::new());
    for dir in dirs {
        match patch_files(std::slice::from_ref(dir)) {
            Err(e) => skipped.push(e.to_string()),
            Ok(files) => {
                for file in files {
                    match read_file(file) {
                        Ok(p) => patches.extend(p),
                        Err(e) => skipped.push(e.to_string()),
                    }
                }
            }
        }
    }
    (patches, skipped)
}

fn patch_files(dirs: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for dir in dirs {
        if !dir.is_dir() {
            return Err(invalid(dir, "patch directory does not exist"));
        }
        for candidate in [dir.clone(), dir.join("exefs")] {
            if !candidate.is_dir() {
                continue;
            }
            let entries = std::fs::read_dir(&candidate).map_err(Error::Io)?;
            let mut candidate_files = Vec::new();
            for entry in entries {
                let path = entry.map_err(Error::Io)?.path();
                let extension = path.extension().and_then(|s| s.to_str()).unwrap_or_default();
                if extension.eq_ignore_ascii_case("ips") || extension.eq_ignore_ascii_case("pchtxt") {
                    candidate_files.push(path);
                }
            }
            candidate_files.sort();
            files.extend(candidate_files);
        }
    }
    Ok(files)
}

fn read_file(file: PathBuf) -> Result<Vec<Patch>> {
    let extension = file.extension().and_then(|s| s.to_str()).unwrap_or_default();
    let bytes = std::fs::read(&file).map_err(|e| invalid(&file, e))?;
    if extension.eq_ignore_ascii_case("ips") {
        Ok(vec![Patch::from_ips(file, &bytes)?])
    } else {
        let text = std::str::from_utf8(&bytes).map_err(|e| invalid(&file, format!("pchtxt is not UTF-8: {e}")))?;
        Patch::pchtxt(file, text)
    }
}

const PAGE: u64 = 0x1000;

/// Which of the module's three segments a byte at `offset` (from the
/// module's start) belongs to as it is mapped: the stored bytes, then the
/// rest of their last page (zeros: a code cave at the end of .text is
/// still executable, rodata padding still readable), and for .data its
/// .bss after it, up to the page after that. Emulators (yuzu and its
/// successors, Ryujinx) and Atmosphère's loader patch this mapped image,
/// so patches put code and tables there. Nothing past the module's last
/// page, nothing in the header.
fn mapped_segment(nso: &Nso, offset: u64) -> Option<usize> {
    let segments = [&nso.text, &nso.rodata, &nso.data];
    for (index, segment) in segments.iter().enumerate() {
        let start = u64::from(segment.memory_offset);
        let mut end = start + segment.bytes.len() as u64;
        if index == 2 {
            end += u64::from(nso.bss_size);
        }
        let mut end = end.next_multiple_of(PAGE);
        // Never into a later segment (they can share a page when unaligned).
        for later in &segments[index + 1..] {
            let s = u64::from(later.memory_offset);
            if s > start {
                end = end.min(s);
            }
        }
        if offset >= start && offset < end {
            return Some(index);
        }
    }
    None
}

fn segment_mut(nso: &mut Nso, index: usize) -> &mut Segment {
    match index {
        0 => &mut nso.text,
        1 => &mut nso.rodata,
        _ => &mut nso.data,
    }
}

/// Applies one patch to decompressed NSO segments and returns the number of
/// bytes whose value actually changed. Bytes in a segment's page padding or
/// in .bss make the segment's stored bytes longer (zeros up to them; the
/// .bss shrinks by as much), so they are loaded as the module's initial
/// contents and code there is recompiled as part of .text. A patch with any
/// byte outside the mapped module (its header, past its last page)
/// changes nothing and says why: applying the rest could leave half a
/// patch (a branch into a code cave that isn't there).
pub fn apply(nso: &mut Nso, patch: &Patch) -> std::result::Result<usize, String> {
    // Where each byte goes, checked before anything is written.
    let mut writes: Vec<(usize, u64, u8)> = Vec::new();
    for record in &patch.records {
        for (index, value) in record.data.iter().copied().enumerate() {
            let at = record.offset.checked_add(index as u64).and_then(|o| o.checked_sub(NSO_HEADER_SIZE));
            let Some((at, segment)) = at.and_then(|o| Some((o, mapped_segment(nso, o)?))) else {
                return Err(format!(
                    "it changes bytes outside the program's code and data (at 0x{:x}), which Homeport can't apply",
                    record.offset.saturating_add(index as u64)
                ));
            };
            writes.push((segment, at, value));
        }
    }
    let mut changed = 0;
    for (segment, at, value) in writes {
        let within = (at - u64::from(segment_mut(nso, segment).memory_offset)) as usize;
        let len = segment_mut(nso, segment).bytes.len();
        if within >= len {
            // Grown to whole words, so code there decodes as instructions.
            let grown = (within + 1).next_multiple_of(4);
            if segment == 2 {
                nso.bss_size = nso.bss_size.saturating_sub((grown - len) as u32);
            }
            segment_mut(nso, segment).bytes.resize(grown, 0);
        }
        let byte = &mut segment_mut(nso, segment).bytes[within];
        if *byte != value {
            *byte = value;
            changed += 1;
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(name: &str) -> PathBuf {
        PathBuf::from(name)
    }

    #[test]
    fn parses_ips_data_and_rle() {
        let bytes = b"PATCH\x00\x01\x04\x00\x03abc\x00\x01\x10\x00\x00\x00\x04zEOF";
        let records = parse_ips(Path::new("id.ips"), bytes).unwrap();
        assert_eq!(records, vec![Record { offset: 0x104, data: b"abc".to_vec() }, Record { offset: 0x110, data: b"zzzz".to_vec() }]);
    }

    #[test]
    fn parses_ips32_eeof() {
        let bytes = b"IPS32\x01\x23\x45\x67\x00\x02xyEEOF";
        assert_eq!(parse_ips(Path::new("id.ips"), bytes).unwrap(), vec![Record { offset: 0x0123_4567, data: b"xy".to_vec() }]);
    }

    #[test]
    fn parses_pchtxt_shift_and_enabled_sections() {
        let text = "# comment\n@nsobid-00112233445566778899AABBCCDDEEFF\n@flag offset_shift 0x100\n@disabled\n10 dead\n@enabled\n20 AABB\n@disabled\n30 cc\n@stop\n@enabled\n40 dd\n";
        let patch = Patch::from_pchtxt(path("mod.pchtxt"), text).unwrap();
        assert_eq!(patch.build_id, hex::decode("00112233445566778899aabbccddeeff").unwrap());
        assert_eq!(patch.records, vec![Record { offset: 0x120, data: vec![0xaa, 0xbb] }]);
    }

    #[test]
    fn pchtxt_comments_strings_flags_as_libpchtxt_and_ryujinx() {
        let text = "@nsobid-00112233445566778899AABBCCDDEEFF // Shield 1.3.2\n\
            @flag offset_shift 256 // decimal\n\
            @enabled // 60 fps\n\
            100 AABB // mov w0, #1\n\
            200 CC DD\n\
            300 \"Hi\\n\\\"x\\\" // y\" // a string with // in it\n\
            @flag be\n\
            400 11223344 5566\n\
            @flag le\n\
            500 11223344\n\
            @little-endian\n\
            600 1122\n\
            @disabled // off\n\
            700 99\n\
            @enabled\n\
            @stop // the rest is WIP\n\
            800 99\n";
        let p = Patch::from_pchtxt(path("x.pchtxt"), text).unwrap();
        assert_eq!(
            p.records,
            vec![
                Record { offset: 0x200, data: vec![0xaa, 0xbb] },
                Record { offset: 0x300, data: vec![0xcc, 0xdd] },
                Record { offset: 0x400, data: b"Hi\n\"x\" // y\0".to_vec() },
                Record { offset: 0x500, data: vec![0x44, 0x33, 0x22, 0x11, 0x66, 0x55] },
                Record { offset: 0x600, data: vec![0x11, 0x22, 0x33, 0x44] },
                Record { offset: 0x700, data: vec![0x11, 0x22] },
            ]
        );
        assert_eq!(parse_shift(Path::new("x"), 1, "0x100").unwrap(), 0x100);
        assert_eq!(parse_shift(Path::new("x"), 1, "-0x10").unwrap(), -0x10);
        assert!(parse_shift(Path::new("x"), 1, "1f").is_err());
        for bad in ["100 \"open", "100 \"a\" junk", "100 \"\\q\"", "100 AABB # x", "100 ABC", "100"] {
            assert!(Patch::from_pchtxt(path("x.pchtxt"), &format!("@nsobid-00112233445566778899AABBCCDDEEFF\n@enabled\n{bad}\n")).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_pchtxt_for_two_builds_is_two_patches() {
        let text = "@nsobid-00112233445566778899AABBCCDDEEFF\n@enabled\n100 AA\n\
            @flag nsobid 0123456789abcdef0123456789abcdef\n@enabled\n200 BB\n\
            @nsobid-00112233445566778899AABBCCDDEEFF\n@enabled\n300 CC\n";
        let all = Patch::pchtxt(path("x.pchtxt"), text).unwrap();
        assert_eq!(all.len(), 2);
        let first = all.iter().find(|p| p.build_id_hex() == "00112233445566778899aabbccddeeff").unwrap();
        assert_eq!(first.records, vec![Record { offset: 0x100, data: vec![0xaa] }, Record { offset: 0x300, data: vec![0xcc] }]);
        let second = all.iter().find(|p| p.build_id_hex() == "0123456789abcdef0123456789abcdef").unwrap();
        assert_eq!(second.records, vec![Record { offset: 0x200, data: vec![0xbb] }]);
        assert!(Patch::from_pchtxt(path("x.pchtxt"), text).is_err(), "one patch asked for");
        assert!(Patch::pchtxt(path("x.pchtxt"), "@enabled\n100 AA\n").is_err(), "no build id");
    }

    #[test]
    fn a_broken_patch_file_is_left_out_of_a_recompile() {
        let d = std::env::temp_dir().join(format!("swrc-patch-lenient-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("exefs")).unwrap();
        std::fs::write(d.join("exefs/good.pchtxt"), "@nsobid-00112233445566778899AABBCCDDEEFF\n@enabled\n100 AABB\n").unwrap();
        std::fs::write(d.join("exefs/bad.pchtxt"), "no build id here\n").unwrap();
        std::fs::write(d.join("exefs/00112233445566778899AABBCCDDEEFF.ips"), b"PATCH\x00\x01").unwrap();
        assert!(read_dirs(std::slice::from_ref(&d)).is_err());
        let (patches, skipped) = read_dirs_lenient(&[d.clone(), d.join("missing")]);
        assert_eq!(patches.len(), 1);
        assert!(patches[0].file.ends_with("good.pchtxt"));
        assert_eq!(skipped.len(), 3, "{skipped:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn matches_short_or_full_build_id_case_independently() {
        let mut id = [0u8; 32];
        for (i, byte) in id.iter_mut().enumerate() {
            *byte = i as u8;
        }
        let short = Patch::from_pchtxt(path("x.pchtxt"), "@nsobid-000102030405060708090A0B0C0D0E0F\n").unwrap();
        let full = Patch::from_ips(path("000102030405060708090A0B0C0D0E0F101112131415161718191A1B1C1D1E1F.ips"), b"PATCHEOF").unwrap();
        // The short id is zero-filled and the whole 32 bytes compared.
        assert!(!short.matches(&id), "the module's bytes past the short id aren't zero");
        assert!(full.matches(&id));
        id[31] = 0xff;
        assert!(!full.matches(&id));
        let mut zeros = [0u8; 32];
        zeros[..16].copy_from_slice(&id[..16]);
        assert!(short.matches(&zeros));
        // The 20-byte GNU build ID as most patches name it (40 characters),
        // against a module id that is that GNU id and 12 zero bytes.
        let mut gnu_id = [0u8; 32];
        gnu_id[..20].copy_from_slice(&id[..20]);
        let gnu = Patch::from_pchtxt(path("x.pchtxt"), "@nsobid-000102030405060708090a0b0c0d0e0f10111213\n").unwrap();
        assert!(gnu.matches(&gnu_id));
        assert!(!gnu.matches(&zeros));
        assert!(Patch::from_ips(path("000102030405060708090A0B0C0D0E0F10111213.ips"), b"PATCHEOF").unwrap().matches(&gnu_id));
        assert!(Patch::from_ips(path("000102030405060708090A0B0C0D0E0F101112130000000000000000.ips"), b"PATCHEOF").unwrap().matches(&gnu_id));
        for bad in ["0001020", "00010203040506", "zz0102030405060708090a0b0c0d0e0f"] {
            assert!(Patch::from_pchtxt(path("x.pchtxt"), &format!("@nsobid-{bad}\n")).is_err(), "{bad}");
        }
    }

    #[test]
    fn applies_to_synthetic_flat_image() {
        let mut nso = Nso {
            text: Segment { memory_offset: 0, bytes: vec![0; 8] },
            rodata: Segment { memory_offset: 0x10, bytes: vec![0; 4] },
            data: Segment { memory_offset: 0x20, bytes: vec![0; 4] },
            bss_size: 0,
            module_id: [0; 32],
        };
        let patch = Patch {
            file: path("test.ips"),
            build_id: vec![0; 16],
            records: vec![Record { offset: 0x102, data: vec![1, 2] }, Record { offset: 0x111, data: vec![3, 4] }],
            sha256: String::new(),
        };
        assert_eq!(apply(&mut nso, &patch).unwrap(), 4);
        assert_eq!(&nso.text.bytes[2..4], &[1, 2]);
        assert_eq!(&nso.rodata.bytes[1..3], &[3, 4]);
        assert_eq!(apply(&mut nso, &patch).unwrap(), 0);
        // Any byte into the header or past the module's last page: the whole
        // patch is left out, nothing of it applied, not even its bytes that
        // would fit.
        for outside in [Record { offset: 0xfe, data: vec![9, 9, 5] }, Record { offset: 0x1100, data: vec![7; 4] }, Record { offset: 0x10ff, data: vec![6, 6] }] {
            let half = Patch {
                file: path("test.ips"),
                build_id: vec![0; 16],
                records: vec![Record { offset: 0x100, data: vec![0x55] }, outside],
                sha256: String::new(),
            };
            let before = nso.clone();
            assert!(apply(&mut nso, &half).is_err());
            assert_eq!(nso, before, "nothing changed");
        }
    }

    /// The 3440x1440 ultrawide patch for Animal Crossing 3.0.3 puts code in
    /// the rest of .text's last page (main 0x3f06e00, .text ends at
    /// 0x3f06df0) and a table in rodata's (0x4724200, rodata ends at
    /// 0x47241fc): applied as emulators apply it, to the mapped image.
    #[test]
    fn applies_in_page_padding_and_bss_as_the_mapped_image() {
        let mut nso = Nso {
            text: Segment { memory_offset: 0, bytes: vec![0x11; 0xdf0] },
            rodata: Segment { memory_offset: 0x1000, bytes: vec![0x22; 0x1fc] },
            data: Segment { memory_offset: 0x2000, bytes: vec![0x33; 0x930] },
            bss_size: 0x6d0,
            module_id: [0; 32],
        };
        let patch = Patch::from_pchtxt(
            path("3440x1440.pchtxt"),
            "@nsobid-00000000000000000000000000000000\n@flag offset_shift 0x100\n@enabled\n\
            0DEC EF43BEA9\n0E00 EF43BEA9\n0E04 F10B00F9\n0FFC 1F2003D5\n1200 48030000\n2930 01\n2F00 0203\n",
        )
        .unwrap();
        assert_eq!(apply(&mut nso, &patch).unwrap(), 4 + 7 + 4 + 2 + 1 + 2, "zero bytes written over zeros change nothing");
        // .text reaches the cave's last word: the recompiler decodes it as code.
        assert_eq!(nso.text.bytes.len(), 0x1000);
        assert_eq!(&nso.text.bytes[0xdec..0xdf0], &[0xef, 0x43, 0xbe, 0xa9]);
        assert_eq!(&nso.text.bytes[0xdf0..0xe00], &[0; 16], "zeros up to the cave");
        assert_eq!(&nso.text.bytes[0xe00..0xe08], &[0xef, 0x43, 0xbe, 0xa9, 0xf1, 0x0b, 0x00, 0xf9]);
        assert_eq!(nso.rodata.bytes.len(), 0x204);
        assert_eq!(&nso.rodata.bytes[0x200..], &[0x48, 0x03, 0, 0]);
        // .data grows into .bss, which shrinks by as much: same end.
        assert_eq!(nso.data.bytes.len(), 0xf04);
        assert_eq!(nso.data.bytes[0x930], 1);
        assert_eq!(&nso.data.bytes[0xf00..0xf02], &[2, 3]);
        assert_eq!(nso.data.bytes.len() as u32 + nso.bss_size, 0x930 + 0x6d0);
        // Loaded, the image has them where the emulator put them, .text
        // covers the cave, and .bss still ends where it did.
        let image = crate::image::from_module(&nso, 0x800_0000).unwrap();
        assert_eq!(image.text, (0x800_0000, 0x800_1000));
        assert!(image.in_text(0x800_0e00) && image.in_text(0x800_0ffc));
        assert_eq!(image.data.1, 0x800_2000 + 0x1000);
        assert_eq!(&image.raw[0x2f00..0x2f02], &[2, 3]);
        assert_eq!(image.raw[0x2f02], 0);
        assert_eq!(apply(&mut nso, &patch).unwrap(), 0, "again: nothing more changes");
        // Past .bss's last page, or into the header: left out.
        for bad in ["@flag offset_shift 0x100\n3000 01", "0000 01", "@flag offset_shift 0x100\n2FFF 0101"] {
            let p = Patch::from_pchtxt(path("x.pchtxt"), &format!("@nsobid-00000000000000000000000000000000\n@enabled\n{bad}\n")).unwrap();
            assert!(apply(&mut nso.clone(), &p).is_err(), "{bad}");
        }
        // Padding is never another segment's: an unaligned rodata starting
        // inside .text's last page ends .text's padding there.
        let mut tight = nso.clone();
        tight.text.bytes.truncate(0xdf0);
        tight.rodata.memory_offset = 0xe00;
        assert_eq!(mapped_segment(&tight, 0xdf8), Some(0));
        assert_eq!(mapped_segment(&tight, 0xe00), Some(1));
    }

    fn plain_nso(module_id: [u8; 32]) -> Vec<u8> {
        let parts: [&[u8]; 3] = [b"TEXTTEXT", b"RO!!", b"DATA"];
        let memory_offsets = [0u32, 0x10, 0x20];
        let mut bytes = vec![0u8; 0x100];
        bytes[..4].copy_from_slice(b"NSO0");
        bytes[0x40..0x60].copy_from_slice(&module_id);
        let mut file_offset = 0x100u32;
        for (index, part) in parts.iter().enumerate() {
            let header = 0x10 + index * 0x10;
            bytes[header..header + 4].copy_from_slice(&file_offset.to_le_bytes());
            bytes[header + 4..header + 8].copy_from_slice(&memory_offsets[index].to_le_bytes());
            bytes[header + 8..header + 12].copy_from_slice(&(part.len() as u32).to_le_bytes());
            bytes[0x60 + index * 4..0x64 + index * 4].copy_from_slice(&(part.len() as u32).to_le_bytes());
            bytes.extend_from_slice(part);
            file_offset += part.len() as u32;
        }
        bytes
    }

    #[test]
    fn image_loading_applies_only_matching_build_id() {
        let mut module_id = [0u8; 32];
        module_id[..16].copy_from_slice(&hex::decode("00112233445566778899aabbccddeeff").unwrap());
        let bytes = plain_nso(module_id);
        let matching = Patch::from_pchtxt(
            path("matching.pchtxt"),
            "@nsobid-00112233445566778899AABBCCDDEEFF\n@flag offset_shift 0x100\n@enabled\n2 AABB\n",
        )
        .unwrap();
        let other = Patch::from_pchtxt(
            path("other.pchtxt"),
            "@nsobid-FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n@enabled\n102 CC\n",
        )
        .unwrap();
        let (image, applied) = crate::image::load_set_patched(&[("main".into(), bytes.as_slice())], 0x800_0000, &[matching, other]).unwrap();
        assert_eq!(&image.raw[2..4], &[0xaa, 0xbb]);
        assert_eq!(applied, vec![AppliedPatch { file: "matching.pchtxt".into(), module: "main".into(), bytes_changed: 2, left_out: None, patch: 0 }]);
    }
}
