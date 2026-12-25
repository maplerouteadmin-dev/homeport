//! Debugging: write the GPU's render targets out as images.
//!
//! `SWRC_DUMP_TARGETS=N` makes the Nth presented frame write every colour
//! image that has been rendered to (G-buffers, lighting, post-processing...)
//! to `targets/`, tone-mapped to 8 bits per channel, so a frame can be
//! followed pass by pass.

use super::backend::Backend;
use crate::display::Frame;
use crate::memory::GuestMemory;

fn half(h: u16) -> f32 {
    let (s, e, m) = ((h >> 15) as u32, ((h >> 10) & 0x1F) as i32, (h & 0x3FF) as f32);
    let v = match e {
        0 => m / 1024.0 * 2f32.powi(-14),
        31 if m != 0.0 => f32::NAN,
        31 => f32::INFINITY,
        _ => (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    };
    if s == 1 { -v } else { v }
}

/// Unsigned 11/10-bit floats (R11G11B10F): 5-bit exponent, 6/5-bit mantissa.
fn small_float(v: u32, mbits: u32) -> f32 {
    let (e, m) = ((v >> mbits) as i32, (v & ((1 << mbits) - 1)) as f32);
    let one = (1u32 << mbits) as f32;
    match e {
        0 => m / one * 2f32.powi(-14),
        31 if m != 0.0 => f32::NAN,
        31 => f32::INFINITY,
        _ => (1.0 + m / one) * 2f32.powi(e - 15),
    }
}

/// One texel as RGBA floats, for the formats render targets use.
fn texel(format: u32, b: &[u8]) -> Option<[f32; 4]> {
    let u = |i: usize| b[i] as f32 / 255.0;
    let w32 = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let h16 = |i: usize| half(u16::from_le_bytes([b[i], b[i + 1]]));
    let u16n = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as f32 / 65535.0;
    Some(match format {
        0x01 => [u(0), u(0), u(0), 1.0],
        0x0D => [u(0), u(1), 0.0, 1.0],
        0x25 | 0x37 | 0x38 | 0x6D => [u(0), u(1), u(2), u(3)],
        0x99..=0x9C => [u(2), u(1), u(0), u(3)],
        0x05 => [h16(0), h16(0), h16(0), 1.0],
        0x0A => {
            let v = f32::from_bits(w32(0));
            [v, v, v, 1.0]
        }
        0x11 => [h16(0), h16(2), 0.0, 1.0],
        0x12 => [u16n(0), u16n(2), 0.0, 1.0],
        0x16 => [f32::from_bits(w32(0)), f32::from_bits(w32(4)), 0.0, 1.0],
        0x29 => [h16(0), h16(2), h16(4), h16(6)],
        0x2E => [f32::from_bits(w32(0)), f32::from_bits(w32(4)), f32::from_bits(w32(8)), f32::from_bits(w32(12))],
        0x3D => {
            let v = w32(0);
            [
                (v & 0x3FF) as f32 / 1023.0,
                ((v >> 10) & 0x3FF) as f32 / 1023.0,
                ((v >> 20) & 0x3FF) as f32 / 1023.0,
                (v >> 30) as f32 / 3.0,
            ]
        }
        0x3F => {
            let v = w32(0);
            [small_float(v & 0x7FF, 6), small_float((v >> 11) & 0x7FF, 6), small_float(v >> 22, 5), 1.0]
        }
        _ => return None,
    })
}

impl Backend {
    /// Writes every rendered colour image to `dir` (written back to guest
    /// memory first). Returns how many were written.
    pub fn dump_targets(&mut self, mem: &mut GuestMemory, dir: &std::path::Path) -> usize {
        let _ = std::fs::create_dir_all(dir);
        let keys: Vec<u64> = self.rendered();
        // SWRC_DUMP_ONLY=<hex addr>[,...]: only these targets (dumps after
        // every draw stay small).
        let only = dump_only();
        let mut n = 0;
        for k in keys.into_iter().filter(|k| only.is_empty() || only.contains(k)) {
            // Read into host memory: writing it back to guest memory (as a
            // download does) overwrote data the game had since put there
            // (Animal Crossing crashed after a dump).
            let Ok(Some(guest)) = self.read_back(mem, k) else {
                eprintln!("[dump] 0x{k:x}: not read back");
                continue;
            };
            let Some(img) = self.get(k) else { continue };
            let (s0, bpp) = (img.surface, img.bpp);
            // Every mip level (SWRC_DUMP_MIPS=1), else level 0.
            let levels = if crate::env_flag!("SWRC_DUMP_MIPS") { s0.levels.max(1) } else { 1 };
            for level in 0..levels {
                let s = s0.level(0, level);
                let Some(lv_guest) = guest.get((s.addr - s0.addr) as usize..) else { continue };
                let rows = s.unpack(bpp, lv_guest);
                // SWRC_DUMP_RAW=1: the texels themselves too (small targets:
                // float data a picture clips).
                if crate::env_flag!("SWRC_DUMP_RAW") && s.width * s.height <= 512 * 512 {
                    let _ = std::fs::write(dir.join(format!("{:x}_{}x{}_f{:x}_mip{level}.raw", s0.addr, s.width, s.height, s.format)), &rows);
                }
                // Texels that are not numbers (NaN or infinity): one in a
                // feedback loop (a temporal pass's history) stays forever.
                let bad = rows.chunks_exact(bpp as usize).filter(|px| texel(s.format, px).is_some_and(|c| c.iter().any(|v| !v.is_finite()))).count();
                if bad > 0 {
                    eprintln!("[dump] 0x{:x} {}x{} f{:x}: {bad} texels not finite", s0.addr, s.width, s.height, s.format);
                }
                let mut rgba = Vec::with_capacity((s.width * s.height * 4) as usize);
                let mut ok = true;
                for px in rows.chunks_exact(bpp as usize) {
                    match texel(s.format, px) {
                        Some(c) => rgba.extend(c.map(|v| (v.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8).iter().take(3).chain([&255u8])),
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    continue;
                }
                // Lower-left origin (NVN's default): row 0 is the bottom; dump
                // the image the right way up.
                let rgba = if crate::nvn::origin_upper_left() {
                    rgba
                } else {
                    rgba.chunks_exact(s.width as usize * 4).rev().flatten().copied().collect()
                };
                let f = Frame {
                    width: s.width,
                    height: s.height,
                    rgba,
                };
                let name = if level == 0 {
                    format!("{:x}_{}x{}_f{:x}.bmp", s0.addr, s.width, s.height, s.format)
                } else {
                    format!("{:x}_{}x{}_f{:x}_mip{level}.bmp", s0.addr, s.width, s.height, s.format)
                };
                if f.write_bmp(&dir.join(name)).is_ok() {
                    n += 1;
                }
            }
        }
        n
    }
}

/// SWRC_DUMP_TEXTURES=N: the textures sampled while frame N is drawn are
/// written to `textures/` as DDS (level 0, as the title stores them), named
/// by address, size, format and a hash of their contents.
pub static DUMP_TEXTURES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The DXGI format of a Vulkan format, for DDS files.
fn dxgi(f: ash::vk::Format) -> Option<u32> {
    use ash::vk::Format as F;
    Some(match f {
        F::BC1_RGBA_UNORM_BLOCK | F::BC1_RGB_UNORM_BLOCK => 71,
        F::BC1_RGBA_SRGB_BLOCK | F::BC1_RGB_SRGB_BLOCK => 72,
        F::BC2_UNORM_BLOCK => 74,
        F::BC2_SRGB_BLOCK => 75,
        F::BC3_UNORM_BLOCK => 77,
        F::BC3_SRGB_BLOCK => 78,
        F::BC4_UNORM_BLOCK => 80,
        F::BC4_SNORM_BLOCK => 81,
        F::BC5_UNORM_BLOCK => 83,
        F::BC5_SNORM_BLOCK => 84,
        F::BC6H_UFLOAT_BLOCK => 95,
        F::BC6H_SFLOAT_BLOCK => 96,
        F::BC7_UNORM_BLOCK => 98,
        F::BC7_SRGB_BLOCK => 99,
        F::R8G8B8A8_UNORM => 28,
        F::R8G8B8A8_SRGB => 29,
        F::B8G8R8A8_UNORM => 87,
        F::B8G8R8A8_SRGB => 91,
        F::R8G8_UNORM => 49,
        F::R8_UNORM => 61,
        _ => return None,
    })
}

/// A DDS file (DX10 header) holding one level of `w` x `h` texels.
pub fn dds(dxgi_format: u32, w: u32, h: u32, data: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(148 + data.len());
    let mut u = |v: u32| o.extend_from_slice(&v.to_le_bytes());
    u(0x2053_4444); // "DDS "
    u(124);
    u(0x1 | 0x2 | 0x4 | 0x1000);
    u(h);
    u(w);
    u(0);
    u(0);
    u(1);
    for _ in 0..11 {
        u(0);
    }
    // Pixel format: FourCC "DX10".
    u(32);
    u(0x4);
    u(u32::from_le_bytes(*b"DX10"));
    for _ in 0..5 {
        u(0);
    }
    u(0x1000);
    for _ in 0..4 {
        u(0);
    }
    // DX10 header: format, 2D, no flags, one element.
    u(dxgi_format);
    u(3);
    u(0);
    u(1);
    u(0);
    o.extend_from_slice(data);
    o
}

impl Backend {
    /// Writes image `key` for SWRC_DUMP_TEXTURES (once per content).
    pub fn dump_texture(&self, mem: &GuestMemory, key: u64) {
        static SEEN: std::sync::Mutex<Option<std::collections::HashSet<u64>>> = std::sync::Mutex::new(None);
        let Some(img) = self.get(key) else { return };
        if img.rendered || img.depth {
            return;
        }
        let Some(fmt) = dxgi(img.format) else { return };
        let l0 = img.surface.level(0, 0);
        let Ok(guest) = mem.read_vec(l0.addr, l0.guest_size(img.bpp) as usize) else {
            return;
        };
        let packed = l0.unpack(img.bpp, &guest);
        let hash = super::target::fingerprint(&packed);
        if !SEEN.lock().unwrap().get_or_insert_with(Default::default).insert(hash) {
            return;
        }
        let _ = std::fs::create_dir_all("textures");
        let name = format!("textures/{:x}_{}x{}_{:?}_{hash:016x}.dds", l0.addr, l0.width, l0.height, img.format);
        let _ = std::fs::write(&name, dds(fmt, l0.width, l0.height, &packed));
        // The bytes as stored (swizzled), to find the texture in game files.
        let _ = std::fs::write(name.replace(".dds", ".raw"), &guest);
        // SWRC_DUMP_MIPS=1: the other levels (and layers or cube faces)
        // too, each with its own hash.
        if crate::env_flag!("SWRC_DUMP_MIPS") {
            let layers = img.surface.layer_count().max(1);
            for layer in 0..layers {
                for level in 0..img.levels {
                    if (layer, level) == (0, 0) {
                        continue;
                    }
                    let l = img.surface.level(layer, level);
                    let Ok(guest) = mem.read_vec(l.addr, l.guest_size(img.bpp) as usize) else {
                        continue;
                    };
                    let packed = l.unpack(img.bpp, &guest);
                    let h = super::target::fingerprint(&packed);
                    let n = format!(
                        "textures/{:x}_{}x{}_{:?}_{hash:016x}_l{layer}_mip{level}_{h:016x}.dds",
                        l0.addr, l0.width, l0.height, img.format
                    );
                    let _ = std::fs::write(&n, dds(fmt, l.width, l.height, &packed));
                }
            }
        }
    }
}

/// SWRC_DUMP_ONLY=<hex addr>[,...]: only these targets are dumped; "bound":
/// only the draw's own targets (set by SWRC_DUMP_AFTER through DUMP_BOUND).
pub static DUMP_BOUND: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());

pub fn dump_only() -> Vec<u64> {
    match crate::envs::var("SWRC_DUMP_ONLY") {
        Some(v) if v.trim() == "bound" => DUMP_BOUND.lock().map(|l| l.clone()).unwrap_or_default(),
        Some(v) => v.split(',').filter_map(|a| u64::from_str_radix(a.trim().trim_start_matches("0x"), 16).ok()).collect(),
        None => Vec::new(),
    }
}
