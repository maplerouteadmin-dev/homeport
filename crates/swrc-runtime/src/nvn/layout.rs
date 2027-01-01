//! Texture storage on Tegra X1: sizes, alignment and block-linear tiling.
//!
//! The size and tiling rules follow deko3d's dk_image.cpp (zlib license,
//! Copyright (C) 2018-2020 fincs) with NVN's integer rounding for the
//! automatic block height: one GOB is 64 bytes x 8 rows (512 bytes), the
//! block height in GOBs is chosen from height * 1.5, and mip levels are
//! placed one after another, each aligned to its block.

/// Bytes per block and block size of an NVN format (uncompressed: 1x1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormatInfo {
    pub bpb: u32,
    pub bw: u32,
    pub bh: u32,
}

pub fn format_info(f: u32) -> FormatInfo {
    const ASTC: [(u32, u32); 14] = [
        (4, 4),
        (5, 4),
        (5, 5),
        (6, 5),
        (6, 6),
        (8, 5),
        (8, 6),
        (8, 8),
        (10, 5),
        (10, 6),
        (10, 8),
        (10, 10),
        (12, 10),
        (12, 12),
    ];
    if (0x79..=0x94).contains(&f) {
        let (bw, bh) = ASTC[((f - 0x79) % 14) as usize];
        return FormatInfo { bpb: 16, bw, bh };
    }
    if (0x41..=0x50).contains(&f) {
        // DXT1/BC1, RGTC1/BC4: 8 bytes per 4x4 block; the rest 16.
        let eight = f <= 0x42 || f == 0x45 || f == 0x46 || f == 0x49 || f == 0x4A;
        return FormatInfo {
            bpb: if eight { 8 } else { 16 },
            bw: 4,
            bh: 4,
        };
    }
    const RANGES: [(u32, u32, u32); 37] = [
        (0x01, 0x04, 1),
        (0x05, 0x09, 2),
        (0x0A, 0x0C, 4),
        (0x0D, 0x10, 2),
        (0x11, 0x15, 4),
        (0x16, 0x18, 8),
        (0x19, 0x1C, 3),
        (0x1D, 0x21, 6),
        (0x22, 0x24, 12),
        (0x25, 0x28, 4),
        (0x29, 0x2D, 8),
        (0x2E, 0x30, 16),
        (0x31, 0x31, 1),
        (0x32, 0x32, 2),
        (0x33, 0x35, 4),
        (0x36, 0x36, 8),
        (0x37, 0x38, 4),
        (0x39, 0x3C, 2),
        (0x3D, 0x40, 4),
        (0x51, 0x52, 1),
        (0x53, 0x54, 2),
        (0x55, 0x56, 4),
        (0x57, 0x58, 2),
        (0x59, 0x5A, 4),
        (0x5B, 0x5C, 8),
        (0x5D, 0x5E, 3),
        (0x5F, 0x60, 6),
        (0x61, 0x62, 12),
        (0x63, 0x64, 4),
        (0x65, 0x66, 8),
        (0x67, 0x68, 16),
        (0x69, 0x6C, 4),
        (0x6D, 0x70, 4),
        (0x71, 0x75, 8),
        (0x76, 0x78, 16),
        (0x95, 0x98, 2),
        (0x99, 0x9C, 4),
    ];
    RANGES
        .iter()
        .find(|(lo, hi, _)| (*lo..=*hi).contains(&f))
        .map(|(_, _, bpb)| FormatInfo { bpb: *bpb, bw: 1, bh: 1 })
        .unwrap_or(FormatInfo { bpb: 0, bw: 1, bh: 1 })
}

/// What the layout depends on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Desc {
    pub target: u32,
    pub format: u32,
    pub flags: u32,
    pub samples: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub levels: u32,
    /// Row pitch for linear textures (0: automatic).
    pub stride: u32,
    /// Packaged layout byte 0 + 1 (log2 block height / depth), 0 = automatic;
    /// bits 16 up: its byte 1 (`Layout::tile_w`).
    pub packaged_block: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub size: u64,
    pub layer_size: u64,
    pub align: u32,
    pub layers: u32,
    pub bpb: u32,
    /// log2 of the block height / depth in GOBs.
    pub tile_h: u32,
    pub tile_d: u32,
    /// log2 of the GOB columns a row of blocks is padded to a multiple of
    /// (sparse textures; 0: not padded). See `row_gobs`.
    pub tile_w: u32,
    pub linear: bool,
    pub stride: u32,
}

/// NVN_TEXTURE_FLAGS_LINEAR / LINEAR_RENDER_TARGET.
const FLAG_LINEAR: u32 = 0x10;
const FLAG_LINEAR_RT: u32 = 0x40;

/// GOB columns of a level `w` x `h` format blocks big. In textures packaged
/// for sparse memory (64 KB pages) the rows are padded to whole pages, except
/// in levels no wider than a page or no higher than a block (Ryujinx's
/// SizeCalculator: "gobBlocksInTileX"). `tile_h` is level 0's. Bayonetta 3
/// has 335 such textures among 6,220; the sizes in its files are these.
/// Without the padding, 1024x1024 ones in ASTC 6x6 were torn in three, with
/// blocks missing (magenta patches).
pub fn row_gobs(w: u32, h: u32, bpb: u32, tile_h: u32, tile_w: u32) -> u64 {
    let gobs = (w * bpb).div_ceil(64) as u64;
    if tile_w == 0 || w * bpb <= 64 << tile_w || h <= 8 << tile_h {
        return gobs;
    }
    gobs.next_multiple_of(1 << tile_w)
}

fn mip(s: u32, l: u32) -> u32 {
    (s >> l).max(1)
}
fn blocks(s: u32, b: u32) -> u32 {
    s.div_ceil(b)
}
fn pick_tile(gobs: u32) -> u32 {
    match gobs {
        16.. => 4,
        8.. => 3,
        4.. => 2,
        2.. => 1,
        _ => 0,
    }
}
pub fn adj_tile(mut shift: u32, unit: u32, dim: u32) -> u32 {
    if shift == 0 {
        return 0;
    }
    let mut x = unit << (shift - 1);
    if x >= dim {
        while shift > 1 {
            shift -= 1;
            x >>= 1;
            if x < dim {
                return shift;
            }
        }
        return 0;
    }
    shift
}

/// (dimensions, layered, width, height, depth-or-layers) by target.
fn shape(d: &Desc) -> (u32, bool, u32, u32, u32) {
    let (w, h, z) = (d.width.max(1), d.height.max(1), d.depth.max(1));
    match d.target {
        0 => (1, false, w, 1, 1),    // 1D
        3 => (1, true, w, 1, h),     // 1D array (layers in height)
        2 => (3, false, w, h, z),    // 3D
        4 | 6 => (2, true, w, h, z), // 2D array / multisample array
        8 => (2, true, w, h, 6),     // cube map
        9 => (2, true, w, h, z),     // cube map array
        _ => (2, false, w, h, 1),    // 2D, multisample, rectangle
    }
}

fn samples_xy(s: u32) -> (u32, u32) {
    match s {
        2 => (2, 1),
        4 => (2, 2),
        8 => (4, 2),
        _ => (1, 1),
    }
}

/// Byte offset of mip `level` inside one layer.
pub fn level_offset(d: &Desc, l: &Layout, level: u32) -> u64 {
    let (dims, _, w, h, z) = shape(d);
    let f = format_info(d.format);
    let (sx, sy) = samples_xy(d.samples);
    let mut off = 0u64;
    for i in 0..level {
        let lw = blocks(mip(w * sx, i), f.bw);
        let lh = if dims >= 2 { blocks(mip(h * sy, i), f.bh) } else { 1 };
        let ld = if dims >= 3 { mip(z, i) } else { 1 };
        let th = adj_tile(l.tile_h, 8, lh);
        let td = adj_tile(l.tile_d, 1, ld);
        let wg = row_gobs(lw, lh, f.bpb, l.tile_h, l.tile_w);
        let hg = lh.div_ceil(8) as u64;
        let ht = hg.div_ceil(1 << th);
        let dt = (ld as u64).div_ceil(1 << td);
        off += (wg * ht * dt) << (9 + th + td);
    }
    off
}

pub fn layout(d: &Desc) -> Layout {
    layout_aligned(d, TIGHT_ALIGN.load(std::sync::atomic::Ordering::Relaxed))
}

fn layout_aligned(d: &Desc, tight: bool) -> Layout {
    let f = format_info(d.format);
    let (dims, layered, w, h, z) = shape(d);
    let (_, sy) = samples_xy(d.samples);
    let mut o = Layout {
        bpb: f.bpb,
        layers: if layered { z } else { 1 },
        align: 512,
        ..Default::default()
    };
    if f.bpb == 0 {
        return o;
    }
    if d.target == 10 {
        // Buffer texture
        o.size = (f.bpb * d.width) as u64;
        o.layer_size = o.size;
        o.align = if f.bpb == 12 { 4 } else { f.bpb };
        return o;
    }
    if d.flags & (FLAG_LINEAR | FLAG_LINEAR_RT) != 0 {
        o.linear = true;
        o.align = if d.flags & FLAG_LINEAR_RT != 0 { 128 } else { 32 };
        let row = blocks(w, f.bw) * f.bpb;
        o.stride = if d.stride != 0 { d.stride } else { row.next_multiple_of(o.align) };
        o.size = o.stride as u64 * h as u64;
        o.layer_size = o.size;
        return o;
    }
    if d.packaged_block != 0 {
        let p = (d.packaged_block - 1) & 0xFF;
        if dims >= 2 {
            o.tile_h = p & 0xF;
        }
        if dims == 3 {
            o.tile_d = p >> 4;
        }
        if dims == 2 {
            o.tile_w = d.packaged_block >> 16 & 0xF;
        }
    } else if dims == 2 {
        let ah = blocks(h * sy, f.bh);
        o.tile_h = pick_tile((ah + ah / 2) / 8);
        if d.flags & FLAG_SPARSE != 0 && SPARSE_TILES.load(std::sync::atomic::Ordering::Relaxed) {
            let (th, tw) = sparse_tile(f.bpb);
            o.tile_h = o.tile_h.min(th);
            o.tile_w = tw;
        }
    } else if dims == 3 {
        o.tile_d = pick_tile(z + z / 2);
    }
    let levels = d.levels.max(1);
    let mut ls = level_offset(d, &o, levels);
    if layered {
        let hh = blocks(h, f.bh);
        let (mut th, mut td) = (o.tile_h, o.tile_d);
        while th > 0 && hh <= 8 << (th - 1) {
            th -= 1;
        }
        while td > 0 && z <= 1 << (td - 1) {
            td -= 1;
        }
        ls = ls.next_multiple_of(1 << (th + td + 9));
    }
    o.layer_size = ls;
    o.size = ls * o.layers as u64;
    o.align = if tight && d.flags & FLAG_COMPRESSIBLE == 0 {
        512
    } else {
        512 << (o.tile_h + o.tile_d)
    };
    o
}

/// NVN_TEXTURE_FLAGS_SPARSE.
const FLAG_SPARSE: u32 = 0x20;

/// Sparse textures are laid out in 64 KB tiles (Vulkan's standard sparse
/// block shapes: 64x64 blocks of 16 bytes, 128x64 of 8, 128x128 of 4 and
/// 2... bytes wide x rows): their block height is at most the tile's
/// height and rows are padded to whole tiles. (log2 GOBs high, log2 GOB
/// columns wide.) Dragon Ball FighterZ copies its textures' cooked,
/// already swizzled levels straight into sparse textures; with our usual
/// 16-GOB blocks its 1024-high BC3/BC1 logos and backgrounds (8-GOB
/// blocks) came out in doubled, shifted bands. Per game (quirks.rs).
fn sparse_tile(bpb: u32) -> (u32, u32) {
    match bpb {
        1 => (5, 2),
        2 | 4 => (4, 3),
        _ => (3, 4),
    }
}

/// nvnTextureBuilderGetSparseTileLayout's answer for `d`: (levels that
/// fill whole tiles, tile width, height and depth in texels). A 64 KB tile
/// in Vulkan's standard sparse block shapes (as sparse_tile for 2D; 3D:
/// 64x32x32 of 1 byte down to 16x16x16 of 16), times the format's block
/// size. Levels smaller than a tile are the mip tail.
pub fn sparse_tile_layout(d: &Desc) -> (u32, u32, u32, u32) {
    let f = format_info(d.format);
    let (bw, bh, bd) = if d.target == 2 {
        match f.bpb {
            1 => (64, 32, 32),
            2 => (32, 32, 32),
            4 => (32, 32, 16),
            8 => (32, 16, 16),
            _ => (16, 16, 16),
        }
    } else {
        let (th, tw) = sparse_tile(f.bpb);
        ((64u32 << tw) / f.bpb.max(1), 8u32 << th, 1)
    };
    let (tw, th, td) = (bw * f.bw, bh * f.bh, bd);
    let (mut w, mut h, mut z) = (d.width.max(1), d.height.max(1), if d.target == 2 { d.depth.max(1) } else { 1 });
    let mut tiled = 0;
    for _ in 0..d.levels.max(1) {
        if w < tw || h < th || z < td {
            break;
        }
        tiled += 1;
        w = (w / 2).max(1);
        h = (h / 2).max(1);
        z = (z / 2).max(1);
    }
    (tiled, tw, th, td)
}

static SPARSE_TILES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_sparse_tiles(on: bool) {
    SPARSE_TILES.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// NVN_TEXTURE_FLAGS_COMPRESSIBLE.
const FLAG_COMPRESSIBLE: u32 = 0x8;

/// Block-linear textures that aren't compressible aligned to 512 bytes (one
/// GOB, as deko3d's dk_image.cpp and NVN give them), not to their whole
/// block. Super Mario Maker 2 places a Mii's textures one after another in
/// an allocation it sizes for that: with the block alignment (2 KB for its
/// 152x128 textures) the last one ran 0x600 bytes past the end, into the
/// heap's free list, and scrolling Hot Courses with OpenCourse World crashed
/// (makers' Miis with costumes). Per game for now (quirks.rs).
static TIGHT_ALIGN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_tight_alignment(on: bool) {
    TIGHT_ALIGN.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Byte offset of block (x, y) (in format blocks) of a 2D block-linear level
/// whose rows are `row_blocks` blocks wide.
pub fn block_linear_offset(x: u32, y: u32, row_blocks: u32, bpb: u32, tile_h: u32) -> u64 {
    let xb = (x * bpb) as u64;
    let gob_cols = (row_blocks as u64 * bpb as u64).div_ceil(64);
    let rows = 8u64 << tile_h;
    let (y, bx) = (y as u64, xb % 64);
    let block = (y / rows) * gob_cols + xb / 64;
    let base = block * (512u64 << tile_h) + ((y % rows) / 8) * 512;
    let yy = y % 8;
    base + (bx / 32) * 256 + (yy / 2) * 64 + ((bx % 32) / 16) * 32 + (yy % 2) * 16 + bx % 16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tight_alignment_keeps_the_size() {
        // Super Mario Maker 2's Mii textures: 152x128, 16-byte blocks, 8 levels.
        let d = Desc { target: 1, format: 121, flags: 4, width: 152, height: 128, depth: 1, levels: 8, ..Default::default() };
        let before = layout_aligned(&d, false);
        assert_eq!((before.size, before.align), (0x7600, 2048));
        let after = layout_aligned(&d, true);
        let compressible = layout_aligned(&Desc { flags: 4 | FLAG_COMPRESSIBLE, ..d }, true);
        assert_eq!((after.size, after.align), (0x7600, 512));
        assert_eq!(compressible.align, 2048);
    }

    #[test]
    fn sparse_textures_use_tile_high_blocks() {
        // Dragon Ball FighterZ's 2048x1024 BC3 logo atlas (sparse): 8-GOB blocks.
        let d = Desc { target: 1, format: 72, flags: FLAG_SPARSE, width: 2048, height: 1024, depth: 1, levels: 1, ..Default::default() };
        assert_eq!(layout(&d).tile_h, 4);
        set_sparse_tiles(true);
        let l = layout(&d);
        assert_eq!((l.tile_h, l.tile_w, l.size), (3, 4, 2 << 20));
        // Smaller ones keep their own (a 512x64 BC3: 2 GOBs).
        assert_eq!(layout(&Desc { width: 512, height: 64, ..d }).tile_h, 1);
        // Textures that aren't sparse are unchanged.
        assert_eq!(layout(&Desc { flags: 0, ..d }).tile_h, 4);
        set_sparse_tiles(false);
    }

    #[test]
    fn render_target_sizes() {
        // 1280x720 RGBA8: 80 GOB columns, height 720*1.5/8 = 135 GOBs -> 16-GOB blocks.
        let d = Desc {
            target: 1,
            format: 0x25,
            width: 1280,
            height: 720,
            depth: 1,
            levels: 1,
            ..Default::default()
        };
        let l = layout(&d);
        assert_eq!(l.tile_h, 4);
        assert_eq!(l.size, 80 * 720u64.div_ceil(128) * (512 << 4)); // 5120-byte rows: 80 GOB columns
        assert_eq!(l.align, 512 << 4);
        // Small textures shrink the block height.
        let d = Desc { width: 16, height: 16, ..d };
        assert_eq!(layout(&d).tile_h, 1);
    }

    #[test]
    fn formats_and_linear() {
        assert_eq!(format_info(0x25).bpb, 4);
        assert_eq!(format_info(0x42), FormatInfo { bpb: 8, bw: 4, bh: 4 });
        assert_eq!(format_info(0x79), FormatInfo { bpb: 16, bw: 4, bh: 4 });
        let d = Desc {
            target: 1,
            format: 0x25,
            flags: FLAG_LINEAR,
            width: 100,
            height: 10,
            levels: 1,
            ..Default::default()
        };
        let l = layout(&d);
        assert!(l.linear);
        assert_eq!(l.stride, 416);
        assert_eq!(l.size, 4160);
    }

    /// Textures as Bayonetta 3's files have them: size, levels, packaged
    /// layout and the size its converter gave them.
    #[test]
    fn sparse_tile_layouts() {
        // RGBA8 2048x2048, 12 levels: 128x128 tiles, levels down to 128x128 tiled.
        let d = Desc { target: 1, format: 0x25, flags: FLAG_SPARSE, width: 2048, height: 2048, depth: 1, levels: 12, ..Default::default() };
        assert_eq!(format_info(0x25).bpb, 4);
        assert_eq!(sparse_tile_layout(&d), (5, 128, 128, 1));
        // BC1 (8-byte 4x4 blocks) 1024x512: 512x256 texel tiles.
        let d = Desc { target: 1, format: 0x42, width: 1024, height: 512, depth: 1, levels: 4, ..Default::default() };
        assert_eq!(sparse_tile_layout(&d), (2, 512, 256, 1));
        // A 3D RGBA8 texture: 32x32x16 tiles.
        let d = Desc { target: 2, format: 0x25, width: 64, height: 64, depth: 16, levels: 2, ..Default::default() };
        assert_eq!(sparse_tile_layout(&d), (1, 32, 32, 16));
    }

    #[test]
    fn packaged_sparse_layouts_pad_their_rows() {
        let size = |format, w, levels, packaged: u32| {
            layout(&Desc { target: 1, format, width: w, height: w, depth: 1, levels, packaged_block: packaged, ..Default::default() }).size
        };
        assert_eq!(size(0x7d, 1024, 10, 4 | 4 << 16), 0xD_F800);
        assert_eq!(size(0x7d, 1024, 10, 4), 0xB_C800);
        assert_eq!(size(0x8e, 512, 9, 4 | 4 << 16), 0x1_5E00);
        assert_eq!(row_gobs(171, 171, 16, 3, 4), 48);
        assert_eq!(row_gobs(43, 43, 16, 3, 4), 11);
    }

    #[test]
    fn block_linear_matches_the_gob_order() {
        assert_eq!(block_linear_offset(0, 1, 64, 4, 1), 16);
        assert_eq!(block_linear_offset(4, 0, 64, 4, 1), 32);
        assert_eq!(block_linear_offset(16, 0, 64, 4, 1), 1024);
    }
}

/// Block-linear 3D textures with a block depth (GOBs stacked in Z inside a
/// block), by address: the runtime reads 3D textures slice by slice, each
/// slice a 2D block-linear surface, so their bytes are put in that order
/// first (`slices_of_3d`). Super Smash Bros. Ultimate's colour grading
/// cubes (16x16x16 and 32x32x32 RGBA8, data from its files): read as
/// separate slices they mixed slices, and every match was tinted neon.
static TEX3D: std::sync::Mutex<Option<std::collections::HashMap<u64, (Desc, Layout)>>> = std::sync::Mutex::new(None);

/// Records the texture at `addr` (any texture: only 3D ones with a block
/// depth are kept, others are forgotten).
pub fn note_texture(addr: u64, d: &Desc, l: &Layout) {
    let mut g = TEX3D.lock().unwrap();
    let m = g.get_or_insert_with(Default::default);
    let (dims, ..) = shape(d);
    // Mip levels of a 3D texture follow each other (level 0's slices, then
    // level 1's), the runtime keeps each slice's levels together: reordered
    // too, with or without a block depth.
    if dims == 3 && !l.linear && (l.tile_d > 0 || d.levels > 1) {
        if crate::env_flag!("SWRC_TEXLOG") {
            eprintln!(
                "[nvn] 3D texture 0x{addr:x}: {}x{}x{} format 0x{:x} levels {} block h/d {}/{}",
                d.width, d.height, d.depth, d.format, d.levels, l.tile_h, l.tile_d
            );
        }
        m.insert(addr, (*d, *l));
    } else {
        m.remove(&addr);
    }
}

/// `guest` (the 3D texture at `addr`, as the title laid it out) with its
/// GOBs in slice order; None when it needs no reordering.
pub fn slices_of_3d(addr: u64, guest: &[u8]) -> Option<Vec<u8>> {
    let (d, l) = *TEX3D.lock().unwrap().as_ref()?.get(&addr)?;
    reorder_3d(&d, &l, guest)
}

/// Bytes of the 3D texture at `addr` as the title laid it out (all levels),
/// when it is reordered: more than its slices' 2D chains when the block
/// depth pads them.
pub fn size_of_3d(addr: u64) -> Option<u64> {
    TEX3D.lock().unwrap().as_ref()?.get(&addr).map(|(_, l)| l.size)
}

/// The guest 3D layout (level after level, each level's slices in blocks of
/// GOBs stacked in Z, block height and depth shrinking with the level as in
/// `level_offset`) -> the runtime's (vk::target::Surface for a 3D texture):
/// slice after slice, each slice the 2D block-linear chain of its levels;
/// level `l` has `depth >> l` slices, the rest of its slots stay unused.
fn reorder_3d(d: &Desc, l: &Layout, guest: &[u8]) -> Option<Vec<u8>> {
    let (_, _, w, h, z) = shape(d);
    let f = format_info(d.format);
    let levels = d.levels.max(1);
    if levels == 1 && adj_tile(l.tile_d, 1, z) == 0 {
        return None;
    }
    // The runtime's slices: one 2D slice with the same block height.
    let d2 = Desc { target: 1, depth: 1, samples: 1, ..*d };
    let l2 = Layout { tile_h: l.tile_h, ..Default::default() };
    const GOB: usize = 512;
    let slice_size = if levels == 1 {
        // vk::target::Surface::guest_size
        let wg = ((blocks(w, f.bw) * f.bpb) as usize).div_ceil(64);
        let rows = (blocks(h, f.bh) as usize).div_ceil(8 << l.tile_h) * (8 << l.tile_h);
        wg * 64 * rows
    } else {
        level_offset(&d2, &l2, levels) as usize
    };
    let mut out = guest.to_vec();
    out.resize(out.len().max(slice_size * z as usize), 0);
    for level in 0..levels {
        let (lw, lh, ld) = (blocks(mip(w, level), f.bw), blocks(mip(h, level), f.bh), mip(z, level));
        let th = adj_tile(l.tile_h, 8, lh);
        let td = adj_tile(l.tile_d, 1, ld);
        let (bh, bd) = (1usize << th, 1usize << td);
        let wg = ((lw * f.bpb) as usize).div_ceil(64);
        let hg = (lh as usize).div_ceil(8);
        let by_n = hg.div_ceil(bh);
        let src_base = level_offset(d, l, level) as usize;
        let dst_base = level_offset(&d2, &l2, level) as usize;
        let src_size = wg * by_n * (ld as usize).div_ceil(bd) * bh * bd * GOB;
        if src_base + src_size > guest.len() {
            return None;
        }
        for zz in 0..ld as usize {
            for gy in 0..hg {
                for gx in 0..wg {
                    let src = src_base
                        + (((zz / bd) * by_n + gy / bh) * wg + gx) * (bh * bd * GOB)
                        + ((zz % bd) * bh + gy % bh) * GOB;
                    let dst = zz * slice_size + dst_base + ((gy / bh) * wg + gx) * (bh * GOB) + (gy % bh) * GOB;
                    out[dst..dst + GOB].copy_from_slice(&guest[src..src + GOB]);
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tex3d_tests {
    use super::*;

    #[test]
    fn reorders_gobs_of_a_16_cube_into_slices() {
        // 16x16x16 RGBA8, block height 1 GOB, block depth 16: GOB n is
        // slice n's rows 0-7 for n < 16, then slice n-16's rows 8-15.
        let d = Desc { target: 2, format: 0x25, width: 16, height: 16, depth: 16, levels: 1, ..Default::default() };
        let l = Layout { tile_h: 0, tile_d: 4, ..Default::default() };
        let guest: Vec<u8> = (0..32 * 512).map(|i| (i / 512) as u8).collect();
        let out = reorder_3d(&d, &l, &guest).unwrap();
        // Slice 1: its first GOB is source GOB 1, its second source GOB 17.
        assert_eq!(out[1024], 1);
        assert_eq!(out[1024 + 512], 17);
        assert_eq!(out[0], 0);
        assert_eq!(out[512], 16);
    }

    /// Address of texel (x, y, z) of `level` in a block-linear 3D texture,
    /// written the way Ryujinx's SizeCalculator / BlockLinearLayout do it
    /// (block height and depth shrink while the level fits in half a block).
    fn ryujinx_offset(w: u32, h: u32, d: u32, bpp: u32, gy: u32, gz: u32, level: u32, x: u32, y: u32, z: u32) -> usize {
        let mut base = 0usize;
        let mut at = 0usize;
        for l in 0..=level {
            let (lw, lh, ld) = ((w >> l).max(1), (h >> l).max(1), (d >> l).max(1));
            let (mut by, mut bz) = (1u32 << gy, 1u32 << gz);
            while lh <= (by >> 1) * 8 && by != 1 {
                by >>= 1;
            }
            while ld <= (bz >> 1) && bz != 1 {
                bz >>= 1;
            }
            let wg = (lw * bpp).div_ceil(64) as usize;
            let (ah, ad) = (lh.next_multiple_of(by * 8) as usize, ld.next_multiple_of(bz) as usize);
            if l == level {
                let (xb, yh) = ((x * bpp) as usize, (y / 8) as usize);
                let rob = 512 * (by * bz) as usize * wg;
                let slice = ah / (8 * by as usize) * rob;
                let (by, bz) = (by as usize, bz as usize);
                let mut o = (z as usize / bz) * slice + (yh / by) * rob + (xb / 64) * 512 * by * bz;
                o += ((z as usize % bz) * by + yh % by) * 512;
                let (bx, yy) = (xb % 64, (y % 8) as usize);
                o += (bx / 32) * 256 + (yy / 2) * 64 + ((bx % 32) / 16) * 32 + (yy % 2) * 16 + bx % 16;
                at = base + o;
            }
            base += wg * 64 * ah * ad;
        }
        at
    }

    #[test]
    fn reorders_every_level_of_a_mipmapped_3d_texture() {
        for (w, h, z, levels, packaged) in [(64, 32, 16, 5, 0), (32, 32, 32, 6, 0), (128, 64, 20, 4, 0), (16, 64, 8, 4, 0x31 + 1)] {
            let d = Desc { target: 2, format: 0x25, width: w, height: h, depth: z, levels, packaged_block: packaged, ..Default::default() };
            let l = layout(&d);
            assert_eq!(level_offset(&d, &l, levels), l.size);
            // Each texel holds its level and coordinates.
            let mut guest = vec![0u8; l.size as usize];
            for lv in 0..levels {
                let (lw, lh, ld) = (mip(w, lv), mip(h, lv), mip(z, lv));
                assert_eq!(level_offset(&d, &l, lv) as usize, ryujinx_offset(w, h, z, 4, l.tile_h, l.tile_d, lv, 0, 0, 0));
                for zz in 0..ld {
                    for y in 0..lh {
                        for x in 0..lw {
                            let o = ryujinx_offset(w, h, z, 4, l.tile_h, l.tile_d, lv, x, y, zz);
                            guest[o..o + 4].copy_from_slice(&[lv as u8, x as u8, y as u8, zz as u8]);
                        }
                    }
                }
            }
            let out = reorder_3d(&d, &l, &guest).unwrap();
            // The runtime's slices: each a 2D block-linear chain of levels.
            let d2 = Desc { target: 1, depth: 1, samples: 1, ..d };
            let l2 = Layout { tile_h: l.tile_h, ..Default::default() };
            let slice = level_offset(&d2, &l2, levels) as usize;
            for lv in 0..levels {
                let (lw, lh, ld) = (mip(w, lv), mip(h, lv), mip(z, lv));
                let th = adj_tile(l.tile_h, 8, lh);
                for zz in 0..ld {
                    for y in 0..lh {
                        for x in 0..lw {
                            let o = zz as usize * slice + level_offset(&d2, &l2, lv) as usize + block_linear_offset(x, y, lw, 4, th) as usize;
                            assert_eq!(out[o..o + 4], [lv as u8, x as u8, y as u8, zz as u8], "{w}x{h}x{z} level {lv} ({x},{y},{zz})");
                        }
                    }
                }
            }
        }
    }
}
