//! Render targets and textures as Vulkan images, mirrored with guest memory.
//!
//! An NVN texture lives in guest memory (block linear, or pitch linear). Its
//! Vulkan image is created on first use and loaded from guest memory; after
//! the GPU renders into it, it is written back, so whatever reads guest
//! memory (the CPU, the window present path) sees the result.

use super::Device;
use crate::nvn::layout;
use ash::vk;

/// Whether the GPU renders 24-bit depth formats (AMD GPUs, the Steam
/// Deck's included, don't: 32-bit float depth stands in for them).
static DEPTH24: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Checks the GPU's depth formats (once, when the device is made).
pub fn probe_depth_formats(instance: &ash::Instance, physical: vk::PhysicalDevice) {
    let ok = |f| {
        let p = unsafe { instance.get_physical_device_format_properties(physical, f) };
        p.optimal_tiling_features.contains(vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT)
    };
    // SWRC_DEPTH32=1: as on AMD GPUs (to reproduce Steam Deck issues).
    let d24 = ok(vk::Format::D24_UNORM_S8_UINT) && ok(vk::Format::X8_D24_UNORM_PACK32) && !crate::env_flag!("SWRC_DEPTH32");
    DEPTH24.store(d24, std::sync::atomic::Ordering::Relaxed);
    if !d24 {
        eprintln!("[nvn] this GPU has no 24-bit depth: using 32-bit float depth for it");
    }
}

static DEPTH16_FLOAT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game (quirks.rs): 16-bit depth is kept as 32-bit float depth (the
/// guest's layout is unchanged: 2 bytes per pixel). Tears of the Kingdom
/// writes a class value per pixel as depth (0.5 + class / 510, from the
/// fragment shader) and lights each class with a pass whose triangles sit
/// at that depth, tested EQUAL. In D16 that value lies exactly halfway
/// between two steps for every even class, and the rasterizer and the
/// fragment depth write round the halfway case differently: those classes
/// (Link and Zelda) got no light. In float both are exactly the same.
/// SWRC_NO_DEPTH16_FLOAT=1: off.
pub fn set_depth16_float(on: bool) {
    DEPTH16_FLOAT.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The Vulkan format of an NVN format, and its bytes per block.
pub fn vk_format(nvn: u32) -> Option<(vk::Format, u32)> {
    // 24-bit depth where the GPU lacks it (the guest's layout is unchanged:
    // its bytes per pixel stay 4).
    if !DEPTH24.load(std::sync::atomic::Ordering::Relaxed) {
        match nvn {
            0x33 => return Some((vk::Format::D32_SFLOAT, 4)),
            0x35 => return Some((vk::Format::D32_SFLOAT_S8_UINT, 4)),
            _ => {}
        }
    }
    if nvn == 0x32 && DEPTH16_FLOAT.load(std::sync::atomic::Ordering::Relaxed) && !crate::env_flag!("SWRC_NO_DEPTH16_FLOAT") {
        return Some((vk::Format::D32_SFLOAT, 2));
    }
    use vk::Format as F;
    let f = match nvn {
        0x01 => F::R8_UNORM,
        0x02 => F::R8_SNORM,
        0x03 => F::R8_UINT,
        0x04 => F::R8_SINT,
        0x05 => F::R16_SFLOAT,
        0x06 => F::R16_UNORM,
        0x07 => F::R16_SNORM,
        0x08 => F::R16_UINT,
        0x09 => F::R16_SINT,
        0x0A => F::R32_SFLOAT,
        0x0B => F::R32_UINT,
        0x0C => F::R32_SINT,
        0x0D => F::R8G8_UNORM,
        0x0E => F::R8G8_SNORM,
        0x0F => F::R8G8_UINT,
        0x10 => F::R8G8_SINT,
        0x11 => F::R16G16_SFLOAT,
        0x12 => F::R16G16_UNORM,
        0x13 => F::R16G16_SNORM,
        0x14 => F::R16G16_UINT,
        0x15 => F::R16G16_SINT,
        0x16 => F::R32G32_SFLOAT,
        0x17 => F::R32G32_UINT,
        0x18 => F::R32G32_SINT,
        0x25 | 0x6D => F::R8G8B8A8_UNORM,
        0x26 | 0x6E => F::R8G8B8A8_SNORM,
        0x27 | 0x6F => F::R8G8B8A8_UINT,
        0x28 | 0x70 => F::R8G8B8A8_SINT,
        0x29 | 0x71 => F::R16G16B16A16_SFLOAT,
        0x2A | 0x72 => F::R16G16B16A16_UNORM,
        0x2B | 0x73 => F::R16G16B16A16_SNORM,
        0x2C | 0x74 => F::R16G16B16A16_UINT,
        0x2D | 0x75 => F::R16G16B16A16_SINT,
        0x2E | 0x76 => F::R32G32B32A32_SFLOAT,
        0x2F | 0x77 => F::R32G32B32A32_UINT,
        0x30 | 0x78 => F::R32G32B32A32_SINT,
        0x31 => F::S8_UINT,
        0x32 => F::D16_UNORM,
        0x33 => F::X8_D24_UNORM_PACK32,
        0x34 => F::D32_SFLOAT,
        0x35 => F::D24_UNORM_S8_UINT,
        0x36 => F::D32_SFLOAT_S8_UINT,
        0x37 | 0x38 => F::R8G8B8A8_SRGB,
        0x39 => F::A4B4G4R4_UNORM_PACK16,
        0x3C => F::B5G6R5_UNORM_PACK16,
        0x3D => F::A2B10G10R10_UNORM_PACK32,
        0x3E => F::A2B10G10R10_UINT_PACK32,
        0x3F => F::B10G11R11_UFLOAT_PACK32,
        0x40 => F::E5B9G9R9_UFLOAT_PACK32,
        0x41 => F::BC1_RGB_UNORM_BLOCK,
        0x42 => F::BC1_RGBA_UNORM_BLOCK,
        0x43 => F::BC2_UNORM_BLOCK,
        0x44 => F::BC3_UNORM_BLOCK,
        0x45 => F::BC1_RGB_SRGB_BLOCK,
        0x46 => F::BC1_RGBA_SRGB_BLOCK,
        0x47 => F::BC2_SRGB_BLOCK,
        0x48 => F::BC3_SRGB_BLOCK,
        0x49 => F::BC4_UNORM_BLOCK,
        0x4A => F::BC4_SNORM_BLOCK,
        0x4B => F::BC5_UNORM_BLOCK,
        0x4C => F::BC5_SNORM_BLOCK,
        0x4D => F::BC7_UNORM_BLOCK,
        0x4E => F::BC7_SRGB_BLOCK,
        0x4F => F::BC6H_SFLOAT_BLOCK,
        0x50 => F::BC6H_UFLOAT_BLOCK,
        0x79..=0x94 => {
            const ASTC: [vk::Format; 14] = [
                F::ASTC_4X4_UNORM_BLOCK,
                F::ASTC_5X4_UNORM_BLOCK,
                F::ASTC_5X5_UNORM_BLOCK,
                F::ASTC_6X5_UNORM_BLOCK,
                F::ASTC_6X6_UNORM_BLOCK,
                F::ASTC_8X5_UNORM_BLOCK,
                F::ASTC_8X6_UNORM_BLOCK,
                F::ASTC_8X8_UNORM_BLOCK,
                F::ASTC_10X5_UNORM_BLOCK,
                F::ASTC_10X6_UNORM_BLOCK,
                F::ASTC_10X8_UNORM_BLOCK,
                F::ASTC_10X10_UNORM_BLOCK,
                F::ASTC_12X10_UNORM_BLOCK,
                F::ASTC_12X12_UNORM_BLOCK,
            ];
            // Each sRGB variant follows its UNORM one in Vulkan's numbering.
            let i = (nvn - 0x79) as usize;
            let f = ASTC[i % 14];
            if i >= 14 { vk::Format::from_raw(f.as_raw() + 1) } else { f }
        }
        0x99 | 0x9A => F::B8G8R8A8_UNORM,
        0x9B | 0x9C => F::B8G8R8A8_SRGB,
        _ => return None,
    };
    Some((f, layout::format_info(nvn).bpb))
}

/// Block width and height of an NVN format (4x4 and up for compressed ones).
pub fn block_dims(nvn: u32) -> (u32, u32) {
    let i = layout::format_info(nvn);
    (i.bw.max(1), i.bh.max(1))
}

pub fn is_astc(nvn: u32) -> bool {
    (0x79..=0x94).contains(&nvn)
}

pub fn is_compressed(nvn: u32) -> bool {
    block_dims(nvn) != (1, 1)
}

pub fn is_depth(nvn: u32) -> bool {
    (0x31..=0x36).contains(&nvn)
}

/// A texture in guest memory. width, height, tile_h and stride describe
/// level 0 of layer 0; levels and layers follow it as NVN lays them out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Surface {
    pub addr: u64,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    /// log2 block height in GOBs (block linear; bits 4 up: log2 of what a
    /// sparse texture's rows are padded to, layout::Layout::tile_w) ...
    pub tile_h: u32,
    /// ... or the row pitch in bytes (linear; 0 = block linear).
    pub stride: u32,
    /// Mip levels (0 or 1: one).
    pub levels: u32,
    /// Array layers (cube faces count as layers; 0 or 1: one).
    pub layers: u32,
    /// What it is sampled as.
    pub kind: Kind,
    /// Bytes per layer (layered textures).
    pub layer_size: u64,
}

/// A texture's shape for sampling.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Kind {
    #[default]
    Tex2D,
    Array,
    Cube,
    CubeArray,
    /// A 3D texture: a Vulkan 3D image, 2D-array compatible, so each depth
    /// slice can be a render target (Animal Crossing renders its 8x8x8
    /// colour grading table slice by slice, then samples it as 3D).
    Tex3D,
}

impl Kind {
    pub fn view_type(self) -> vk::ImageViewType {
        match self {
            Kind::Tex2D => vk::ImageViewType::TYPE_2D,
            Kind::Array => vk::ImageViewType::TYPE_2D_ARRAY,
            Kind::Cube => vk::ImageViewType::CUBE,
            Kind::CubeArray => vk::ImageViewType::CUBE_ARRAY,
            Kind::Tex3D => vk::ImageViewType::TYPE_3D,
        }
    }
}

/// Bytes compared whole in one check (SWRC_FP_FULL overrides): textures
/// up to this size are hashed whole, larger ones a slice of this size at a
/// time (`chunk_fingerprint`). 16 MB at once cost a Steam Deck 1.6 ms a
/// frame.
pub fn full_compare_bytes() -> usize {
    static FULL: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *FULL.get_or_init(|| crate::envs::var("SWRC_FP_FULL").and_then(|v| v.parse().ok()).unwrap_or(0x40_0000))
}

/// Hashes `bytes` into `seed`: four independent lanes of 8-byte words (a
/// single chain of multiplies ran a Steam Deck's texture checks at a fifth
/// of their GPU worker's time), then the lanes and any tail folded in.
fn hash_bytes(seed: u64, bytes: &[u8]) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mix = |h: u64, w: u64| (h.rotate_left(5) ^ w).wrapping_mul(K);
    let mut lanes = [seed, seed ^ 0x9e37_79b9_7f4a_7c15, seed.rotate_left(17), seed.rotate_left(41) ^ K];
    let (blocks, rest) = bytes.as_chunks::<32>();
    for b in blocks {
        let (w, _) = b.as_chunks::<8>();
        for (lane, word) in lanes.iter_mut().zip(w) {
            *lane = mix(*lane, u64::from_le_bytes(*word));
        }
    }
    let mut h = lanes.iter().fold(bytes.len() as u64, |h, l| mix(h, *l));
    let (words, tail) = rest.as_chunks::<8>();
    for w in words {
        h = mix(h, u64::from_le_bytes(*w));
    }
    for &b in tail {
        h = mix(h, b as u64);
    }
    h
}

/// The hash of slice `i` (`full_compare_bytes` long) of `bytes`.
pub fn chunk_fingerprint(bytes: &[u8], i: usize) -> u64 {
    let n = full_compare_bytes();
    let at = (i * n).min(bytes.len());
    let part = &bytes[at..(at + n).min(bytes.len())];
    hash_bytes((i as u64).rotate_left(32), part)
}

/// Every slice's hash (a texture larger than `full_compare_bytes`).
pub fn chunk_fingerprints(bytes: &[u8]) -> Vec<u64> {
    (0..bytes.len().div_ceil(full_compare_bytes())).map(|i| chunk_fingerprint(bytes, i)).collect()
}

/// A cheap fingerprint of `bytes`: all of them when small, else
/// 1024 evenly spread 64-byte samples.
pub fn fingerprint(bytes: &[u8]) -> u64 {
    let len = bytes.len();
    // Whole up to 4 MB (font textures are smaller): a font texture gains
    // glyphs anywhere in it, and a sample misses them (letters went missing
    // on Linux). Larger: 1024 spread 64-byte samples (and the slices of
    // `chunk_fingerprint`, checked in turn).
    if len <= full_compare_bytes() {
        return hash_bytes(len as u64, bytes);
    }
    let step = len / 1024;
    (0..1024).fold(len as u64, |h, k| {
        let at = k * step;
        hash_bytes(h, &bytes[at..at + 64.min(len - at)])
    })
}

impl Surface {
    /// The same memory and shape, whatever the view kind (a cube map and
    /// the 2D array of its faces are one texture).
    pub fn same_texels(&self, o: &Surface) -> bool {
        let arrayish = |k: Kind| matches!(k, Kind::Array | Kind::Cube | Kind::CubeArray);
        Surface { kind: o.kind, ..*self } == *o && arrayish(self.kind) && arrayish(o.kind)
    }

    /// The same single layer, as a 2D texture and as an array of one: one
    /// image, seen through views of either type (Mario Tennis Aces renders
    /// its shadow map as the one and samples it as the other).
    pub fn same_layer(&self, o: &Surface) -> bool {
        let flat = |s: &Surface| matches!(s.kind, Kind::Tex2D | Kind::Array) && s.layers <= 1;
        flat(self) && flat(o) && Surface { kind: o.kind, layers: o.layers, layer_size: o.layer_size, ..*self } == *o
    }

    /// The same memory and shape in another colour format of the same texel
    /// size: the texels of one read as the other's.
    pub fn aliases(&self, o: &Surface) -> bool {
        let colour = |s: &Surface| !is_depth(s.format) && !is_compressed(s.format);
        let bytes = |s: &Surface| vk_format(s.format).map(|(_, b)| b);
        if (Surface { format: o.format, ..*self }) == *o && self.format != o.format && colour(self) && colour(o) && bytes(self) == bytes(o) {
            return true;
        }
        // A compressed texture and a colour target of one texel per block
        // over the same memory, declared at the same size: the GPU
        // compressing a picture it drew. Mario Golf's Mii faces: a 512x512
        // mask drawn as RGBA8 is packed into BC3 by drawing the top-left
        // 128x128 texels of the BC3 texture viewed as RGBA32UI; the face then
        // samples the BC3 texture. (Tomodachi Life's portraits: the same,
        // each of nine mip levels.)
        let plain = |s: &Surface| !is_depth(s.format) && !is_astc(s.format) && s.kind == Kind::Tex2D && s.layer_count() == 1;
        is_compressed(self.format) != is_compressed(o.format)
            && plain(self)
            && plain(o)
            && bytes(self).is_some()
            && bytes(self) == bytes(o)
            && (Surface { format: o.format, ..*self }) == *o
    }

    /// A texture as NVN describes it: `target` an NVNtextureTarget, `depth`
    /// its depth or layer count, `layer_size` bytes per layer. Every path
    /// that names a texture builds it here, so the same texture always gets
    /// the same Surface (and so the same GPU image).
    #[allow(clippy::too_many_arguments)]
    pub fn texture(
        addr: u64,
        width: u32,
        height: u32,
        format: u32,
        tile_h: u32,
        stride: u32,
        target: u32,
        levels: u32,
        depth: u32,
        layer_size: u64,
    ) -> Surface {
        let (kind, layers) = match target {
            4 | 6 => (Kind::Array, depth.max(1)),
            2 if depth > 1 => (Kind::Tex3D, depth),
            8 => (Kind::Cube, 6),
            9 => (Kind::CubeArray, depth.max(6) / 6 * 6),
            _ => (Kind::Tex2D, 1),
        };
        // A buffer texture (NVN_TEXTURE_TARGET_BUFFER) is its texels in a
        // row, not tiled: per game, one linear row (super::buffer_textures).
        let (stride, height) = if target == 10 && super::buffer_textures() {
            if crate::env_flag!("SWRC_BUFTEXLOG") {
                eprintln!("[texture] buffer texture at 0x{addr:x}: {width} texels, format {format:x}");
            }
            (width.max(1) * vk_format(format).map_or(4, |f| f.1.max(1)), 1)
        } else {
            (stride, height)
        };
        let linear = stride != 0;
        let levels = if linear { 1 } else { levels.clamp(1, 16) };
        let mut s = Surface {
            addr,
            width: width.max(1),
            height: height.max(1),
            format,
            tile_h,
            stride,
            levels,
            layers,
            kind,
            layer_size: 0,
        };
        if layers > 1 {
            // A 3D texture's NVN "layer size" is the whole texture: its
            // slices are sized from one slice's layout instead.
            s.layer_size = if layer_size != 0 && kind != Kind::Tex3D {
                layer_size
            } else {
                s.levels_size()
            };
        }
        s
    }

    pub fn level_count(&self) -> u32 {
        self.levels.max(1)
    }

    pub fn layer_count(&self) -> u32 {
        self.layers.max(1)
    }

    fn desc(&self) -> layout::Desc {
        layout::Desc {
            target: 1,
            format: self.format,
            samples: 1,
            width: self.width,
            height: self.height,
            depth: 1,
            levels: self.level_count(),
            ..Default::default()
        }
    }

    fn tiles(&self) -> layout::Layout {
        layout::Layout {
            tile_h: self.tile_h & 0xF,
            tile_w: self.tile_h >> 4,
            ..Default::default()
        }
    }

    /// GOB columns of a row of blocks.
    fn row_gobs(&self, bpp: u32) -> u64 {
        let (w, h) = self.blocks();
        layout::row_gobs(w, h, bpp, self.tile_h & 0xF, self.tile_h >> 4)
    }

    /// Bytes of all levels of one layer.
    fn levels_size(&self) -> u64 {
        if self.level_count() == 1 {
            return self.guest_size(layout::format_info(self.format).bpb);
        }
        layout::level_offset(&self.desc(), &self.tiles(), self.level_count())
    }

    /// Bytes of the whole texture (all layers and levels).
    pub fn total_size(&self, bpp: u32) -> u64 {
        if self.layer_count() > 1 {
            return self.layer_size * self.layer_count() as u64;
        }
        if self.level_count() > 1 { self.levels_size() } else { self.guest_size(bpp) }
    }

    /// Level `level` of layer `layer` as a single 2D surface.
    pub fn level(&self, layer: u32, level: u32) -> Surface {
        let (_, bh) = block_dims(self.format);
        let (w, h) = ((self.width >> level).max(1), (self.height >> level).max(1));
        let tile_h = if self.stride != 0 {
            0
        } else {
            // (The padding stays with a level as high as a block: only
            // those have any, `layout::row_gobs`.)
            let th = layout::adj_tile(self.tile_h & 0xF, 8, h.div_ceil(bh));
            if th == self.tile_h & 0xF && h.div_ceil(bh) > 8 << th { self.tile_h } else { th }
        };
        let off = if level == 0 {
            0
        } else {
            layout::level_offset(&self.desc(), &self.tiles(), level)
        };
        Surface {
            addr: self.addr + layer as u64 * self.layer_size + off,
            width: w,
            height: h,
            format: self.format,
            tile_h,
            stride: self.stride,
            ..Default::default()
        }
    }

    /// Width and height in blocks.
    pub fn blocks(&self) -> (u32, u32) {
        let (bw, bh) = block_dims(self.format);
        (self.width.div_ceil(bw), self.height.div_ceil(bh))
    }

    /// Bytes of level 0 in guest memory (`bpp`: bytes per block).
    pub fn guest_size(&self, bpp: u32) -> u64 {
        let (_, h) = self.blocks();
        if self.stride != 0 {
            return self.stride as u64 * h as u64;
        }
        let th = self.tile_h & 0xF;
        let rows = (h as u64).div_ceil(8 << th) * (8 << th);
        self.row_gobs(bpp) * 64 * rows
    }

    /// Bytes of level 0 tightly packed.
    pub fn packed_size(&self, bpp: u32) -> u64 {
        let (w, h) = self.blocks();
        w as u64 * h as u64 * bpp as u64
    }

    /// Guest bytes -> tightly packed rows of blocks.
    pub fn unpack(&self, bpp: u32, guest: &[u8]) -> Vec<u8> {
        let (w, h) = self.blocks();
        let mut out = vec![0u8; w as usize * h as usize * bpp as usize];
        self.unpack_rows(bpp, guest, 0, h, &mut out);
        out
    }

    /// For each row `y0..y1` of blocks, the runs of bytes that are
    /// contiguous in guest memory: `f(row index from y0, byte in the row,
    /// guest byte offset, length)`. Block-linear GOB rows are four runs of
    /// 16 bytes; a pitch-linear row is one run.
    fn row_runs(&self, bpp: u32, y0: u32, y1: u32, f: impl FnMut(usize, usize, usize, usize)) {
        let row = self.blocks().0 as usize * bpp as usize;
        self.rect_runs(bpp, 0..row, y0, y1, f);
    }

    /// As `row_runs`, for the bytes `bytes` of each row only.
    fn rect_runs(&self, bpp: u32, bytes: std::ops::Range<usize>, y0: u32, y1: u32, mut f: impl FnMut(usize, usize, usize, usize)) {
        let row = self.blocks().0 as usize * bpp as usize;
        let end = bytes.end.min(row);
        if bytes.start >= end {
            return;
        }
        if self.stride != 0 {
            for (i, y) in (y0..y1).enumerate() {
                f(i, bytes.start, y as usize * self.stride as usize + bytes.start, end - bytes.start);
            }
            return;
        }
        let gob_cols = self.row_gobs(bpp);
        let th = self.tile_h & 0xF;
        let rows_per_block = 8u64 << th;
        let block_bytes = 512u64 << th;
        for (i, y) in (y0..y1).enumerate() {
            let y = y as u64;
            let yy = y % 8;
            let row_base = (y / rows_per_block) * gob_cols * block_bytes + ((y % rows_per_block) / 8) * 512 + (yy / 2) * 64 + (yy % 2) * 16;
            let mut xb = bytes.start;
            while xb < end {
                let bx = (xb % 64) as u64;
                let src = row_base + (xb as u64 / 64) * block_bytes + (bx / 32) * 256 + ((bx % 32) / 16) * 32;
                let n = (16 - xb % 16).min(end - xb);
                f(i, xb, src as usize + xb % 16, n);
                xb += n;
            }
        }
    }

    /// Rows `y0..y1` of blocks, tightly packed, into `out` (which holds
    /// exactly those rows). Block-linear GOB rows are four runs of 16 bytes,
    /// copied as such (byte positions, so texels of 12 bytes that straddle
    /// a run land right too); bytes past the end of `guest` are zero.
    pub fn unpack_rows(&self, bpp: u32, guest: &[u8], y0: u32, y1: u32, out: &mut [u8]) {
        let row = self.blocks().0 as usize * bpp as usize;
        self.row_runs(bpp, y0, y1, |i, xb, src, n| {
            let dst = &mut out[i * row + xb..i * row + xb + n];
            match guest.get(src..src + n) {
                Some(s) => dst.copy_from_slice(s),
                None => {
                    for (j, d) in dst.iter_mut().enumerate() {
                        *d = guest.get(src + j).copied().unwrap_or(0);
                    }
                }
            }
        });
    }

    /// Tightly packed rows of blocks -> guest bytes (in place).
    /// Bytes that fall outside `guest` or `rows` are skipped.
    pub fn pack(&self, bpp: u32, rows: &[u8], guest: &mut [u8]) {
        let (w, h) = self.blocks();
        let row = w as usize * bpp as usize;
        self.row_runs(bpp, 0, h, |i, xb, dst, n| {
            let at = i * row + xb;
            let n = n.min(rows.len().saturating_sub(at)).min(guest.len().saturating_sub(dst));
            if n > 0 {
                guest[dst..dst + n].copy_from_slice(&rows[at..at + n]);
            }
        });
    }

    /// Where a rectangle of `w` x `h` blocks at (`x`, `y`) lies in guest
    /// memory, clipped to the surface: `f(byte in the rectangle's rows,
    /// `row_stride` apart; byte offset from the surface; length)` per
    /// contiguous run. A write of a few texels (nvnTextureWriteTexels)
    /// touches only these, not the whole image.
    #[allow(clippy::too_many_arguments)]
    pub fn rect(&self, bpp: u32, x: u32, y: u32, w: u32, h: u32, row_stride: usize, mut f: impl FnMut(usize, u64, usize)) {
        let (_, th) = self.blocks();
        let b = bpp as usize;
        let x0 = x as usize * b;
        self.rect_runs(bpp, x0..x0 + w as usize * b, y.min(th), y.saturating_add(h).min(th), |i, xb, at, n| {
            f(i * row_stride + xb - x0, at as u64, n)
        });
    }

    /// One block at a time (the reference the run copies are tested against).
    #[cfg(test)]
    fn unpack_texels(&self, bpp: u32, guest: &[u8]) -> Vec<u8> {
        let (w, h) = self.blocks();
        let (w, h, bpp) = (w as usize, h as usize, bpp as usize);
        let mut out = vec![0u8; w * h * bpp];
        for y in 0..h {
            for x in 0..w {
                let src = self.offset(x as u32, y as u32, bpp as u32) as usize;
                if let Some(px) = guest.get(src..src + bpp) {
                    out[(y * w + x) * bpp..][..bpp].copy_from_slice(px);
                }
            }
        }
        out
    }

    #[cfg(test)]
    fn pack_texels(&self, bpp: u32, rows: &[u8], guest: &mut [u8]) {
        let (w, h) = self.blocks();
        let (w, h, b) = (w as usize, h as usize, bpp as usize);
        for y in 0..h {
            for x in 0..w {
                let dst = self.offset(x as u32, y as u32, bpp) as usize;
                if let (Some(d), Some(s)) = (guest.get_mut(dst..dst + b), rows.get((y * w + x) * b..(y * w + x + 1) * b)) {
                    d.copy_from_slice(s);
                }
            }
        }
    }

    #[cfg(test)]
    fn offset(&self, x: u32, y: u32, bpp: u32) -> u64 {
        if self.stride != 0 {
            y as u64 * self.stride as u64 + (x * bpp) as u64
        } else {
            layout::block_linear_offset(x, y, self.blocks().0, bpp, self.tile_h)
        }
    }
}

/// A Vulkan image mirroring a surface.
pub struct Image {
    pub surface: Surface,
    pub image: vk::Image,
    pub memory: vk::DeviceMemory,
    /// Where in a shared block the image lives (None: its own allocation).
    heap: Option<HeapSlot>,
    /// Level 0 of layer 0 as a 2D view (render target attachments).
    pub view: vk::ImageView,
    /// Every level and layer, viewed as the texture's kind (sampling).
    pub sample_view: vk::ImageView,
    /// Every level and layer as a 2D array (shaders that sample arrays).
    pub array_view: vk::ImageView,
    pub format: vk::Format,
    pub bpp: u32,
    pub depth: bool,
    /// Current layout, for barriers.
    pub layout: vk::ImageLayout,
    /// Rendered since the last write-back.
    pub dirty: bool,
    /// Ever rendered to: the GPU copy is authoritative from then on.
    pub rendered: bool,
    /// Fingerprint of the guest memory last uploaded, and the submission
    /// in which it was last compared (CPU-written textures change: movies,
    /// streamed images).
    pub fingerprint: u64,
    /// For textures larger than `full_compare_bytes`: each slice's hash and
    /// the slice to compare next (one per check, so a glyph added anywhere
    /// in a big font texture is found; samples missed them on Linux:
    /// Animal Crossing's text lost letters).
    pub chunk_fps: Vec<u64>,
    pub chunk_next: usize,
    /// Seen to change after loading: compared at every check.
    pub dynamic: bool,
    pub checked: u64,
    /// Consecutive checks that found it unchanged (stable textures are
    /// checked less often).
    pub stable: u32,
    /// The title initialised a texture here since the last check: the next
    /// check compares every slice, not one.
    pub verify: bool,
    /// Per slice compared (one when compared whole): the written-page
    /// state when it was last hashed, for `TexWatch::unwritten` (empty:
    /// unknown, hash).
    pub watch: Vec<super::backend::Watched>,
    /// Resolution scale: the GPU image is this many times the guest size.
    pub scale: f32,
    /// For a scaled image: a copy at the guest size, for transfers to and
    /// from guest memory.
    pub shadow: Option<Box<Image>>,
    /// The guest wrote its memory since it was loaded (page write tracking).
    pub stale: bool,
    /// What sample_view is, and the levels the image has.
    pub kind: Kind,
    /// Created CUBE_COMPATIBLE (square, whole cubes of layers).
    pub cube_compatible: bool,
    pub levels: u32,
    /// Further sampling views made on demand: (type, swizzle) -> view.
    pub extra_views: Vec<(vk::ImageViewType, u64, vk::ImageView)>,
    /// 2D views of (layer, level) for rendering into one face or level.
    pub attach_views: Vec<((u32, u32), vk::ImageView)>,
    /// An ASTC texture the GPU cannot sample: an RGBA8 image, decoded on
    /// the CPU when loaded (`super::astc`).
    pub astc: bool,
    /// That one encoded again as BC7 (`super::astc_bc7`).
    pub bc7: bool,
    /// Made with storage usage (`super::storage_images`): shaders may load,
    /// store and do atomics on it.
    pub storage: bool,
    /// Made so that draws may sample it while rendering into it.
    pub looped: bool,
    /// Its format can't have that usage.
    pub loop_refused: bool,
    /// A colour image the GPU can sample but not render to (NVIDIA:
    /// B5G6R5, which is NVN's RGB565).
    pub sampled_only: bool,
    /// Device memory it takes.
    pub bytes: u64,
    /// The submission that last used it (`Backend::make_room`).
    pub used: u64,
    /// Counts what changed its texels (passes into it, copies, uploads,
    /// storage writes): a depth twin made at another count is stale
    /// (`Backend::compare_view`).
    pub writes: u64,
    /// How it was made, for a later image of the same shape (`retire`).
    spare_key: SpareKey,
}

/// Everything an image's Vulkan image and its three views are made from.
#[derive(Clone, Copy, PartialEq, Debug)]
struct SpareKey {
    nvn_format: u32,
    format: vk::Format,
    extent: (u32, u32, u32),
    levels: u32,
    layers: u32,
    usage: vk::ImageUsageFlags,
    flags: vk::ImageCreateFlags,
    kind: Kind,
    storage: bool,
    depth: bool,
}

/// The Vulkan objects of an image gone, kept for the next one of its shape.
struct Spare {
    key: SpareKey,
    device: vk::Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
    heap: HeapSlot,
    views: [vk::ImageView; 3],
    bytes: u64,
}

/// Small images given up are kept (in shared blocks only, up to SPARES_MOST
/// of them and SPARE_BYTES) for new images of the same shape, the oldest going
/// first: making one (vkCreateImage, binding its memory, three views) cost
/// Mario Tennis Aces' GPU thread 10-16 ms at each camera cut, where its
/// players' small targets (shadows, portraits) come back in other memory
/// at the sizes of the cut before (the title waits for that thread there).
/// SWRC_NO_SPARE_IMAGES=1: off.
static SPARES: std::sync::Mutex<std::collections::VecDeque<Spare>> = std::sync::Mutex::new(std::collections::VecDeque::new());
const SPARES_MOST: usize = 1024;
const SPARE_BYTES: u64 = 64 << 20;
/// Only small images are kept (screen-sized targets come back at their own
/// addresses: `Backend::parked`).
const SPARE_MOST_BYTES: u64 = 1 << 20;

fn spare_images() -> bool {
    !crate::env_flag!("SWRC_NO_SPARE_IMAGES")
}

/// A spare of shape `key` made on device `device`, if there is one.
fn take_spare(device: vk::Device, key: &SpareKey) -> Option<Spare> {
    let mut s = SPARES.lock().unwrap();
    let i = s.iter().position(|p| p.device == device && p.key == *key)?;
    s.remove(i)
}

fn destroy_spare(d: &ash::Device, p: Spare) {
    unsafe {
        for v in p.views {
            d.destroy_image_view(v, None);
        }
        d.destroy_image(p.image, None);
    }
    heap_free(p.heap);
}

/// Destroys every spare image (device memory wanted, or the end).
pub fn drop_spares(d: &ash::Device) {
    let all: Vec<Spare> = SPARES.lock().unwrap().drain(..).collect();
    for p in all {
        destroy_spare(d, p);
    }
}

/// Bytes the spare images take.
pub fn spare_bytes() -> u64 {
    SPARES.lock().unwrap().iter().map(|p| p.bytes).sum()
}

/// Whether a render target of this shape may be rendered at the resolution
/// scale. Only targets that look like the screen are: a target that is a
/// grid of its own is used texel by texel, and at a fractional scale each
/// step filters between texels. The exclusions are Ryujinx's (its
/// UpscaleSafeMode), found over many games:
/// - more than 3 mip levels: a blur pyramid (bloom), not a picture;
/// - square: simulation grids (Animal Crossing's water ripples are a
///   256x256 wave simulation), shadow and environment maps, cube faces,
///   atlases;
/// - small and screen-shaped (under 360 rows at 16:9): the bloom and
///   depth-of-field chains.
pub fn scalable_surface(s: &Surface) -> bool {
    if s.kind == Kind::Tex3D || is_compressed(s.format) || s.width.max(s.height) < 64 || s.width < 8 || s.height < 8 {
        return false;
    }
    // SWRC_SCALE_ALL=1: every target, as before these exclusions.
    if crate::env_flag!("SWRC_SCALE_ALL") {
        return true;
    }
    if s.level_count() > 3 || s.width == s.height {
        return false;
    }
    // Pitch linear and not the screen's width: a picture the CPU writes or
    // reads at the game's size (Animal Crossing's Happy Home Paradise
    // decodes each photo's JPEG into a 960x540 one and reads another back
    // to encode a new photo). Scaled, each transfer goes through a filtered
    // copy at the guest size. Project Dodo (MIT) keeps these at the game's
    // size (nvn_ultrawide.cpp, uw_widen_texture); the camera's 1280x720
    // photo stays scaled like the screen.
    if s.stride != 0 && s.width != 1920 && s.width != 1280 {
        return false;
    }
    if s.height < 360 {
        let screen_width = (s.height as f32 / 9.0 * 16.0).ceil() as i64;
        if (s.width as i64 - screen_width).abs() <= 16 {
            return false;
        }
    }
    true
}

/// NVN's identity swizzle (R, G, B, A) packed 3 bits per component.
pub const SWIZZLE_IDENTITY: u16 = 2 | 3 << 3 | 4 << 6 | 5 << 9;

fn component(v: u16) -> vk::ComponentSwizzle {
    match v & 7 {
        0 => vk::ComponentSwizzle::ZERO,
        1 => vk::ComponentSwizzle::ONE,
        2 => vk::ComponentSwizzle::R,
        3 => vk::ComponentSwizzle::G,
        4 => vk::ComponentSwizzle::B,
        _ => vk::ComponentSwizzle::A,
    }
}

/// Optimal-tiling features of `format`, asked of the driver once per device
/// and format: each image made asked two to four times (with
/// `image_format_ok`), and a scene load makes hundreds in one frame.
fn format_features(dev: &Device, format: vk::Format) -> vk::FormatFeatureFlags {
    type Key = (vk::PhysicalDevice, vk::Format);
    static CACHE: std::sync::Mutex<Option<std::collections::HashMap<Key, vk::FormatFeatureFlags>>> = std::sync::Mutex::new(None);
    let key = (dev.physical, format);
    if let Some(f) = CACHE.lock().unwrap().as_ref().and_then(|m| m.get(&key)) {
        return *f;
    }
    let f = unsafe { dev.instance.get_physical_device_format_properties(dev.physical, format) }.optimal_tiling_features;
    CACHE.lock().unwrap().get_or_insert_with(Default::default).insert(key, f);
    f
}

/// Whether the driver makes optimal-tiling images of this kind (cached as
/// `format_features`; vkGetPhysicalDeviceImageFormatProperties).
fn image_format_ok(dev: &Device, format: vk::Format, ty: vk::ImageType, usage: vk::ImageUsageFlags, flags: vk::ImageCreateFlags) -> bool {
    type Key = (vk::PhysicalDevice, vk::Format, vk::ImageType, vk::ImageUsageFlags, vk::ImageCreateFlags);
    static CACHE: std::sync::Mutex<Option<std::collections::HashMap<Key, bool>>> = std::sync::Mutex::new(None);
    let key = (dev.physical, format, ty, usage, flags);
    if let Some(ok) = CACHE.lock().unwrap().as_ref().and_then(|m| m.get(&key)) {
        return *ok;
    }
    let ok = unsafe { dev.instance.get_physical_device_image_format_properties(dev.physical, format, ty, vk::ImageTiling::OPTIMAL, usage, flags) }.is_ok();
    CACHE.lock().unwrap().get_or_insert_with(Default::default).insert(key, ok);
    ok
}

impl Image {
    /// Whether the GPU can have `format` images as storage images.
    pub fn storable(dev: &Device, format: vk::Format) -> bool {
        format_features(dev, format).contains(vk::FormatFeatureFlags::STORAGE_IMAGE)
    }

    /// The format shaders write an sRGB image through (`super::srgb_storage`):
    /// Vulkan has no sRGB storage images. The bytes are written as they are.
    pub fn storage_format(format: vk::Format) -> vk::Format {
        match format {
            vk::Format::R8G8B8A8_SRGB if super::srgb_storage() => vk::Format::R8G8B8A8_UNORM,
            f => f,
        }
    }

    /// What a view in the image's own format may be used for, where that is
    /// less than the image's usage (an sRGB image written as plain RGBA8).
    fn view_usage(storage: bool, format: vk::Format) -> Option<vk::ImageViewUsageCreateInfo<'static>> {
        let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::COLOR_ATTACHMENT;
        (storage && Self::storage_format(format) != format).then(|| vk::ImageViewUsageCreateInfo::default().usage(usage))
    }

    /// Whether the GPU renders to colour images of this format.
    fn renderable(dev: &Device, format: vk::Format) -> bool {
        format_features(dev, format).contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT)
    }

    pub fn new(dev: &Device, surface: Surface) -> Result<Image, String> {
        Self::new_scaled(dev, surface, 1.0)
    }

    /// `surface` made `scale` times larger (resolution scaling): the guest
    /// sees its usual size, the GPU renders more pixels.
    pub fn new_scaled(dev: &Device, surface: Surface, scale: f32) -> Result<Image, String> {
        let (format, bpp) = vk_format(surface.format).ok_or_else(|| format!("NVN format 0x{:x} has no Vulkan format yet", surface.format))?;
        let depth = is_depth(surface.format);
        // Asking for render usage where there is none failed the whole image:
        // Echoes of Wisdom's hearts (an RGB565 mask) were not drawn.
        let sampled_only = !depth && !is_compressed(surface.format) && !Self::renderable(dev, format);
        let attach = if is_compressed(surface.format) || sampled_only {
            vk::ImageUsageFlags::empty()
        } else if depth {
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
        } else {
            vk::ImageUsageFlags::COLOR_ATTACHMENT
        };
        let mut usage = vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED | attach;
        // Colour images whose format allows it may be bound as storage
        // images (super::storage_images; per game).
        let storage = attach == vk::ImageUsageFlags::COLOR_ATTACHMENT
            && super::storage_images()
            && super::storage_wanted(surface.addr, surface.kind == Kind::Tex3D)
            && Self::storable(dev, Self::storage_format(format));
        if storage {
            usage |= vk::ImageUsageFlags::STORAGE;
        }
        let three_d = surface.kind == Kind::Tex3D;
        let (image_type, base_flags) = if three_d {
            (vk::ImageType::TYPE_3D, vk::ImageCreateFlags::TYPE_2D_ARRAY_COMPATIBLE)
        } else {
            (vk::ImageType::TYPE_2D, vk::ImageCreateFlags::empty())
        };
        let alias = if storage && Self::storage_format(format) != format {
            vk::ImageCreateFlags::MUTABLE_FORMAT | vk::ImageCreateFlags::EXTENDED_USAGE
        } else {
            vk::ImageCreateFlags::empty()
        };
        let base_flags = base_flags | alias;
        // (Feedback loop usage can cost compression too: only for targets seen
        // sampled by a draw into them, Backend::loop_ready.)
        let looped = attach == vk::ImageUsageFlags::COLOR_ATTACHMENT && dev.feedback_loop && super::loop_wanted(surface.addr) && {
            let with = usage | vk::ImageUsageFlags::ATTACHMENT_FEEDBACK_LOOP_EXT;
            image_format_ok(dev, format, image_type, with, base_flags)
        };
        if looped {
            usage |= vk::ImageUsageFlags::ATTACHMENT_FEEDBACK_LOOP_EXT;
        }
        let supported = image_format_ok(dev, format, image_type, usage, base_flags);
        // ASTC without GPU support: decoded to RGBA8 when loaded.
        let astc = !supported && is_astc(surface.format);
        // (Or, per game, encoded again as BC7: `super::bc7`.)
        let bc7 = if surface.format >= 0x79 + 14 { vk::Format::BC7_SRGB_BLOCK } else { vk::Format::BC7_UNORM_BLOCK };
        let bc7 = (astc && super::astc_bc7() && image_format_ok(dev, bc7, image_type, usage, base_flags)).then_some(bc7);
        let format = if let Some(f) = bc7 {
            f
        } else if astc {
            if surface.format >= 0x79 + 14 {
                vk::Format::R8G8B8A8_SRGB
            } else {
                vk::Format::R8G8B8A8_UNORM
            }
        } else {
            format
        };
        if !supported && !astc {
            return Err(format!("{format:?} (NVN format 0x{:x}) is not supported by this GPU", surface.format));
        }
        let max_levels = 32 - surface.width.max(surface.height).max(1).leading_zeros();
        let levels = surface.level_count().min(max_levels);
        let layers = surface.layer_count();
        let cube = matches!(surface.kind, Kind::Cube | Kind::CubeArray) && surface.width == surface.height && layers.is_multiple_of(6);
        // Square arrays of whole cubes can be viewed as cubes too: titles
        // render cube maps as arrays and sample them as cubes.
        let cube_compatible = !three_d && surface.width == surface.height && layers >= 6 && layers.is_multiple_of(6);
        let info = vk::ImageCreateInfo::default()
            .flags(if cube_compatible { vk::ImageCreateFlags::CUBE_COMPATIBLE | alias } else { base_flags })
            .image_type(image_type)
            .format(format)
            .extent(vk::Extent3D {
                width: scaled(surface.width, scale),
                height: scaled(surface.height, scale),
                depth: if three_d { layers } else { 1 },
            })
            .mip_levels(levels)
            .array_layers(if three_d { 1 } else { layers })
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let d = &dev.device;
        let kind = if three_d {
            Kind::Tex3D
        } else if cube {
            surface.kind
        } else if layers > 1 {
            Kind::Array
        } else {
            Kind::Tex2D
        };
        let spare_key = SpareKey {
            nvn_format: surface.format,
            format,
            extent: (info.extent.width, info.extent.height, info.extent.depth),
            levels,
            layers: info.array_layers,
            usage: info.usage,
            flags: info.flags,
            kind,
            storage,
            depth,
        };
        let got = spare_images().then(|| take_spare(d.handle(), &spare_key)).flatten();
        let (image, memory, heap, [view, sample_view, array_view], bytes) = match got {
            // (Its contents are undefined, as a new image's: it is loaded or
            // drawn into as one.)
            Some(p) => (p.image, p.memory, Some(p.heap), p.views, p.bytes),
            None => {
                let image = unsafe { d.create_image(&info, None) }.map_err(|e| format!("vkCreateImage: {e}"))?;
                let req = unsafe { d.get_image_memory_requirements(image) };
                let mt = dev
                    .memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
                    .ok_or("no device memory type")?;
                let (memory, offset, heap) = match heap_alloc(d, mt, req.size, req.alignment, !is_compressed(surface.format) && surface.level_count() == 1) {
                    Ok(r) => r,
                    Err(e) => {
                        unsafe { d.destroy_image(image, None) };
                        return Err(e);
                    }
                };
                unsafe { d.bind_image_memory(image, memory, offset) }.map_err(|e| format!("vkBindImageMemory: {e}"))?;
                let aspect = aspect_of(format, depth);
                // Sampling a depth-stencil image reads depth.
                let sample_aspect = if depth && aspect.contains(vk::ImageAspectFlags::DEPTH) {
                    vk::ImageAspectFlags::DEPTH
                } else {
                    aspect
                };
                let make = |ty: vk::ImageViewType, aspect: vk::ImageAspectFlags, levels: u32, layers: u32| {
                    let mut usage = Self::view_usage(storage, format);
                    let mut info = vk::ImageViewCreateInfo::default()
                        .image(image)
                        .view_type(ty)
                        .format(format)
                        .subresource_range(vk::ImageSubresourceRange::default().aspect_mask(aspect).level_count(levels).layer_count(layers));
                    if let Some(u) = &mut usage {
                        info = info.push_next(u);
                    }
                    unsafe { d.create_image_view(&info, None) }.map_err(|e| format!("vkCreateImageView: {e}"))
                };
                let view = make(vk::ImageViewType::TYPE_2D, aspect, 1, 1)?;
                let sample_view = match kind {
                    Kind::Tex3D => make(vk::ImageViewType::TYPE_3D, sample_aspect, levels, 1)?,
                    Kind::Cube => make(kind.view_type(), sample_aspect, levels, 6)?,
                    _ => make(kind.view_type(), sample_aspect, levels, layers)?,
                };
                // (The 2D array view is made when first asked for:
                // `view_as`. Most textures never are, and a scene load
                // makes hundreds of images in one frame.)
                (image, memory, heap, [view, sample_view, vk::ImageView::null()], req.size)
            }
        };
        Ok(Image {
            surface,
            image,
            memory,
            heap,
            view,
            sample_view,
            array_view,
            kind,
            cube_compatible,
            levels,
            extra_views: Vec::new(),
            attach_views: Vec::new(),
            format,
            bpp,
            depth,
            layout: vk::ImageLayout::UNDEFINED,
            dirty: false,
            rendered: false,
            fingerprint: 0,
            chunk_fps: Vec::new(),
            chunk_next: 0,
            dynamic: false,
            checked: u64::MAX,
            stable: 0,
            verify: false,
            watch: Vec::new(),
            stale: false,
            scale,
            shadow: None,
            astc,
            storage,
            looped,
            loop_refused: false,
            sampled_only,
            bc7: bc7.is_some(),
            bytes,
            used: 0,
            // (Apart for every image made: a twin of an image gone can't
            // match one made later with a recycled handle.)
            writes: {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                NEXT.fetch_add(1 << 32, std::sync::atomic::Ordering::Relaxed)
            },
            spare_key,
        })
    }

    /// Level `level`'s size on the GPU (the guest size times the scale).
    pub fn dims(&self, level: u32) -> (u32, u32) {
        (
            (scaled(self.surface.width, self.scale) >> level).max(1),
            (scaled(self.surface.height, self.scale) >> level).max(1),
        )
    }

    /// Whether it may be rendered at a scale (by kind, size and format).
    pub fn scalable(&self) -> bool {
        scalable_surface(&self.surface)
    }

    pub fn aspect(&self) -> vk::ImageAspectFlags {
        aspect_of(self.format, self.depth)
    }

    /// Where layer `layer` of the surface is in the image: (array layer,
    /// depth offset): a 3D image's slices are depth, not array layers.
    pub fn slice(&self, layer: u32) -> (u32, i32) {
        if self.kind == Kind::Tex3D { (0, layer as i32) } else { (layer, 0) }
    }

    /// A 2D view of `layer` at mip `level` (rendering into a cube face,
    /// array layer or smaller level); level 0 of layer 0 is `view`.
    pub fn attachment_view(&mut self, d: &ash::Device, layer: u32, level: u32) -> vk::ImageView {
        let (layer, level) = (
            layer.min(self.surface.layer_count().saturating_sub(1)),
            level.min(self.levels.saturating_sub(1)),
        );
        // A 3D image's own view is 3D, which can't be a render target: its
        // slices (slice 0 too) render through 2D views (the image is 2D
        // array compatible). Animal Crossing builds its 8x8x8 colour grading
        // cube in one pass with a slice per target; with slice 0 bound as the
        // 3D view the cube stayed black, and so did the airport's picture.
        if (layer, level) == (0, 0) && self.kind != Kind::Tex3D {
            return self.view;
        }
        if let Some((_, v)) = self.attach_views.iter().find(|(k, _)| *k == (layer, level)) {
            return *v;
        }
        let info = vk::ImageViewCreateInfo::default()
            .image(self.image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(self.format)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(self.aspect())
                    .base_mip_level(level)
                    .level_count(1)
                    .base_array_layer(layer)
                    .layer_count(1),
            );
        let mut usage = Self::view_usage(self.storage, self.format);
        let info = match &mut usage {
            Some(u) => info.push_next(u),
            None => info,
        };
        match unsafe { d.create_image_view(&info, None) } {
            Ok(v) => {
                self.attach_views.push(((layer, level), v));
                v
            }
            Err(_) => self.view,
        }
    }

    /// A 2D array view of layers 0..`count` at mip `level`, to render a
    /// layered pass into (a 3D image's slices as layers). Cached with the
    /// single-layer views under layer `LAYERED | count`.
    pub fn layered_view(&mut self, d: &ash::Device, level: u32, count: u32) -> vk::ImageView {
        const LAYERED: u32 = 0x8000_0000;
        let level = level.min(self.levels.saturating_sub(1));
        let count = count.min(self.surface.layer_count()).max(1);
        if let Some((_, v)) = self.attach_views.iter().find(|(k, _)| *k == (LAYERED | count, level)) {
            return *v;
        }
        let info = vk::ImageViewCreateInfo::default()
            .image(self.image)
            .view_type(vk::ImageViewType::TYPE_2D_ARRAY)
            .format(self.format)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(self.aspect())
                    .base_mip_level(level)
                    .level_count(1)
                    .base_array_layer(0)
                    .layer_count(count),
            );
        let mut usage = Self::view_usage(self.storage, self.format);
        let info = match &mut usage {
            Some(u) => info.push_next(u),
            None => info,
        };
        match unsafe { d.create_image_view(&info, None) } {
            Ok(v) => {
                self.attach_views.push(((LAYERED | count, level), v));
                v
            }
            Err(_) => self.attachment_view(d, 0, level),
        }
    }

    /// The first layer and how many a view of `range` (nvn::draw::texture)
    /// has.
    fn view_layers(&self, range: u64) -> (u32, u32) {
        let all = self.surface.layer_count();
        let (first, n) = ((range >> 32 & 0x3FF) as u32, (range >> 42 & 0x3FF) as u32);
        if n == 0 || first >= all { (0, all) } else { (first, n.min(all - first)) }
    }

    /// A sampling view as `want` with swizzle `swizzle` (made once, then cached).
    /// A view for binding as a storage image: identity swizzle, one
    /// level (None: the image was not made with storage usage, or has no
    /// such level).
    pub fn storage_view(&mut self, d: &ash::Device, want: vk::ImageViewType, range: u64) -> Option<vk::ImageView> {
        let level = (range >> 16 & 0xF) as u32;
        let (first, n) = self.view_layers(range);
        if !self.storage || level >= self.levels {
            return None;
        }
        // (Kept among the extra views under a swizzle no sampling view has.)
        const STORAGE_KEY: u64 = 0x4000;
        let key = STORAGE_KEY | range;
        if let Some((_, _, v)) = self.extra_views.iter().find(|(t, s, _)| *t == want && *s == key) {
            return Some(*v);
        }
        let layer_count = match want {
            vk::ImageViewType::TYPE_2D | vk::ImageViewType::TYPE_3D => 1,
            _ => n,
        };
        let view = unsafe {
            d.create_image_view(
                &vk::ImageViewCreateInfo::default().image(self.image).view_type(want).format(Self::storage_format(self.format)).subresource_range(
                    vk::ImageSubresourceRange::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .base_mip_level(level)
                        .level_count(1)
                        .base_array_layer(first)
                        .layer_count(layer_count),
                ),
                None,
            )
        }
        .ok()?;
        self.extra_views.push((want, key, view));
        Some(view)
    }

    /// `swizzle`: NVN's component swizzle (12 bits, 0: identity) and bit 15
    /// for the stencil of a depth/stencil image; above, the levels and
    /// layers seen (nvn::draw::texture).
    /// The image's 2D array view of every level and layer (a 3D image's
    /// slices as layers, one level), made on first use.
    fn make_array_view(&self, d: &ash::Device) -> Option<vk::ImageView> {
        let aspect = self.aspect();
        let aspect = if self.depth && aspect.contains(vk::ImageAspectFlags::DEPTH) { vk::ImageAspectFlags::DEPTH } else { aspect };
        let three_d = self.kind == Kind::Tex3D;
        let layers = self.surface.layer_count();
        let mut usage = Self::view_usage(self.storage, self.format);
        let mut info = vk::ImageViewCreateInfo::default()
            .image(self.image)
            .view_type(vk::ImageViewType::TYPE_2D_ARRAY)
            .format(self.format)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(aspect)
                    .level_count(if three_d { 1 } else { self.levels })
                    .layer_count(layers),
            );
        if let Some(u) = &mut usage {
            info = info.push_next(u);
        }
        unsafe { d.create_image_view(&info, None) }.ok()
    }

    pub fn view_as(&mut self, d: &ash::Device, want: vk::ImageViewType, swizzle: u64) -> Option<vk::ImageView> {
        let stencil = swizzle & 0x8000 != 0 && self.aspect().contains(vk::ImageAspectFlags::STENCIL);
        let range = swizzle & !0xFFFF;
        let first = ((range >> 16 & 0xF) as u32).min(self.levels - 1);
        let swizzle = (swizzle & 0x0FFF) as u16;
        let swizzle = if swizzle == 0 { SWIZZLE_IDENTITY } else { swizzle };
        let (first_layer, layers) = self.view_layers(range);
        // Which views this image can give.
        let ok = want == self.kind.view_type()
            || want == vk::ImageViewType::TYPE_2D_ARRAY
            || want == vk::ImageViewType::TYPE_2D
            || (want == vk::ImageViewType::CUBE && self.kind == Kind::CubeArray)
            || (self.cube_compatible && matches!(want, vk::ImageViewType::CUBE | vk::ImageViewType::CUBE_ARRAY));
        if !ok {
            return None;
        }
        if swizzle == SWIZZLE_IDENTITY && !stencil && range == 0 {
            if want == self.kind.view_type() {
                return Some(self.sample_view);
            }
            if want == vk::ImageViewType::TYPE_2D_ARRAY {
                if self.array_view == vk::ImageView::null() {
                    self.array_view = self.make_array_view(d)?;
                }
                return Some(self.array_view);
            }
        }
        // (Stencil views are kept with bit 15 set in their swizzle.)
        let key = u64::from(swizzle) | (stencil as u64) << 15 | range;
        if let Some((_, _, v)) = self.extra_views.iter().find(|(t, s, _)| *t == want && *s == key) {
            return Some(*v);
        }
        let aspect = if stencil {
            vk::ImageAspectFlags::STENCIL
        } else if self.depth && self.aspect().contains(vk::ImageAspectFlags::DEPTH) {
            vk::ImageAspectFlags::DEPTH
        } else {
            self.aspect()
        };
        let layer_count = match want {
            vk::ImageViewType::TYPE_2D | vk::ImageViewType::TYPE_3D => 1,
            vk::ImageViewType::CUBE => 6,
            _ => layers,
        };
        // 2D views of a 3D image's slices take one level.
        let level_count = if self.kind == Kind::Tex3D && want != vk::ImageViewType::TYPE_3D {
            1
        } else if range >> 20 & 0x1F != 0 {
            ((range >> 20 & 0x1F) as u32).clamp(1, self.levels - first)
        } else {
            self.levels
        };
        let mapping = vk::ComponentMapping {
            r: component(swizzle),
            g: component(swizzle >> 3),
            b: component(swizzle >> 6),
            a: component(swizzle >> 9),
        };
        if crate::env_flag!("SWRC_TEXLOG") {
            eprintln!(
                "[vk] view of {:?} {}x{} as {want:?} with swizzle {swizzle:03x}: {mapping:?}",
                self.format, self.surface.width, self.surface.height
            );
        }
        let mut usage = Self::view_usage(self.storage, self.format);
        let mut info = vk::ImageViewCreateInfo::default()
            .image(self.image)
            .view_type(want)
            .format(self.format)
            .components(mapping)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(aspect)
                    .base_mip_level(first)
                    .level_count(level_count)
                    .base_array_layer(first_layer)
                    .layer_count(layer_count),
            );
        if let Some(u) = &mut usage {
            info = info.push_next(u);
        }
        let view = unsafe { d.create_image_view(&info, None) }.ok()?;
        self.extra_views.push((want, key, view));
        Some(view)
    }

    /// Records a layout transition (full pipeline barrier; correctness first).
    pub fn transition(&mut self, d: &ash::Device, cb: vk::CommandBuffer, to: vk::ImageLayout) {
        if self.layout == to {
            return;
        }
        let barrier = vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
            .old_layout(self.layout)
            .new_layout(to)
            .image(self.image)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(self.aspect())
                    .level_count(vk::REMAINING_MIP_LEVELS)
                    .layer_count(vk::REMAINING_ARRAY_LAYERS),
            );
        let barriers = [barrier];
        unsafe { d.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().image_memory_barriers(&barriers)) };
        self.layout = to;
    }

    /// Destroys the image once the GPU is done with it, or keeps its
    /// Vulkan image and views for a later image of its shape (`SPARES`).
    pub fn retire(self, d: &ash::Device) {
        let Some(heap) = self.heap.filter(|_| self.bytes <= SPARE_MOST_BYTES && spare_images()) else { return self.destroy(d) };
        unsafe {
            for (_, v) in &self.attach_views {
                d.destroy_image_view(*v, None);
            }
            for (_, _, v) in &self.extra_views {
                d.destroy_image_view(*v, None);
            }
        }
        if let Some(sh) = &self.shadow {
            sh.destroy(d);
        }
        let mut gone = Vec::new();
        {
            let mut s = SPARES.lock().unwrap();
            s.push_back(Spare {
                key: self.spare_key,
                device: d.handle(),
                image: self.image,
                memory: self.memory,
                heap,
                views: [self.view, self.sample_view, self.array_view],
                bytes: self.bytes,
            });
            let mut bytes: u64 = s.iter().map(|p| p.bytes).sum();
            while s.len() > SPARES_MOST || bytes > SPARE_BYTES {
                let Some(p) = s.pop_front() else { break };
                bytes -= p.bytes;
                gone.push(p);
            }
        }
        for p in gone {
            destroy_spare(d, p);
        }
    }

    pub fn destroy(&self, d: &ash::Device) {
        unsafe {
            d.destroy_image_view(self.view, None);
            d.destroy_image_view(self.sample_view, None);
            d.destroy_image_view(self.array_view, None);
            for (_, v) in &self.attach_views {
                d.destroy_image_view(*v, None);
            }
            for (_, _, v) in &self.extra_views {
                d.destroy_image_view(*v, None);
            }
            if let Some(sh) = &self.shadow {
                sh.destroy(d);
            }
            d.destroy_image(self.image, None);
            match self.heap {
                Some(slot) => heap_free(slot),
                None => d.free_memory(self.memory, None),
            }
        }
    }
}

/// An image's place in a shared block: (block, offset, size).
#[derive(Clone, Copy, Debug)]
struct HeapSlot(usize, u64, u64);

/// A block of device memory that images are placed in. A vkAllocateMemory
/// per image was most of the cost of creating one (an area load makes
/// hundreds: 53 ms of 59 for 621 in Postwick).
struct Block {
    memory_type: u32,
    memory: vk::DeviceMemory,
    /// Free ranges (offset, size), by offset, merged.
    free: Vec<(u64, u64)>,
}

const BLOCK_SIZE: u64 = 64 << 20;
/// Bigger images get an allocation of their own.
const DEDICATED_OVER: u64 = 16 << 20;

static HEAP: std::sync::Mutex<Vec<Block>> = std::sync::Mutex::new(Vec::new());

/// First fit of `size` at `align` in `free`: the offset, with the range cut out.
fn fit(free: &mut Vec<(u64, u64)>, size: u64, align: u64) -> Option<u64> {
    let align = align.max(1);
    for i in 0..free.len() {
        let (o, l) = free[i];
        let at = o.next_multiple_of(align);
        if at + size > o + l {
            continue;
        }
        let mut pieces = Vec::with_capacity(2);
        if at > o {
            pieces.push((o, at - o));
        }
        if at + size < o + l {
            pieces.push((at + size, o + l - at - size));
        }
        free.splice(i..=i, pieces);
        return Some(at);
    }
    None
}

/// Returns [offset, offset + size) to `free`, merging with its neighbours.
fn release(free: &mut Vec<(u64, u64)>, offset: u64, size: u64) {
    let i = free.partition_point(|(o, _)| *o < offset);
    free.insert(i, (offset, size));
    if i + 1 < free.len() && free[i].0 + free[i].1 == free[i + 1].0 {
        free[i].1 += free[i + 1].1;
        free.remove(i + 1);
    }
    if i > 0 && free[i - 1].0 + free[i - 1].1 == free[i].0 {
        free[i - 1].1 += free[i].1;
        free.remove(i);
    }
}

fn heap_alloc(d: &ash::Device, mt: u32, size: u64, align: u64, needed: bool) -> Result<(vk::DeviceMemory, u64, Option<HeapSlot>), String> {
    let dedicated = |size: u64| {
        // (An image with one level that isn't compressed is what games draw
        // into.)
        if needed { super::room::check_needed(size)? } else { super::room::check(size)? }
        unsafe { d.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(size).memory_type_index(mt), None) }
            .map_err(|e| format!("vkAllocateMemory: {e}"))
    };
    if size > DEDICATED_OVER || crate::env_flag!("SWRC_NO_IMAGE_HEAP") {
        return Ok((dedicated(size)?, 0, None));
    }
    let mut heap = HEAP.lock().unwrap();
    for (i, b) in heap.iter_mut().enumerate() {
        if b.memory_type == mt
            && let Some(at) = fit(&mut b.free, size, align)
        {
            return Ok((b.memory, at, Some(HeapSlot(i, at, size))));
        }
    }
    // A new block; out of device memory, the image gets its own allocation.
    let Ok(memory) = dedicated(BLOCK_SIZE) else {
        return Ok((dedicated(size)?, 0, None));
    };
    let mut b = Block {
        memory_type: mt,
        memory,
        free: vec![(0, BLOCK_SIZE)],
    };
    let at = fit(&mut b.free, size, align).expect("a new block fits a small image");
    // (In the place of a block given back, if there is one.)
    let i = heap.iter().position(|b| b.memory == vk::DeviceMemory::null()).unwrap_or(heap.len());
    if i == heap.len() {
        heap.push(b);
    } else {
        heap[i] = b;
    }
    Ok((memory, at, Some(HeapSlot(i, at, size))))
}

fn heap_free(slot: HeapSlot) {
    if let Some(b) = HEAP.lock().unwrap().get_mut(slot.0) {
        release(&mut b.free, slot.1, slot.2);
    }
}

/// Bytes free inside the shared blocks: device memory the driver counts as
/// used, but new images are placed in.
pub fn heap_unused() -> u64 {
    HEAP.lock().unwrap().iter().flat_map(|b| b.free.iter().map(|f| f.1)).sum()
}

/// Gives blocks with no image left in them back to the driver, but the
/// first `keep`. (Their places stay: images name their block by number.)
pub fn heap_trim(d: &ash::Device, keep: usize) {
    let mut kept = 0;
    for b in HEAP.lock().unwrap().iter_mut() {
        if b.free != [(0, BLOCK_SIZE)] {
            continue;
        }
        kept += 1;
        if kept > keep {
            unsafe { d.free_memory(b.memory, None) };
            b.memory = vk::DeviceMemory::null();
            b.free.clear();
        }
    }
}

fn aspect_of(format: vk::Format, depth: bool) -> vk::ImageAspectFlags {
    if !depth {
        return vk::ImageAspectFlags::COLOR;
    }
    match format {
        vk::Format::D24_UNORM_S8_UINT | vk::Format::D32_SFLOAT_S8_UINT => vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL,
        vk::Format::S8_UINT => vk::ImageAspectFlags::STENCIL,
        _ => vk::ImageAspectFlags::DEPTH,
    }
}

/// `v` guest pixels at `scale` (at least one).
pub fn scaled(v: u32, scale: f32) -> u32 {
    if scale == 1.0 { v.max(1) } else { ((v as f32 * scale).round() as u32).max(1) }
}

/// Copies every level and layer of `src` into `dst` (the same surface at the
/// same scale).
pub fn copy_all(d: &ash::Device, cb: vk::CommandBuffer, src: &Image, dst: &Image) {
    let three_d = src.surface.kind == Kind::Tex3D;
    let layers = src.surface.layer_count();
    let regions: Vec<vk::ImageCopy> = (0..src.levels.min(dst.levels))
        .map(|l| {
            let (width, height) = src.dims(l);
            let sub = vk::ImageSubresourceLayers::default()
                .aspect_mask(src.aspect())
                .mip_level(l)
                .layer_count(if three_d { 1 } else { layers });
            vk::ImageCopy::default().src_subresource(sub).dst_subresource(sub).extent(vk::Extent3D {
                width,
                height,
                depth: if three_d { (layers >> l).max(1) } else { 1 },
            })
        })
        .collect();
    unsafe { d.cmd_copy_image(cb, src.image, vk::ImageLayout::GENERAL, dst.image, vk::ImageLayout::GENERAL, &regions) };
}

/// Copies a compressed image into an uncompressed one of one texel per
/// block or back (`Surface::aliases`): the uncompressed one holds the
/// blocks in its top-left texels, at every level.
pub fn copy_blocks(d: &ash::Device, cb: vk::CommandBuffer, src: &Image, dst: &Image) {
    let compressed = if is_compressed(src.surface.format) { src } else { dst };
    let (bw, bh) = block_dims(compressed.surface.format);
    let regions: Vec<vk::ImageCopy> = (0..src.levels.min(dst.levels))
        .map(|l| {
            let (w, h) = compressed.dims(l);
            // The extent is in the source's texels.
            let (ew, eh) = if is_compressed(src.surface.format) { (w, h) } else { (w.div_ceil(bw), h.div_ceil(bh)) };
            let sub = |img: &Image| vk::ImageSubresourceLayers::default().aspect_mask(img.aspect()).mip_level(l).layer_count(1);
            vk::ImageCopy::default().src_subresource(sub(src)).dst_subresource(sub(dst)).extent(vk::Extent3D {
                width: ew,
                height: eh,
                depth: 1,
            })
        })
        .collect();
    unsafe { d.cmd_copy_image(cb, src.image, vk::ImageLayout::GENERAL, dst.image, vk::ImageLayout::GENERAL, &regions) };
}

/// Blits every level and layer of `src` into `dst` (images of one surface
/// at different scales).
pub fn blit_all(d: &ash::Device, cb: vk::CommandBuffer, src: &Image, dst: &Image) {
    let layers = src.surface.layer_count().min(dst.surface.layer_count());
    let levels = src.levels.min(dst.levels);
    // A 3D image's slices are its depth, not layers: one layer, and the
    // depth in the offsets (32 layers of one were blitted, past the image).
    let three_d = src.kind == Kind::Tex3D || dst.kind == Kind::Tex3D;
    let int = matches!(format!("{:?}", src.format).as_str(), f if f.contains("INT"));
    let filter = if src.depth || int { vk::Filter::NEAREST } else { vk::Filter::LINEAR };
    let regions: Vec<vk::ImageBlit> = (0..levels)
        .map(|l| {
            let (sw, sh) = src.dims(l);
            let (dw, dh) = dst.dims(l);
            let z = if three_d { (layers >> l).max(1) as i32 } else { 1 };
            let sub = |img: &Image| {
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(img.aspect())
                    .mip_level(l)
                    .base_array_layer(0)
                    .layer_count(if three_d { 1 } else { layers })
            };
            vk::ImageBlit::default()
                .src_subresource(sub(src))
                .src_offsets([
                    vk::Offset3D::default(),
                    vk::Offset3D {
                        x: sw as i32,
                        y: sh as i32,
                        z,
                    },
                ])
                .dst_subresource(sub(dst))
                .dst_offsets([
                    vk::Offset3D::default(),
                    vk::Offset3D {
                        x: dw as i32,
                        y: dh as i32,
                        z,
                    },
                ])
        })
        .collect();
    blit(d, cb, src.image, dst.image, &regions, filter);
}

/// Each region of a depth-stencil blit as two, one per aspect: AMD's Linux
/// driver (RADV) writes nothing for one region with both aspects and reports
/// no error (Legends Z-A black at any resolution but its own, a player's
/// analysis: GitHub issue #5). Other regions are kept as they are.
pub fn split_aspects(regions: &[vk::ImageBlit]) -> Vec<vk::ImageBlit> {
    let both = vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL;
    let mut out = Vec::with_capacity(regions.len() * 2);
    for r in regions {
        if r.src_subresource.aspect_mask.contains(both) && r.dst_subresource.aspect_mask.contains(both) {
            for a in [vk::ImageAspectFlags::DEPTH, vk::ImageAspectFlags::STENCIL] {
                let mut one = *r;
                one.src_subresource.aspect_mask = a;
                one.dst_subresource.aspect_mask = a;
                out.push(one);
            }
        } else {
            out.push(*r);
        }
    }
    out
}

/// vkCmdBlitImage between two images in GENERAL layout, depth-stencil
/// regions split per aspect (`split_aspects`).
pub fn blit(d: &ash::Device, cb: vk::CommandBuffer, src: vk::Image, dst: vk::Image, regions: &[vk::ImageBlit], filter: vk::Filter) {
    let regions = split_aspects(regions);
    unsafe { d.cmd_blit_image(cb, src, vk::ImageLayout::GENERAL, dst, vk::ImageLayout::GENERAL, &regions, filter) };
}

/// Image heap blocks and their free bytes, for SWRC_MEMLOG.
pub fn heap_report() -> String {
    let h = HEAP.lock().unwrap();
    let free: u64 = h.iter().flat_map(|b| b.free.iter().map(|f| f.1)).sum();
    format!("image heap {} blocks, {} MB free", h.len(), free >> 20)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_stencil_blits_go_one_aspect_at_a_time() {
        let both = vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL;
        let region = |a: vk::ImageAspectFlags, level: u32| {
            let sub = vk::ImageSubresourceLayers::default().aspect_mask(a).mip_level(level).layer_count(1);
            vk::ImageBlit::default().src_subresource(sub).dst_subresource(sub)
        };
        let out = split_aspects(&[region(both, 0), region(vk::ImageAspectFlags::COLOR, 1), region(both, 2)]);
        let got: Vec<(vk::ImageAspectFlags, vk::ImageAspectFlags, u32)> =
            out.iter().map(|r| (r.src_subresource.aspect_mask, r.dst_subresource.aspect_mask, r.src_subresource.mip_level)).collect();
        let (d, s, c) = (vk::ImageAspectFlags::DEPTH, vk::ImageAspectFlags::STENCIL, vk::ImageAspectFlags::COLOR);
        assert_eq!(got, vec![(d, d, 0), (s, s, 0), (c, c, 1), (d, d, 2), (s, s, 2)]);
        // Depth only stays one region.
        assert_eq!(split_aspects(&[region(d, 0)]).len(), 1);
    }

    #[test]
    fn image_heap_fits_aligns_and_merges() {
        let mut free = vec![(0u64, 1000u64)];
        assert_eq!(fit(&mut free, 100, 1), Some(0));
        assert_eq!(fit(&mut free, 100, 256), Some(256));
        assert_eq!(free, vec![(100, 156), (356, 644)]);
        release(&mut free, 256, 100);
        assert_eq!(free, vec![(100, 900)]);
        release(&mut free, 0, 100);
        assert_eq!(free, vec![(0, 1000)]);
        assert_eq!(fit(&mut free, 2000, 1), None);
    }

    #[test]
    fn chunks_find_a_change_the_samples_miss() {
        // 8 MB (two slices): a "glyph" written between the 64-byte samples.
        let mut bytes = vec![0u8; 0x80_0000];
        let (fp, chunks) = (fingerprint(&bytes), chunk_fingerprints(&bytes));
        assert_eq!(chunks.len(), 2);
        bytes[0x40_0000 + 0x1234] = 0xFF;
        assert_eq!(fingerprint(&bytes), fp, "the sampled fingerprint misses it (why letters went missing)");
        assert_eq!(chunk_fingerprint(&bytes, 0), chunks[0]);
        assert_ne!(chunk_fingerprint(&bytes, 1), chunks[1]);
    }

    #[test]
    fn unpack_rows_matches_per_texel_unpack() {
        // Pseudo-random guest bytes; several sizes, texel sizes and block heights.
        let guest: Vec<u8> = (0..1u32 << 20).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        // (format, bpp): R8, RGBA8, RGBA16F, RGBA32F, BC1 (8-byte blocks), BC7 (16).
        for (format, bpp) in [(0x01u32, 1u32), (0x25, 4), (0x29, 8), (0x2E, 16), (0x42, 8), (0x4D, 16)] {
            for (w, h) in [(1u32, 1u32), (7, 5), (64, 64), (100, 37), (300, 129)] {
                for tile_h in 0..5 {
                    for stride in [0u32, 0] {
                        let s = Surface::texture(0, w, h, format, tile_h, stride, 1, 1, 1, 0);
                        let want = s.unpack_texels(bpp, &guest);
                        let (_, bh) = s.blocks();
                        let mut got = vec![0u8; want.len()];
                        // In two bands, as uploads split them.
                        let mid = bh / 2;
                        let row = want.len() / bh as usize;
                        let (a, b) = got.split_at_mut(mid as usize * row);
                        s.unpack_rows(bpp, &guest, 0, mid, a);
                        s.unpack_rows(bpp, &guest, mid, bh, b);
                        assert!(got == want, "format {format:x} {w}x{h} tile_h {tile_h}");
                        // Packing writes the same bytes as block by block.
                        let mut a = vec![0x5Au8; s.guest_size(bpp) as usize];
                        let mut b = a.clone();
                        let rows: Vec<u8> = (0..want.len()).map(|i| (i * 7 % 251) as u8).collect();
                        s.pack(bpp, &rows, &mut a);
                        s.pack_texels(bpp, &rows, &mut b);
                        assert!(a == b, "pack: format {format:x} {w}x{h} tile_h {tile_h}");
                    }
                }
            }
        }
        // Linear (pitched) surfaces.
        let s = Surface::texture(0, 50, 20, 0x25, 0, 256, 1, 1, 1, 0);
        let want = s.unpack_texels(4, &guest);
        let mut got = vec![0u8; want.len()];
        s.unpack_rows(4, &guest, 0, 20, &mut got);
        assert_eq!(got, want);
    }

    #[test]
    fn scales_only_screen_like_targets() {
        let t = |w, h, levels| Surface::texture(0x1000, w, h, 0x3F, 4, 0, 1, levels, 1, 0);
        // The screen and its half.
        assert!(scalable_surface(&t(1280, 720, 1)));
        assert!(scalable_surface(&t(1920, 1080, 1)));
        assert!(scalable_surface(&t(640, 360, 3)));
        // A cached piece of the interface.
        assert!(scalable_surface(&t(400, 200, 1)));
        // A simulation grid, a shadow map, a bloom pyramid and its levels' scratch targets.
        assert!(!scalable_surface(&t(256, 256, 1)));
        assert!(!scalable_surface(&t(1536, 1536, 1)));
        assert!(!scalable_surface(&t(320, 180, 5)));
        assert!(!scalable_surface(&t(160, 90, 1)));
        assert!(!scalable_surface(&t(480, 270, 1)));
        assert!(!scalable_surface(&t(40, 22, 1)));
        // Pitch linear: a 960x540 photo the CPU fills stays at its size; a
        // screen-wide one is scaled like the screen.
        let linear = |w: u32, h| Surface::texture(0x1000, w, h, 0x25, 0, w * 4, 1, 1, 1, 0);
        assert!(!scalable_surface(&linear(960, 540)));
        assert!(scalable_surface(&linear(1280, 720)));
        assert!(scalable_surface(&linear(1920, 1080)));
    }

    #[test]
    fn lays_out_levels_and_layers() {
        // A 256x256 RGBA8 array of 3 layers with 4 levels: levels follow each
        // other inside a layer, shrinking, and fit in the layer.
        let s = Surface::texture(0x1000, 256, 256, 0x25, 4, 0, 4, 4, 3, 0);
        assert_eq!((s.kind, s.layer_count(), s.level_count()), (Kind::Array, 3, 4));
        let mut end = 0;
        for l in 0..4 {
            let ls = s.level(0, l);
            assert_eq!(ls.width, 256 >> l);
            assert!(ls.addr - s.addr >= end, "level {l} overlaps the previous one");
            end = ls.addr - s.addr + ls.guest_size(4);
        }
        assert!(end <= s.layer_size);
        assert_eq!(s.level(2, 0).addr, s.addr + 2 * s.layer_size);
        assert_eq!(s.total_size(4), 3 * s.layer_size);
        // The same texture named twice gives the same surface.
        assert_eq!(s, Surface::texture(0x1000, 256, 256, 0x25, 4, 0, 4, 4, 3, 0));
    }

    #[test]
    fn packs_and_unpacks_block_linear() {
        let s = Surface {
            addr: 0,
            width: 40,
            height: 20,
            format: 0x25,
            tile_h: 1,
            stride: 0,
            ..Default::default()
        };
        let rows: Vec<u8> = (0..40 * 20 * 4).map(|i| (i * 7 % 251) as u8).collect();
        let mut guest = vec![0u8; s.guest_size(4) as usize];
        s.pack(4, &rows, &mut guest);
        assert_eq!(s.unpack(4, &guest), rows);
        let lin = Surface { stride: 192, tile_h: 0, ..s };
        let mut guest = vec![0u8; lin.guest_size(4) as usize];
        lin.pack(4, &rows, &mut guest);
        assert_eq!(lin.unpack(4, &guest), rows);
    }

    #[test]
    fn a_rectangle_writes_what_a_whole_repack_would() {
        for (format, bpp) in [(0x01u32, 1u32), (0x25, 4), (0x2E, 16), (0x42, 8)] {
            for (stride, tile_h) in [(0u32, 0u32), (0, 3), (8192, 0)] {
                let s = Surface::texture(0, 300, 129, format, tile_h, stride, 1, 1, 1, 0);
                let (tw, th) = s.blocks();
                let mut guest: Vec<u8> = (0..s.guest_size(bpp)).map(|i| (i * 7 % 251) as u8).collect();
                for (x, y, w, h) in [(0, 0, 1, 1), (17, 33, 1, 1), (5, 3, 40, 20), (tw - 3, th - 2, 10, 10), (0, 0, tw, th), (tw, 0, 1, 1)] {
                    let stride = (w * bpp) as usize + 5;
                    let data: Vec<u8> = (0..stride * h as usize).map(|i| (i * 13 % 241) as u8).collect();
                    let mut rows = s.unpack(bpp, &guest);
                    for r in 0..h.min(th.saturating_sub(y)) {
                        let n = (w.min(tw - x) * bpp) as usize;
                        let at = (((y + r) * tw + x) * bpp) as usize;
                        rows[at..at + n].copy_from_slice(&data[r as usize * stride..][..n]);
                    }
                    let mut want = guest.clone();
                    s.pack(bpp, &rows, &mut want);
                    s.rect(bpp, x, y, w, h, stride, |from, at, n| {
                        guest[at as usize..at as usize + n].copy_from_slice(&data[from..from + n]);
                    });
                    assert!(guest == want, "format {format:x} stride {stride} tile_h {tile_h}: {w}x{h} at {x},{y}");
                }
            }
        }
    }
}

#[cfg(test)]
mod alias_tests {
    use super::*;

    /// A BC3 texture and the RGBA32UI target its blocks are drawn into are
    /// one memory, mip levels and all; another shape or block size isn't.
    #[test]
    fn a_compressed_texture_aliases_its_block_target() {
        let s = |format, levels| Surface::texture(0x1000, 256, 256, format, 3, 0, 1, levels, 1, 0);
        for levels in [1, 9] {
            assert!(s(0x48, levels).aliases(&s(0x2F, levels)) && s(0x2F, levels).aliases(&s(0x48, levels)));
        }
        assert!(!s(0x2F, 9).aliases(&s(0x48, 1)));
        assert!(!s(0x25, 9).aliases(&s(0x48, 9)));
    }
}
