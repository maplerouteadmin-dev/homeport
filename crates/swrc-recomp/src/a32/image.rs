//! Loads 32-bit (AArch32) Horizon modules into a `crate::image::Image`, like
//! `crate::image` does for AArch64: segments at a load base, MOD0, the
//! ELF32 dynamic section, REL/RELA relocations and Elf32 symbols. The
//! 64-bit loader is not used for these: its dynamic-section walk assumes
//! 16-byte entries and 64-bit pointers.
//!
//! Exception landing pads come from the EHABI tables (`super::ehabi`):
//! in 32-bit modules MOD0's eh_frame_hdr fields bound `.ARM.exidx`.

use crate::image::{Image, Import, MODULE_ALIGN, ModuleLayout};
use crate::{Error, Result};
use std::collections::BTreeMap;
use swrc_formats::nso::{Nso, Segment};

pub const R_ARM_ABS32: u32 = 2;
pub const R_ARM_GLOB_DAT: u32 = 21;
pub const R_ARM_JUMP_SLOT: u32 = 22;
pub const R_ARM_RELATIVE: u32 = 23;

fn bad(msg: impl Into<String>) -> Error {
    Error::Image(msg.into())
}
fn rd16(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
fn rd32(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn rd64(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}
fn wr32(b: &mut [u8], o: u64, v: u32) -> bool {
    match b.get_mut(o as usize..o as usize + 4) {
        Some(s) => {
            s.copy_from_slice(&v.to_le_bytes());
            true
        }
        None => false,
    }
}

/// True if an NPDM (`main.npdm`) describes a 32-bit program (flags bit 0 clear).
pub fn npdm_is_32bit(npdm: &[u8]) -> bool {
    npdm.get(..4) == Some(b"META") && npdm.get(0xC).is_some_and(|f| f & 1 == 0)
}

/// Detects the container (NSO, NRO, or the ELF64 wrapper `swrc extract`
/// writes) and loads the 32-bit module at `base`.
pub fn load(bytes: &[u8], base: u32) -> Result<Image> {
    let module = if bytes.get(0x10..0x14) == Some(b"NRO0") {
        swrc_formats::nro::parse(bytes)?
    } else if bytes.get(..4) == Some(b"NSO0") {
        swrc_formats::nso::parse(bytes)?
    } else if bytes.get(..4) == Some(b"\x7fELF") {
        parse_elf_wrapper(bytes)?
    } else {
        return Err(bad("unrecognised executable (expected NRO0, NSO0 or ELF)"));
    };
    from_module(&module, base)
}

/// Loads the modules of a program (rtld, main, subsdk*, sdk) back to back
/// from `base`, resolving imports between them in the analysis copy.
pub fn load_set(inputs: &[(String, &[u8])], base: u32) -> Result<Image> {
    let mut parts = Vec::new();
    let mut cur = base as u64;
    for (name, bytes) in inputs {
        let at = u32::try_from(cur).map_err(|_| bad("modules do not fit below 4 GiB"))?;
        let mut img = load(bytes, at).map_err(|e| bad(format!("module `{name}`: {e}")))?;
        img.modules[0].name = name.clone();
        cur += (img.mem.len() as u64).next_multiple_of(MODULE_ALIGN);
        parts.push(img);
    }
    if cur > 1 << 32 {
        return Err(bad("modules do not fit below 4 GiB"));
    }
    if parts.len() == 1 {
        return Ok(parts.pop().unwrap());
    }
    let Some(first) = parts.first() else { return Err(bad("no modules given")) };
    let base = base as u64;
    let mut out = Image {
        base,
        mem: vec![0; (cur - base) as usize],
        raw: vec![0; (cur - base) as usize],
        text: first.text,
        rodata: first.rodata,
        data: first.data,
        entry: first.entry,
        symbols: BTreeMap::new(),
        entry_points: Vec::new(),
        init_entries: Vec::new(),
        landing_pads: Vec::new(),
        reloc_tables: Vec::new(),
        imports: Vec::new(),
        relocs_applied: 0,
        relocs_unhandled: BTreeMap::new(),
        reloc_slots: Vec::new(),
        modules: Vec::new(),
        exports: BTreeMap::new(),
    };
    for p in &parts {
        let o = (p.base - base) as usize;
        out.mem[o..o + p.mem.len()].copy_from_slice(&p.mem);
        out.raw[o..o + p.raw.len()].copy_from_slice(&p.raw);
        out.symbols.extend(p.symbols.iter().map(|(a, n)| (*a, n.clone())));
        out.entry_points.extend(&p.entry_points);
        out.entry_points.push(p.entry);
        out.init_entries.extend(&p.init_entries);
        out.landing_pads.extend(&p.landing_pads);
        out.relocs_applied += p.relocs_applied;
        for (k, v) in &p.relocs_unhandled {
            *out.relocs_unhandled.entry(*k).or_default() += v;
        }
        out.modules.extend(p.modules.iter().cloned());
        for (n, a) in &p.exports {
            out.exports.entry(n.clone()).or_insert(*a);
        }
    }
    for p in &parts {
        for imp in &p.imports {
            match out.exports.get(&imp.name).copied() {
                Some(target) if wr32(&mut out.mem, imp.slot - base, (target as u32).wrapping_add(imp.addend as u32)) => {
                    out.relocs_applied += 1
                }
                _ => out.imports.push(imp.clone()),
            }
        }
    }
    Ok(out)
}

/// The PT_LOAD segments of the ELF64 file `swrc extract` writes around an
/// NSO's segments (it does so for 32-bit modules too).
fn parse_elf_wrapper(b: &[u8]) -> Result<Nso> {
    if b.get(4) != Some(&2) || b.get(5) != Some(&1) {
        return Err(bad("expected the little-endian ELF64 wrapper of swrc extract"));
    }
    let phoff = rd64(b, 32).ok_or_else(|| bad("truncated ELF header"))? as usize;
    let phentsize = rd16(b, 54).unwrap_or(0) as usize;
    let phnum = rd16(b, 56).unwrap_or(0) as usize;
    let mut loads: Vec<(u32, Segment, u64)> = Vec::new();
    for i in 0..phnum {
        let p = phoff + i * phentsize;
        if rd32(b, p) != Some(1) {
            continue;
        }
        let flags = rd32(b, p + 4).unwrap_or(0);
        let off = rd64(b, p + 8).unwrap_or(0) as usize;
        let vaddr = u32::try_from(rd64(b, p + 16).unwrap_or(0)).map_err(|_| bad("segment address too high"))?;
        let filesz = rd64(b, p + 32).unwrap_or(0) as usize;
        let memsz = rd64(b, p + 40).unwrap_or(0);
        let data = b.get(off..off + filesz).ok_or_else(|| bad("ELF segment exceeds file"))?;
        loads.push((flags, Segment { memory_offset: vaddr, bytes: data.to_vec() }, memsz.saturating_sub(filesz as u64)));
    }
    let pick = |want: u32| loads.iter().find(|(f, _, _)| *f == want).cloned();
    let text = pick(5).ok_or_else(|| bad("ELF has no R-X segment"))?;
    let end = text.1.memory_offset + text.1.bytes.len() as u32;
    let empty = || (0u32, Segment { memory_offset: end, bytes: Vec::new() }, 0u64);
    let ro = pick(4).unwrap_or_else(empty);
    let data = pick(6).unwrap_or_else(empty);
    Ok(Nso { text: text.1, rodata: ro.1, data: data.1, bss_size: data.2 as u32, module_id: [0; 32] })
}

pub fn from_module(n: &Nso, base: u32) -> Result<Image> {
    let base = base as u64;
    let seg_end = |s: &Segment| s.memory_offset as u64 + s.bytes.len() as u64;
    let data_end = seg_end(&n.data) + n.bss_size as u64;
    let size = [seg_end(&n.text), seg_end(&n.rodata), data_end].into_iter().max().unwrap_or(0);
    if base + size > 1 << 32 {
        return Err(bad("module does not fit below 4 GiB"));
    }
    let mut mem = vec![0u8; size as usize];
    for s in [&n.text, &n.rodata, &n.data] {
        let o = s.memory_offset as usize;
        mem[o..o + s.bytes.len()].copy_from_slice(&s.bytes);
    }
    let range = |s: &Segment, extra: u64| (base + s.memory_offset as u64, base + seg_end(s) + extra);
    let mut img = Image {
        base,
        text: range(&n.text, 0),
        rodata: range(&n.rodata, 0),
        data: range(&n.data, n.bss_size as u64),
        entry: base + n.text.memory_offset as u64,
        symbols: BTreeMap::new(),
        entry_points: Vec::new(),
        init_entries: Vec::new(),
        landing_pads: Vec::new(),
        reloc_tables: Vec::new(),
        imports: Vec::new(),
        relocs_applied: 0,
        relocs_unhandled: BTreeMap::new(),
        reloc_slots: Vec::new(),
        modules: vec![ModuleLayout {
            name: "main".into(),
            base,
            size: size.next_multiple_of(MODULE_ALIGN),
            text: range(&n.text, 0),
            rodata: range(&n.rodata, 0),
            data: range(&n.data, n.bss_size as u64),
            late: false,
            module_id: None,
        }],
        exports: BTreeMap::new(),
        raw: mem.clone(),
        mem,
    };
    process_dynamic(&mut img);
    Ok(img)
}

struct Sym {
    name: String,
    value: u32,
    defined: bool,
    is_func: bool,
}

/// MOD0 (through the offset at text+4) -> dynamic section -> symbols and
/// relocations. Offsets in the dynamic section are module-relative.
fn process_dynamic(img: &mut Image) {
    let t = (img.text.0 - img.base) as usize;
    let Some(mod0) = rd32(&img.mem, t + 4).map(|v| t + v as usize) else { return };
    if img.mem.get(mod0..mod0 + 4) != Some(b"MOD0") {
        return;
    }
    let Some(dyn_rel) = rd32(&img.mem, mod0 + 4) else { return };
    let dynamic = (mod0 as i64 + dyn_rel as i32 as i64) as usize;
    let mut tags: BTreeMap<u32, u32> = BTreeMap::new();
    let mut p = dynamic;
    while let (Some(tag), Some(val)) = (rd32(&img.mem, p), rd32(&img.mem, p + 4)) {
        if tag == 0 {
            break;
        }
        tags.entry(tag).or_insert(val);
        p += 8;
    }
    let syms = read_symbols(img, tags.get(&6).copied(), tags.get(&5).copied(), tags.get(&10).copied().unwrap_or(0));
    for s in &syms {
        if s.defined && s.is_func && !s.name.is_empty() {
            img.symbols.insert(img.base + s.value as u64, s.name.clone());
        }
        if s.defined && !s.name.is_empty() {
            img.exports.entry(s.name.clone()).or_insert(img.base + s.value as u64);
        }
    }
    // (offset, size, entry size): DT_REL/DT_RELSZ, DT_RELA/DT_RELASZ, and
    // DT_JMPREL/DT_PLTRELSZ in the format DT_PLTREL names.
    let mut tables = Vec::new();
    if let (Some(&o), Some(&sz)) = (tags.get(&17), tags.get(&18)) {
        tables.push((o, sz, 8));
    }
    if let (Some(&o), Some(&sz)) = (tags.get(&7), tags.get(&8)) {
        tables.push((o, sz, 12));
    }
    if let (Some(&o), Some(&sz)) = (tags.get(&23), tags.get(&2)) {
        tables.push((o, sz, if tags.get(&20) == Some(&7) { 12 } else { 8 }));
    }
    let base = img.base as u32;
    for (off, size, ent) in tables {
        let mut r = off as usize;
        let end = (off + size) as usize;
        while r + ent <= end {
            let (Some(roff), Some(info)) = (rd32(&img.mem, r), rd32(&img.mem, r + 4)) else { break };
            // REL: the addend is the word in place (before relocation).
            let addend = if ent == 12 { rd32(&img.mem, r + 8) } else { rd32(&img.raw, roff as usize) }.unwrap_or(0);
            r += ent;
            let ty = info & 0xFF;
            let sym = (info >> 8) as usize;
            // Before rtld binds a PLT slot it holds the address of PLT0
            // (module-relative), which jumps to the resolver.
            if ty == R_ARM_JUMP_SLOT
                && let Some(initial) = rd32(&img.raw, roff as usize)
                && initial != 0
            {
                img.entry_points.push(img.base + initial as u64);
            }
            let ok = match ty {
                R_ARM_RELATIVE => wr32(&mut img.mem, roff as u64, base.wrapping_add(addend)),
                R_ARM_ABS32 | R_ARM_GLOB_DAT | R_ARM_JUMP_SLOT => {
                    // ABS32 adds the addend; GLOB_DAT/JUMP_SLOT are S
                    // (with RELA they carry an explicit one).
                    let a = if ty == R_ARM_ABS32 || ent == 12 { addend } else { 0 };
                    match syms.get(sym) {
                        Some(s) if s.defined => wr32(&mut img.mem, roff as u64, base.wrapping_add(s.value).wrapping_add(a)),
                        Some(s) => {
                            img.imports.push(Import { name: s.name.clone(), slot: img.base + roff as u64, addend: a as i32 as i64 });
                            true
                        }
                        None => false,
                    }
                }
                _ => false,
            };
            if ok {
                img.relocs_applied += 1;
            } else {
                *img.relocs_unhandled.entry(ty).or_default() += 1;
            }
        }
    }
    // DT_INIT / DT_FINI are code entry points.
    for tag in [0xc, 0xd] {
        if let Some(&v) = tags.get(&tag)
            && v != 0
        {
            img.entry_points.push(img.base + v as u64);
            img.init_entries.push(img.base + v as u64);
        }
    }
    // What the loader calls when the module starts and ends: DT_INIT_ARRAY
    // and DT_FINI_ARRAY (relocated pointers), for `unused_modules`.
    for (at, size) in [(25u32, 27u32), (26, 28)] {
        if let (Some(&o), Some(&n)) = (tags.get(&at), tags.get(&size)) {
            for k in 0..n / 4 {
                if let Some(v) = rd32(&img.mem, o as usize + 4 * k as usize)
                    && v != 0
                {
                    img.init_entries.push(v as u64);
                }
            }
        }
    }
    let rel = |o: usize| rd32(&img.mem, mod0 + o).map(|v| (mod0 as i64 + v as i32 as i64) as u64);
    if let (Some(lo), Some(hi)) = (rel(0x10), rel(0x14))
        && hi > lo
    {
        let info = super::ehabi::scan(&img.raw, lo, hi);
        let text = img.text;
        img.landing_pads.extend(
            info.landing_pads.into_iter().map(|o| img.base + o).filter(|a| a.is_multiple_of(4) && *a >= text.0 && *a < text.1),
        );
    }
}

fn read_symbols(img: &Image, symtab: Option<u32>, strtab: Option<u32>, strsz: u32) -> Vec<Sym> {
    let (Some(st), Some(sr)) = (symtab, strtab) else { return Vec::new() };
    // Horizon modules place .dynstr right after .dynsym, which bounds the count.
    let count = if sr > st { (sr - st) / 16 } else { 0 };
    let strs = img.mem.get(sr as usize..(sr + strsz) as usize).unwrap_or(&[]);
    (0..count)
        .filter_map(|i| {
            let o = (st + i * 16) as usize;
            let name_off = rd32(&img.mem, o)? as usize;
            let value = rd32(&img.mem, o + 4)?;
            let info = *img.mem.get(o + 12)?;
            let shndx = rd16(&img.mem, o + 14)?;
            let name = strs
                .get(name_off..)
                .and_then(|s| s.split(|&c| c == 0).next())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .unwrap_or_default();
            Some(Sym { name, value, defined: shndx != 0, is_func: info & 0xF == 2 })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny module: text with MOD0, a dynamic section, two symbols and
    /// REL relocations (RELATIVE, ABS32 to a defined symbol, JUMP_SLOT to
    /// an undefined one).
    #[test]
    fn rel_relocations() {
        let mut m = vec![0u8; 0x400];
        let put = |m: &mut Vec<u8>, o: usize, v: u32| m[o..o + 4].copy_from_slice(&v.to_le_bytes());
        put(&mut m, 4, 0x10); // MOD0 offset
        m[0x10..0x14].copy_from_slice(b"MOD0");
        put(&mut m, 0x14, 0x100 - 0x10); // dynamic, relative to MOD0
        let dynamic = [(6u32, 0x200u32), (5, 0x240), (10, 0x20), (17, 0x300), (18, 16), (23, 0x310), (2, 8), (20, 17)];
        for (i, (t, v)) in dynamic.iter().enumerate() {
            put(&mut m, 0x100 + 8 * i, *t);
            put(&mut m, 0x104 + 8 * i, *v);
        }
        // symbols: 0 = null, 1 = "f" defined func at 0x80, 2 = "imp" undefined
        put(&mut m, 0x210, 1);
        put(&mut m, 0x214, 0x80);
        m[0x21C] = 0x12;
        m[0x21E] = 1;
        put(&mut m, 0x220, 3);
        m[0x22C] = 0x12;
        m[0x241..0x243].copy_from_slice(b"f\0");
        m[0x243..0x247].copy_from_slice(b"imp\0");
        // REL: RELATIVE at 0x380 (addend 0x44 in place), ABS32 "f" at 0x384 (+4)
        put(&mut m, 0x300, 0x380);
        put(&mut m, 0x304, R_ARM_RELATIVE);
        put(&mut m, 0x308, 0x384);
        put(&mut m, 0x30C, 1 << 8 | R_ARM_ABS32);
        put(&mut m, 0x380, 0x44);
        put(&mut m, 0x384, 4);
        // JMPREL: JUMP_SLOT "imp" at 0x388
        put(&mut m, 0x310, 0x388);
        put(&mut m, 0x314, 2 << 8 | R_ARM_JUMP_SLOT);
        let n = Nso {
            text: Segment { memory_offset: 0, bytes: m[..0x100].to_vec() },
            rodata: Segment { memory_offset: 0x100, bytes: m[0x100..0x380].to_vec() },
            data: Segment { memory_offset: 0x380, bytes: m[0x380..].to_vec() },
            bss_size: 0,
            module_id: [0; 32],
        };
        let img = from_module(&n, 0x20_0000).unwrap();
        assert_eq!(img.read_u32(0x20_0380), Some(0x20_0044));
        assert_eq!(img.read_u32(0x20_0384), Some(0x20_0084));
        assert_eq!(img.symbols.get(&0x20_0080).map(String::as_str), Some("f"));
        assert_eq!(img.imports.len(), 1);
        assert_eq!((img.imports[0].name.as_str(), img.imports[0].slot), ("imp", 0x20_0388));
        assert_eq!(img.relocs_applied, 3);
        assert!(img.relocs_unhandled.is_empty());
    }
}
