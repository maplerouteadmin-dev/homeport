//! Loads an executable module (NRO, NSO, or the ELF written by `swrc extract`)
//! into a flat guest-memory image at a fixed load base, applying its dynamic
//! relocations and collecting symbols.

use crate::{Error, Result, patch};
use serde::Serialize;
use std::collections::BTreeMap;
use swrc_formats::nso::{Nso, Segment};

const R_AARCH64_ABS64: u32 = 257;
const R_AARCH64_GLOB_DAT: u32 = 1025;
const R_AARCH64_JUMP_SLOT: u32 = 1026;
const R_AARCH64_RELATIVE: u32 = 1027;

#[derive(Clone, Debug, Serialize)]
pub struct Import {
    pub name: String,
    /// Guest address of the pointer slot the loader must fill.
    pub slot: u64,
    pub addend: i64,
}

/// Where one module of a multi-module program sits in the combined image.
#[derive(Clone, Debug, Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ModuleLayout {
    pub name: String,
    pub base: u64,
    pub size: u64,
    pub text: (u64, u64),
    pub rodata: (u64, u64),
    /// .data and .bss.
    pub data: (u64, u64),
    /// Loaded by the program itself at run time (an NRO given beside the
    /// NSOs: nn::ro's LoadModule maps it here), not at start.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub late: bool,
    /// A late module's module ID (NRO header 0x40..0x60, hex): how ldr:ro
    /// knows which one the program is loading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module_id: Option<String>,
}

/// Modules are placed back to back, each starting on a page boundary.
pub const MODULE_ALIGN: u64 = 0x1000;

#[derive(Clone, Debug)]
pub struct Image {
    /// Guest address of the module start.
    pub base: u64,
    /// Module bytes with relocations applied (for analysis), covering
    /// `[base, base + mem.len())`, including .bss.
    pub mem: Vec<u8>,
    /// The same bytes before relocation. This is what gets loaded at run time:
    /// the module's own startup code (crt0 / rtld) applies its relocations.
    pub raw: Vec<u8>,
    pub text: (u64, u64),
    pub rodata: (u64, u64),
    pub data: (u64, u64),
    pub entry: u64,
    /// Defined function symbols: guest address -> name.
    pub symbols: BTreeMap<u64, String>,
    /// Extra code entry points from the dynamic section (DT_INIT, DT_FINI).
    pub entry_points: Vec<u64>,
    /// The functions the loader calls when a module starts and ends: DT_INIT,
    /// DT_FINI and the entries of DT_INIT_ARRAY and DT_FINI_ARRAY.
    pub init_entries: Vec<u64>,
    /// C++ exception landing pads (from .eh_frame / LSDAs), in text.
    pub landing_pads: Vec<u64>,
    /// The dynamic relocation tables (DT_RELA, DT_JMPREL, DT_RELR), as guest
    /// address ranges `[start, end)`: data that holds module offsets, not
    /// pointers (config `scan_skips_relocs`).
    pub reloc_tables: Vec<(u64, u64)>,
    pub imports: Vec<Import>,
    pub relocs_applied: usize,
    pub relocs_unhandled: BTreeMap<u32, usize>,
    /// Guest addresses of the 8-byte slots relocations wrote (config
    /// `pointer_scan_relocated` seeds functions only from these).
    pub reloc_slots: Vec<u64>,
    /// Every module in the image, in load order.
    pub modules: Vec<ModuleLayout>,
    /// Defined dynamic symbols (functions and data): name -> guest address.
    pub exports: BTreeMap<String, u64>,
}

fn bad(msg: impl Into<String>) -> Error {
    Error::Image(msg.into())
}

fn rd32(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn rd64(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}
fn rd16(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}

/// Detects the container format and loads it at `base`.
pub fn load(bytes: &[u8], base: u64) -> Result<Image> {
    let module = if bytes.get(0x10..0x14) == Some(b"NRO0") {
        swrc_formats::nro::parse(bytes)?
    } else if bytes.get(..4) == Some(b"NSO0") {
        swrc_formats::nso::parse(bytes)?
    } else if bytes.get(..4) == Some(b"\x7fELF") {
        parse_elf(bytes)?
    } else {
        return Err(bad("unrecognised executable (expected NRO0, NSO0 or ELF)"));
    };
    from_module(&module, base)
}

/// Loads several modules (for a retail program: rtld, main, subsdk*, sdk)
/// back to back from `base`, as Horizon's loader does. Imports between the
/// modules are resolved in the analysis copy; the raw copy is left for the
/// program's own dynamic linker (rtld) to relocate at run time.
pub fn load_set(inputs: &[(String, &[u8])], base: u64) -> Result<Image> {
    Ok(load_set_patched(inputs, base, &[])?.0)
}

/// Like [`load_set`], with matching code patches applied to each decompressed
/// NSO before relocations, symbol discovery, and lifting inspect it.
pub fn load_set_patched(inputs: &[(String, &[u8])], base: u64, patches: &[patch::Patch]) -> Result<(Image, Vec<patch::AppliedPatch>)> {
    let mut parts = Vec::new();
    let mut cur = base;
    let mut matched = vec![false; patches.len()];
    let mut applied = Vec::new();
    for (name, bytes) in inputs {
        let mut img = if bytes.get(..4) == Some(b"NSO0") && !patches.is_empty() {
            let mut nso = swrc_formats::nso::parse(bytes).map_err(|e| bad(format!("module `{name}`: {e}")))?;
            for (index, code_patch) in patches.iter().enumerate() {
                if code_patch.matches(&nso.module_id) {
                    matched[index] = true;
                    let (bytes_changed, left_out) = match patch::apply(&mut nso, code_patch) {
                        Ok(n) => (n, None),
                        Err(why) => {
                            eprintln!("swrc-recomp: patch {} left out: {why}", code_patch.file.display());
                            (0, Some(why))
                        }
                    };
                    applied.push(patch::AppliedPatch {
                        file: code_patch.file.display().to_string(),
                        module: name.clone(),
                        bytes_changed,
                        left_out,
                        patch: index,
                    });
                }
            }
            from_module(&nso, cur).map_err(|e| bad(format!("module `{name}`: {e}")))?
        } else {
            load(bytes, cur).map_err(|e| bad(format!("module `{name}`: {e}")))?
        };
        img.modules[0].name = name.clone();
        // An NRO beside NSOs is one the program loads itself (nn::ro).
        if inputs.len() > 1 && bytes.get(0x10..0x14) == Some(b"NRO0") {
            img.modules[0].late = true;
            img.modules[0].module_id = bytes.get(0x40..0x60).map(|b| b.iter().map(|x| format!("{x:02x}")).collect());
        }
        cur += (img.mem.len() as u64).next_multiple_of(MODULE_ALIGN);
        parts.push(img);
    }
    for (code_patch, matched) in patches.iter().zip(matched) {
        if !matched {
            eprintln!(
                "swrc-recomp: skipping patch {}: build ID {} matches no NSO module",
                code_patch.file.display(),
                code_patch.build_id_hex()
            );
        }
    }
    let Some(first) = parts.first() else { return Err(bad("no modules given")) };
    if parts.len() == 1 {
        return Ok((parts.pop().unwrap(), applied));
    }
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
        out.reloc_tables.extend(&p.reloc_tables);
        out.relocs_applied += p.relocs_applied;
        out.reloc_slots.extend(&p.reloc_slots);
        for (k, v) in &p.relocs_unhandled {
            *out.relocs_unhandled.entry(*k).or_default() += v;
        }
        out.modules.extend(p.modules.iter().cloned());
        // Lookups search modules in load order; the first definition wins.
        for (n, a) in &p.exports {
            out.exports.entry(n.clone()).or_insert(*a);
        }
    }
    for p in &parts {
        for imp in &p.imports {
            match out.exports.get(&imp.name).copied() {
                Some(target) if out.write_u64(imp.slot - base, target.wrapping_add(imp.addend as u64)) => out.relocs_applied += 1,
                _ => out.imports.push(imp.clone()),
            }
        }
    }
    Ok((out, applied))
}

/// Reads the PT_LOAD segments of a little-endian AArch64 ELF64 as text/rodata/data.
fn parse_elf(b: &[u8]) -> Result<Nso> {
    if b.get(4) != Some(&2) || b.get(5) != Some(&1) || rd16(b, 18) != Some(183) {
        return Err(bad("ELF is not little-endian AArch64 ELF64"));
    }
    let phoff = rd64(b, 32).ok_or_else(|| bad("truncated ELF header"))? as usize;
    let phentsize = rd16(b, 54).unwrap_or(0) as usize;
    let phnum = rd16(b, 56).unwrap_or(0) as usize;
    let mut loads: Vec<(u32, Segment, u64)> = Vec::new();
    for i in 0..phnum {
        let p = phoff + i * phentsize;
        let ty = rd32(b, p).ok_or_else(|| bad("truncated program header"))?;
        if ty != 1 {
            continue;
        }
        let flags = rd32(b, p + 4).unwrap_or(0);
        let off = rd64(b, p + 8).unwrap_or(0) as usize;
        let vaddr = rd64(b, p + 16).unwrap_or(0);
        let filesz = rd64(b, p + 32).unwrap_or(0) as usize;
        let memsz = rd64(b, p + 40).unwrap_or(0);
        let data = b.get(off..off + filesz).ok_or_else(|| bad("ELF segment exceeds file"))?;
        let vaddr = u32::try_from(vaddr).map_err(|_| bad("ELF segment address too high"))?;
        loads.push((
            flags,
            Segment {
                memory_offset: vaddr,
                bytes: data.to_vec(),
            },
            memsz.saturating_sub(filesz as u64),
        ));
    }
    let pick = |want: u32| loads.iter().find(|(f, _, _)| *f == want).cloned();
    let text = pick(5).ok_or_else(|| bad("ELF has no R-X segment"))?;
    let empty = || {
        (
            0u32,
            Segment {
                memory_offset: text.1.memory_offset + text.1.bytes.len() as u32,
                bytes: Vec::new(),
            },
            0u64,
        )
    };
    let ro = pick(4).unwrap_or_else(empty);
    let data = pick(6).unwrap_or_else(empty);
    Ok(Nso {
        text: text.1,
        rodata: ro.1,
        data: data.1,
        bss_size: data.2 as u32,
        module_id: [0; 32],
    })
}

pub fn from_module(n: &Nso, base: u64) -> Result<Image> {
    let seg_end = |s: &Segment| s.memory_offset as u64 + s.bytes.len() as u64;
    let data_end = seg_end(&n.data) + n.bss_size as u64;
    let size = [seg_end(&n.text), seg_end(&n.rodata), data_end].into_iter().max().unwrap_or(0);
    if size > 1 << 32 {
        return Err(bad("module larger than 4 GiB"));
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
            size: (size).next_multiple_of(MODULE_ALIGN),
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
    img.process_dynamic();
    Ok(img)
}

impl Image {
    pub fn contains(&self, addr: u64) -> bool {
        addr >= self.base && addr - self.base < self.mem.len() as u64
    }
    pub fn in_text(&self, addr: u64) -> bool {
        self.modules.iter().any(|m| addr >= m.text.0 && addr < m.text.1)
    }
    pub fn read_u32(&self, addr: u64) -> Option<u32> {
        if !self.contains(addr) {
            return None;
        }
        rd32(&self.mem, (addr - self.base) as usize)
    }
    pub fn read_u64(&self, addr: u64) -> Option<u64> {
        if !self.contains(addr) {
            return None;
        }
        rd64(&self.mem, (addr - self.base) as usize)
    }
    fn write_u64(&mut self, off: u64, v: u64) -> bool {
        match self.mem.get_mut(off as usize..off as usize + 8) {
            Some(s) => {
                s.copy_from_slice(&v.to_le_bytes());
                self.reloc_slots.push(self.base + off);
                true
            }
            None => false,
        }
    }

    /// Finds MOD0 through the pointer at text+4, walks the dynamic section and
    /// applies relocations. Modules without MOD0 are left untouched.
    fn process_dynamic(&mut self) {
        let t = (self.text.0 - self.base) as usize;
        let Some(mod0) = rd32(&self.mem, t + 4).map(|v| t + v as usize) else {
            return;
        };
        if self.mem.get(mod0..mod0 + 4) != Some(b"MOD0") {
            return;
        }
        let Some(dyn_rel) = rd32(&self.mem, mod0 + 4) else {
            return;
        };
        let dynamic = (mod0 as i64 + dyn_rel as i32 as i64) as usize;
        let mut tags: BTreeMap<u64, u64> = BTreeMap::new();
        let mut p = dynamic;
        while let (Some(tag), Some(val)) = (rd64(&self.mem, p), rd64(&self.mem, p + 8)) {
            if tag == 0 {
                break;
            }
            tags.entry(tag).or_insert(val);
            p += 16;
        }
        let symtab = tags.get(&6).copied();
        let strtab = tags.get(&5).copied();
        let strsz = tags.get(&10).copied().unwrap_or(0);
        let syms = self.read_symbols(symtab, strtab, strsz);
        for s in &syms {
            if s.defined && s.is_func && !s.name.is_empty() {
                self.symbols.insert(self.base + s.value, s.name.clone());
            }
            if s.defined && !s.name.is_empty() {
                self.exports.entry(s.name.clone()).or_insert(self.base + s.value);
            }
        }
        let mut tables = Vec::new();
        if let (Some(&o), Some(&sz)) = (tags.get(&7), tags.get(&8)) {
            tables.push((o, sz));
        }
        if let (Some(&o), Some(&sz)) = (tags.get(&23), tags.get(&2)) {
            tables.push((o, sz));
        }
        for &(off, size) in &tables {
            self.reloc_tables.push((self.base + off, self.base + off + size));
        }
        if let (Some(&off), Some(&size)) = (tags.get(&0x24), tags.get(&0x23)) {
            self.reloc_tables.push((self.base + off, self.base + off + size));
        }
        for (off, size) in tables {
            let mut r = off as usize;
            let end = (off + size) as usize;
            while r + 24 <= end {
                let (Some(roff), Some(info), Some(add)) = (rd64(&self.mem, r), rd64(&self.mem, r + 8), rd64(&self.mem, r + 16)) else {
                    break;
                };
                r += 24;
                let ty = info as u32;
                let sym = (info >> 32) as usize;
                let addend = add as i64;
                // Lazy binding: before rtld binds a PLT slot it holds the
                // address of the PLT's first stub, which jumps to rtld's
                // resolver. Only data points there, so it is an entry point.
                if ty == R_AARCH64_JUMP_SLOT
                    && let Some(initial) = rd64(&self.raw, roff as usize)
                    && initial != 0
                {
                    self.entry_points.push(self.base.wrapping_add(initial));
                }
                let ok = match ty {
                    R_AARCH64_RELATIVE => self.write_u64(roff, self.base.wrapping_add(addend as u64)),
                    R_AARCH64_ABS64 | R_AARCH64_GLOB_DAT | R_AARCH64_JUMP_SLOT => match syms.get(sym) {
                        Some(s) if s.defined => self.write_u64(roff, self.base.wrapping_add(s.value).wrapping_add(addend as u64)),
                        Some(s) => {
                            self.imports.push(Import {
                                name: s.name.clone(),
                                slot: self.base + roff,
                                addend,
                            });
                            true
                        }
                        None => false,
                    },
                    _ => false,
                };
                if ok {
                    self.relocs_applied += 1;
                } else {
                    *self.relocs_unhandled.entry(ty).or_default() += 1;
                }
            }
        }
        // DT_RELR (0x24) / DT_RELRSZ (0x23): packed relative relocations, where
        // the addend is stored in place.
        if let (Some(&off), Some(&size)) = (tags.get(&0x24), tags.get(&0x23)) {
            let mut place = 0u64;
            let mut p = off;
            while p + 8 <= off + size {
                let Some(e) = rd64(&self.mem, p as usize) else { break };
                p += 8;
                if e & 1 == 0 {
                    place = e;
                    self.relocate_in_place(place);
                    place += 8;
                } else {
                    for i in 0..63u64 {
                        if (e >> (i + 1)) & 1 == 1 {
                            self.relocate_in_place(place + i * 8);
                        }
                    }
                    place += 63 * 8;
                }
            }
        }
        // DT_INIT / DT_FINI are code entry points.
        for tag in [0xc, 0xd] {
            if let Some(&v) = tags.get(&tag)
                && v != 0
            {
                self.entry_points.push(self.base + v);
                self.init_entries.push(self.base + v);
            }
        }
        // DT_INIT_ARRAY / DT_FINI_ARRAY (sizes DT_INIT_ARRAYSZ / DT_FINI_ARRAYSZ):
        // relocated by now, so the entries are guest addresses.
        for (tag, size) in [(0x19, 0x1b), (0x1a, 0x1c)] {
            if let (Some(&off), Some(&n)) = (tags.get(&tag), tags.get(&size)) {
                for i in 0..n / 8 {
                    if let Some(v) = rd64(&self.mem, (off + i * 8) as usize)
                        && v != 0
                        && v != u64::MAX
                    {
                        self.init_entries.push(v);
                    }
                }
            }
        }
        self.find_landing_pads(mod0);
    }

    /// Reads the exception tables MOD0 points at (.eh_frame_hdr start and end
    /// at +0x10 / +0x14, relative to MOD0) and records the landing pads that
    /// lie in this module's text. Runs after relocation, so absolute pointers
    /// in the tables hold guest addresses.
    fn find_landing_pads(&mut self, mod0: usize) {
        let rel = |o: usize| rd32(&self.mem, mod0 + o).map(|v| self.base.wrapping_add((mod0 as i64 + v as i32 as i64) as u64));
        let (Some(hdr), Some(hdr_end)) = (rel(0x10), rel(0x14)) else { return };
        if hdr_end <= hdr || !self.contains(hdr) {
            return;
        }
        let info = crate::eh::scan(&self.mem, self.base, hdr, hdr_end);
        let text = self.text;
        self.landing_pads
            .extend(info.landing_pads.into_iter().filter(|a| a.is_multiple_of(4) && *a >= text.0 && *a < text.1));
    }

    fn relocate_in_place(&mut self, off: u64) {
        match rd64(&self.mem, off as usize) {
            Some(v) if self.write_u64(off, v.wrapping_add(self.base)) => self.relocs_applied += 1,
            _ => *self.relocs_unhandled.entry(R_AARCH64_RELATIVE).or_default() += 1,
        }
    }

    fn read_symbols(&self, symtab: Option<u64>, strtab: Option<u64>, strsz: u64) -> Vec<Sym> {
        let (Some(st), Some(sr)) = (symtab, strtab) else {
            return Vec::new();
        };
        // Horizon modules place .dynstr right after .dynsym, which bounds the count.
        let count = if sr > st { (sr - st) / 24 } else { 0 };
        let strs = self.mem.get(sr as usize..(sr + strsz) as usize).unwrap_or(&[]);
        (0..count)
            .filter_map(|i| {
                let o = (st + i * 24) as usize;
                let name_off = rd32(&self.mem, o)? as usize;
                let info = *self.mem.get(o + 4)?;
                let shndx = rd16(&self.mem, o + 6)?;
                let value = rd64(&self.mem, o + 8)?;
                let name = strs
                    .get(name_off..)
                    .and_then(|s| s.split(|&c| c == 0).next())
                    .map(|s| String::from_utf8_lossy(s).into_owned())
                    .unwrap_or_default();
                Some(Sym {
                    name,
                    value,
                    defined: shndx != 0,
                    is_func: info & 0xf == 2,
                })
            })
            .collect()
    }
}

struct Sym {
    name: String,
    value: u64,
    defined: bool,
    is_func: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(b: &mut [u8], o: usize, v: &[u8]) {
        b[o..o + v.len()].copy_from_slice(v);
    }

    /// Module with MOD0, .dynamic, .dynsym/.dynstr and three relocation kinds.
    fn module() -> Vec<u8> {
        module_named("my_func", "imported")
    }

    /// The same module defining function `def` and importing `imp`.
    fn module_named(def: &str, imp: &str) -> Vec<u8> {
        let (text, ro, data) = module_parts(def, imp);
        swrc_formats::nro::build(&text, &ro, &data, 0x40)
    }

    /// (.text, .rodata, .data) of [`module_named`].
    fn module_parts(def: &str, imp: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let mut text = vec![0u8; 0x200];
        put(&mut text, 0, &0xD65F_03C0u32.to_le_bytes());
        put(&mut text, 4, &0x100u32.to_le_bytes());
        put(&mut text, 0x100, b"MOD0");
        put(&mut text, 0x104, &0x1F00u32.to_le_bytes()); // .dynamic at 0x2000
        put(&mut text, 0x180, &0xD65F_03C0u32.to_le_bytes());
        let mut ro = vec![0u8; 0xA8];
        // sym1: my_func (defined FUNC at 0x180); sym2: imported (undefined)
        put(&mut ro, 24, &1u32.to_le_bytes());
        ro[24 + 4] = 0x12;
        put(&mut ro, 24 + 6, &1u16.to_le_bytes());
        put(&mut ro, 24 + 8, &0x180u64.to_le_bytes());
        put(&mut ro, 48, &(def.len() as u32 + 2).to_le_bytes());
        ro[48 + 4] = 0x12;
        let strs = format!("\0{def}\0{imp}\0");
        put(&mut ro, 0x48, strs.as_bytes());
        let relas: [(u64, u64, u64); 3] = [(0x2100, 1027, 0x180), (0x2108, (2 << 32) | 1025, 0), (0x2110, (1 << 32) | 257, 8)];
        for (i, (o, info, add)) in relas.iter().enumerate() {
            let p = 0x60 + i * 24;
            put(&mut ro, p, &o.to_le_bytes());
            put(&mut ro, p + 8, &info.to_le_bytes());
            put(&mut ro, p + 16, &add.to_le_bytes());
        }
        let mut data = vec![0u8; 0x120];
        let tags: [(u64, u64); 6] = [(5, 0x1048), (6, 0x1000), (10, strs.len() as u64), (7, 0x1060), (8, 72), (0, 0)];
        for (i, (t, v)) in tags.iter().enumerate() {
            put(&mut data, i * 16, &t.to_le_bytes());
            put(&mut data, i * 16 + 8, &v.to_le_bytes());
        }
        (text, ro, data)
    }

    #[test]
    fn applies_relocations_and_reads_symbols() {
        let img = load(&module(), 0x10000).unwrap();
        assert_eq!(img.relocs_applied, 3);
        assert!(img.relocs_unhandled.is_empty());
        assert_eq!(img.read_u64(0x12100), Some(0x10180));
        assert_eq!(img.read_u64(0x12110), Some(0x10188));
        assert_eq!(img.symbols.get(&0x10180).map(String::as_str), Some("my_func"));
        assert_eq!(img.imports.len(), 1);
        assert_eq!(img.imports[0].name, "imported");
        assert_eq!(img.imports[0].slot, 0x12108);
        assert_eq!(img.data, (0x12000, 0x12000 + 0x120 + 0x40));
        assert!(img.in_text(0x10180) && !img.in_text(0x11000));
    }

    #[test]
    fn links_modules_placed_back_to_back() {
        let a = module_named("my_func", "b_func");
        let b = module_named("b_func", "nowhere");
        let img = load_set(&[("a".into(), &a), ("b".into(), &b)], 0x10000).unwrap();
        assert_eq!(img.modules.len(), 2);
        let (ma, mb) = (&img.modules[0], &img.modules[1]);
        assert_eq!((ma.name.as_str(), ma.base, mb.name.as_str()), ("a", 0x10000, "b"));
        assert_eq!(mb.base, ma.base + ma.size);
        assert!(mb.base.is_multiple_of(MODULE_ALIGN));
        assert_eq!(img.entry, 0x10000);
        assert!(img.in_text(mb.base + 0x180));
        // a's import of b_func resolves to b's definition; b's import stays open.
        assert_eq!(img.read_u64(ma.base + 0x2108), Some(mb.base + 0x180));
        assert_eq!(img.imports.len(), 1);
        assert_eq!(img.imports[0].name, "nowhere");
        // The raw image keeps the unrelocated bytes for the program's own rtld.
        assert_eq!(&img.raw[(mb.base - img.base) as usize..][..4], &0xD65F_03C0u32.to_le_bytes());
        assert_eq!(u64::from_le_bytes(img.raw[0x2108..0x2110].try_into().unwrap()), 0);
    }

    #[test]
    fn landing_pads_from_mod0_eh_frame_hdr_become_functions() {
        let base = 0x10000;
        let (mut text, mut ro, data) = module_parts("my_func", "imported");
        // my_func at 0x180 returns at once; its landing pad at 0x188 is only
        // reachable through the exception tables.
        put(&mut text, 0x188, &0xD65F_03C0u32.to_le_bytes());
        // Landing pads: one good, one outside .text, one misaligned.
        let (eh, hdr_len) = crate::eh::testdata::build(base + 0x1100, base + 0x180, 0x10, 0x01, None, &[8, 0x200, 6]);
        ro.resize(0x100, 0);
        ro.extend_from_slice(&eh);
        put(&mut text, 0x110, &0x1000u32.to_le_bytes());
        put(&mut text, 0x114, &(0x1000 + hdr_len as u32).to_le_bytes());
        let img = load(&swrc_formats::nro::build(&text, &ro, &data, 0x40), base).unwrap();
        assert_eq!(img.landing_pads, vec![base + 0x188]);
        let prog = crate::analyze::analyze(&img, &crate::Config::default());
        assert!(prog.functions.contains_key(&(base + 0x188)));
        assert_eq!(prog.functions[&(base + 0x180)].insns.len(), 1);
    }

    #[test]
    fn rejects_unknown_format() {
        assert!(load(&[0u8; 0x200], 0).is_err());
    }
}
