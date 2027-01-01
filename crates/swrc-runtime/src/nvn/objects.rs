//! NVN objects: memory pools, buffers, samplers, texture and sampler pools,
//! textures, texture views, syncs, queues and windows.
//!
//! Each object keeps its state as plain fields inside the memory the title
//! reserves for it (offsets below). GPU addresses are guest addresses: a
//! pool's GPU address is the address of its storage.

use super::layout::{self, Desc};
use crate::hle::{Call, Handler};
use std::sync::Arc;

fn h(f: impl Fn(&mut Call) + Send + Sync + 'static) -> Handler {
    Arc::new(f)
}

pub const MAGIC_POOL: u32 = u32::from_le_bytes(*b"NVmp");
pub const MAGIC_TEXTURE: u32 = u32::from_le_bytes(*b"NVtx");

/// The bytes of each builder our handlers may touch. A title keeps builders
/// on its stack or inside its own objects, with no more room than its SDK's
/// NVN gives them: what is written past that lands in a saved register or a
/// heap's bookkeeping. These are the bytes NVN itself writes in every
/// version seen (SDK 0.12, 4.5, 7.3 to 13.3 and 20.5), found by running the
/// SetDefaults and Set procs of the titles' own SDK files and noting their
/// stores; the smallest of them counts:
///
/// | builder     | SDK 0.12 | 4.5  | 7.3-11.4 | 13.3, 20.5 |
/// |-------------|----------|------|----------|------------|
/// | device      | 0x04     | 0x10 | 0x18     | 0x18       |
/// | queue       | 0x30     | 0x30 | 0x3C     | 0x3C       |
/// | buffer      | 0x20     | 0x20 | 0x28     | 0x28       |
/// | memory pool | 0x1C     | 0x38 | 0x40     | 0x40       |
/// | window      | 0x24     | 0x24 | 0x2C     | 0x30       |
/// | texture     | 0x64     | 0x64 | 0x6C     | 0x68       |
/// | sampler     | 0x48     | 0x4C | 0x4C     | 0x30       |
///
/// (A sampler builder has 0x40 bytes in the new SDKs, which `smp` uses.)
#[cfg(test)]
const BUILDER_WRITES: [(&str, usize); 7] = [
    ("Device", 0x4),
    ("Queue", 0x30),
    ("Buffer", 0x20),
    ("MemoryPool", 0x1C),
    ("Window", 0x24),
    ("Texture", 0x64),
    ("Sampler", 0x40),
];

// Memory pool builder (0x1C) and memory pool (0x100).
mod mpb {
    pub const MEM: u64 = 0x8;
    pub const SIZE: u64 = 0x10;
    pub const FLAGS: u64 = 0x18;
}
pub mod mp {
    pub const MAGIC: u64 = 0x0;
    pub const FLAGS: u64 = 0x4;
    pub const MEM: u64 = 0x8;
    pub const SIZE: u64 = 0x10;
}
// Buffer builder (0x20).
mod bb {
    pub const POOL: u64 = 0x8;
    pub const OFF: u64 = 0x10;
    pub const SIZE: u64 = 0x18;
}
// Buffer (0x30). Its address is the pool's memory plus the offset, worked out
// when asked for, and the offset is at +0x18 as in NVN's own object: Mario
// Golf: Super Rush moves its uniform buffers around a ring by writing there.
pub(crate) mod buf {
    pub const POOL: u64 = 0x8;
    pub const BASE: u64 = 0x10;
    pub const OFF: u64 = 0x18;
    pub const SIZE: u64 = 0x20;
}
// Sampler builder / sampler (0x60). The 32 bytes from MIN are the sampler
// descriptor written into sampler pools.
mod smp {
    pub const MIN: u64 = 0x8;
    pub const MAG: u64 = 0xC;
    pub const WRAP: u64 = 0x10; // s, t, r
    pub const LOD_MIN: u64 = 0x1C;
    pub const LOD_MAX: u64 = 0x20;
    pub const LOD_BIAS: u64 = 0x24;
    // One word of small values, a byte each: the compare mode and
    // function, the reduction filter, and the LOD snap in 1/32 steps.
    pub const MODES: u64 = 0x28;
    pub const CMP_MODE: u32 = 0;
    pub const CMP_FUNC: u32 = 1;
    pub const REDUCTION: u32 = 2;
    pub const LOD_SNAP: u32 = 3;
    pub const ANISO: u64 = 0x2C;
    pub const BORDER: u64 = 0x30; // 4 x 32 bits
    // A builder is 0x40 bytes (SDK 20; Animal Crossing 3.0.x keeps one on
    // the stack right under its saved frame pointer, which a border colour
    // at 0x38..0x48 overwrote), and so is a sampler: Pokemon Scarlet/Violet
    // allocate exactly 0x40 for one from the SDK heap, and a word written at
    // 0x40 broke the heap's free list in the block after it. Nothing may be
    // written at or past this offset.
    pub const MAGIC: u64 = 0x40;
    pub const DESC_LEN: usize = 32;
}
// Texture and sampler pools (0x20): the descriptor memory.
pub mod dpool {
    pub const POOL: u64 = 0x0;
    pub const OFF: u64 = 0x8;
    pub const COUNT: u64 = 0x10;
    pub const DESC: u64 = 32;
}
/// Texture builder (0x80); a texture (0xC0) starts with the same fields.
pub mod tb {
    pub const FLAGS: u64 = 0x8;
    pub const TARGET: u64 = 0xC;
    pub const WIDTH: u64 = 0x10;
    pub const HEIGHT: u64 = 0x14;
    pub const DEPTH: u64 = 0x18;
    pub const LEVELS: u64 = 0x1C;
    pub const FORMAT: u64 = 0x20;
    pub const SAMPLES: u64 = 0x24;
    pub const SWIZZLE: u64 = 0x28;
    pub const DS_MODE: u64 = 0x2C;
    pub const POOL: u64 = 0x30;
    pub const OFF: u64 = 0x38;
    pub const STRIDE: u64 = 0x40;
    pub const PKG_BLOCK: u64 = 0x44;
    pub const PKG_DATA: u64 = 0x48;
    pub const LEN: usize = 0x50;
}
/// Texture fields after the builder's.
pub mod tex {
    pub const MAGIC: u64 = 0x50;
    pub const TILE_H: u64 = 0x54;
    pub const ADDR: u64 = 0x58;
    pub const SIZE: u64 = 0x60;
    pub const LAYER_SIZE: u64 = 0x68;
    pub const LINEAR_STRIDE: u64 = 0x70; // 0: block linear
    pub const LAYERS: u64 = 0x74;
}
/// Texture view (16 bytes): which fields are set, then the fields.
pub mod view {
    pub const SET: u64 = 0x0; // u16: 1 levels, 2 layers, 4 format, 8 target, 16 swizzle, 32 ds mode
    pub const BASE_LEVEL: u64 = 0x2; // u8
    pub const LEVELS: u64 = 0x3; // u8
    pub const MIN_LAYER: u64 = 0x4; // u16
    pub const LAYERS: u64 = 0x6; // u16
    pub const FORMAT: u64 = 0x8; // u16
    pub const TARGET: u64 = 0xA; // u8
    pub const DS_MODE: u64 = 0xB; // u8
    pub const SWIZZLE: u64 = 0xC; // 4 x u8
}
/// Texture descriptor written into texture pools (32 bytes).
pub mod tdesc {
    pub const ADDR: u64 = 0x0;
    pub const WIDTH: u64 = 0x8;
    pub const HEIGHT: u64 = 0xC;
    /// Depth or layers; with vk::view_levels, for a view of some layers the
    /// first in bits 12-21 and how many in bits 22-31 (0: all).
    pub const DEPTH: u64 = 0x10;
    pub const FORMAT: u64 = 0x14; // u16
    pub const TARGET: u64 = 0x16; // u8
    pub const TILE_H: u64 = 0x17; // u8
    pub const LEVELS: u64 = 0x18; // u8
    /// u8: a view's first level; with vk::view_levels, in the high 4 bits
    /// the texture's level count (LEVELS holds the view's).
    pub const BASE_LEVEL: u64 = 0x19;
    /// u16: bit 0 linear, bit 1 stencil (a depth/stencil texture sampled
    /// for its stencil: vk::stencil_views), bits 4-15 the component swizzle
    /// (3 bits per component, NVN_TEXTURE_SWIZZLE values: 0 zero, 1 one,
    /// 2 R ... 5 A).
    pub const LINEAR: u64 = 0x1A;
    pub const STRIDE: u64 = 0x1C; // u32 (linear) or layer size / 512 (block linear)
}
/// Program (0xC0).
pub mod prog {
    pub const COUNT: u64 = 0x4;
    pub const STAGES: u64 = 0x8; // 6 x {code address, control section}
}
// Window builder (0x20): the first four fields, then where the title's list
// of textures is, as NVN keeps it (read when the window is made).
mod wb {
    pub const LIST: u64 = 0x18;
    pub const LEN: usize = 0x20;
}
// Window (0x180).
pub mod win {
    pub const NATIVE: u64 = 0x8;
    pub const COUNT: u64 = 0x10;
    pub const INTERVAL: u64 = 0x14;
    pub const TEXTURES: u64 = 0x18; // up to 5 texture pointers
    pub const MAX_TEXTURES: u32 = 5;
    pub const MAGIC: u64 = 0x40;
    pub const NEXT: u64 = 0x44;
    pub const CROP: u64 = 0x48; // x, y, w, h
    pub const ACTIVE: u64 = 0x58;
}

/// The layout description of a texture or texture builder at `t`.
pub fn desc_of(c: &Call, t: u64) -> Desc {
    Desc {
        target: c.r32(t + tb::TARGET),
        format: c.r32(t + tb::FORMAT),
        flags: c.r32(t + tb::FLAGS),
        samples: c.r32(t + tb::SAMPLES),
        width: c.r32(t + tb::WIDTH),
        height: c.r32(t + tb::HEIGHT),
        depth: c.r32(t + tb::DEPTH),
        levels: c.r32(t + tb::LEVELS),
        stride: c.r32(t + tb::STRIDE),
        packaged_block: c.r32(t + tb::PKG_BLOCK),
    }
}

/// Memory of its own for a virtual pool (nvn::VIRTUAL_OWN_MEMORY): from a
/// region of the stack area above HOST_ALLOC (1 GB, never handed to the
/// guest), as Metroid Prime Remastered's sparse light volumes alone take
/// about 190 MB, more than alloc_host's 256 MB leave. Never freed.
fn virtual_pool_memory(k: &mut crate::kernel::Kernel, size: u64) -> u64 {
    use crate::kernel::layout::{HOST_ALLOC_BASE, HOST_ALLOC_SIZE, STACK_BASE, STACK_SIZE};
    static USED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let size = size.next_multiple_of(crate::memory::PAGE);
    let (base, limit) = (HOST_ALLOC_BASE + HOST_ALLOC_SIZE, STACK_BASE + STACK_SIZE);
    if k.aarch32 {
        return k.alloc_host(size).unwrap_or(0);
    }
    let at = base + USED.fetch_add(size, std::sync::atomic::Ordering::Relaxed);
    if at + size > limit || k.mem.map(at, size, crate::memory::state::HEAP, crate::memory::perm::RW).is_err() {
        return 0;
    }
    at
}

/// Storage address of a texture builder's (pool, offset).
fn storage_addr(c: &Call, b: u64) -> u64 {
    let pool = c.r64(b + tb::POOL);
    if pool == 0 {
        0
    } else {
        c.r64(pool + mp::MEM).wrapping_add(c.r64(b + tb::OFF))
    }
}

/// Address of descriptor `id` in a texture or sampler pool.
fn descriptor(c: &Call, pool: u64, id: u64) -> u64 {
    let mem = c.r64(c.r64(pool + dpool::POOL) + mp::MEM);
    mem + c.r64(pool + dpool::OFF) + id * dpool::DESC
}

/// Writes the texture descriptor of `texture` (as seen through `view`, which may be 0).
fn write_texture_desc(c: &mut Call, at: u64, texture: u64, view_ptr: u64) {
    let mut d = [0u8; 32];
    let put32 = |d: &mut [u8; 32], o: u64, v: u32| d[o as usize..o as usize + 4].copy_from_slice(&v.to_le_bytes());
    let addr = c.r64(texture + tex::ADDR);
    d[0..8].copy_from_slice(&addr.to_le_bytes());
    put32(&mut d, tdesc::WIDTH, c.r32(texture + tb::WIDTH));
    put32(&mut d, tdesc::HEIGHT, c.r32(texture + tb::HEIGHT));
    put32(&mut d, tdesc::DEPTH, c.r32(texture + tb::DEPTH).max(c.r32(texture + tex::LAYERS)));
    let mut format = c.r32(texture + tb::FORMAT);
    let mut target = c.r32(texture + tb::TARGET);
    let mut levels = c.r32(texture + tb::LEVELS).max(1);
    let mut base = 0;
    if view_ptr != 0 {
        let set = c.r32(view_ptr + view::SET) & 0xFFFF;
        let byte = |c: &Call, o: u64| c.r32(view_ptr + o) & 0xFF;
        if set & 1 != 0 {
            base = byte(c, view::BASE_LEVEL);
            levels = byte(c, view::LEVELS).max(1);
        }
        if set & 4 != 0 {
            format = c.r32(view_ptr + view::FORMAT) & 0xFFFF;
        }
        if set & 8 != 0 {
            target = byte(c, view::TARGET);
        }
    }
    if view_ptr != 0 && crate::env_flag!("SWRC_VIEWLOG") {
        static SEEN: std::sync::Mutex<Option<std::collections::HashSet<[u32; 10]>>> = std::sync::Mutex::new(None);
        let (w0, w1, w2) = (c.r32(view_ptr), c.r32(view_ptr + 4), c.r32(view_ptr + 8));
        let key = [
            w0,
            w1,
            w2,
            c.r32(texture + tb::FORMAT),
            c.r32(texture + tb::TARGET),
            c.r32(texture + tb::LEVELS),
            c.r32(texture + tb::WIDTH),
            c.r32(texture + tb::HEIGHT),
            c.r32(texture + tb::DEPTH),
            c.r32(texture + tex::LAYERS),
        ];
        if w0 & 0xFFFF != 0 && SEEN.lock().unwrap().get_or_insert_with(Default::default).insert(key) {
            eprintln!(
                "[view] set {:02x} base {} levels {} minlayer {} layers {} format {:x} target {} ds {} | texture fmt {:x} target {} levels {} {}x{} depth {} layers {} @{addr:x}",
                w0 & 0xFFFF,
                (w0 >> 16) & 0xFF,
                w0 >> 24,
                w1 & 0xFFFF,
                w1 >> 16,
                w2 & 0xFFFF,
                (w2 >> 16) & 0xFF,
                w2 >> 24,
                key[3],
                key[4],
                key[5],
                key[6],
                key[7],
                key[8],
                key[9]
            );
        }
    }
    let swizzle_word = if view_ptr != 0 && c.r32(view_ptr + view::SET) & 16 != 0 {
        c.r32(view_ptr + view::SWIZZLE)
    } else {
        c.r32(texture + tb::SWIZZLE)
    };
    let swizzle = (0..4).fold(0u16, |acc, i| acc | (((swizzle_word >> (8 * i)) as u16 & 7) << (3 * i)));
    d[tdesc::FORMAT as usize..tdesc::FORMAT as usize + 2].copy_from_slice(&(format as u16).to_le_bytes());
    d[tdesc::TARGET as usize] = target as u8;
    d[tdesc::TILE_H as usize] = c.r32(texture + tex::TILE_H) as u8;
    d[tdesc::LEVELS as usize] = levels as u8;
    d[tdesc::BASE_LEVEL as usize] = base as u8;
    if crate::vk::view_levels() {
        let all = c.r32(texture + tb::LEVELS).clamp(1, 15);
        d[tdesc::BASE_LEVEL as usize] = (base.min(15) | all << 4) as u8;
        // Some of an array's layers (as the array it is).
        let depth = u32::from_le_bytes(d[tdesc::DEPTH as usize..tdesc::DEPTH as usize + 4].try_into().unwrap());
        if view_ptr != 0 && c.r32(view_ptr + view::SET) & 2 != 0 && target == c.r32(texture + tb::TARGET) && matches!(target, 4 | 6) {
            let w = c.r32(view_ptr + 4);
            let (first, n) = (w & 0xFFFF, w >> 16);
            if (first != 0 || n < depth) && first < depth.min(1024) {
                let n = n.clamp(1, (depth - first).min(1023));
                put32(&mut d, tdesc::DEPTH, depth | first << 12 | n << 22);
            }
        }
    }
    let stride = c.r32(texture + tex::LINEAR_STRIDE);
    // NVN_TEXTURE_DEPTH_STENCIL_MODE_STENCIL (1), from the view or else the
    // texture's builder.
    let ds_mode = if view_ptr != 0 && c.r32(view_ptr + view::SET) & 32 != 0 {
        c.r32(view_ptr + view::FORMAT) >> 24
    } else {
        c.r32(texture + tb::DS_MODE)
    };
    let stencil = ds_mode == 1 && crate::vk::stencil_views();
    let flags = (stride != 0) as u16 | (stencil as u16) << 1 | swizzle << 4;
    d[tdesc::LINEAR as usize..tdesc::LINEAR as usize + 2].copy_from_slice(&flags.to_le_bytes());
    let s = if stride != 0 {
        stride
    } else {
        (c.r64(texture + tex::LAYER_SIZE) / 512) as u32
    };
    put32(&mut d, tdesc::STRIDE, s);
    let _ = c.k.mem.write(at, &d);
}

/// Returns the f32 field at `field` of the object in the first argument
/// (in S0, as the ABI returns a float).
/// A byte of a sampler's (or builder's) small-values word.
fn sampler_mode(c: &Call, s: u64, byte: u32) -> u32 {
    (c.r32(s + smp::MODES) >> (8 * byte)) & 0xFF
}
fn set_sampler_mode(c: &mut Call, s: u64, byte: u32, v: u32) {
    let w = c.r32(s + smp::MODES) & !(0xFF << (8 * byte));
    c.w32(s + smp::MODES, w | (v & 0xFF) << (8 * byte));
}

fn ret_f32_field(c: &mut Call, field: u64) {
    let bits = c.r32(c.arg(0) + field);
    c.cpu.q[0].d = [bits as u64, 0];
}

/// The memory pool getters and the sampler builder's procs, without the
/// kernel lock: they only read and write the objects, as the title's own
/// code would (Super Mario 3D World's map builds about 60 samplers a frame,
/// 14 calls each, and compares about 80).
pub fn fast_handler(name: &str) -> Option<crate::hle::FastFn> {
    use crate::hle::guest::{ok, r32, r64, w32, w64};
    let f: fn(&mut crate::cpu::Cpu, *mut u8) = match name {
        "nvnMemoryPoolMap" | "nvnMemoryPoolGetBufferAddress" => |c, m| c.x[0] = r64(m, c.x[0] + mp::MEM),
        "nvnMemoryPoolGetSize" => |c, m| c.x[0] = r64(m, c.x[0] + mp::SIZE),
        "nvnMemoryPoolGetFlags" => |c, m| c.x[0] = r32(m, c.x[0] + mp::FLAGS) as u64,
        "nvnSamplerBuilderSetDefaults" => |c, m| {
            let b = c.x[0];
            if ok(b, smp::MAGIC) {
                unsafe { std::ptr::write_bytes(m.add(b as usize), 0, smp::MAGIC as usize) };
            }
            w32(m, b + smp::LOD_MAX, 1000.0f32.to_bits());
            w32(m, b + smp::ANISO, 1.0f32.to_bits());
            for i in 0..3 {
                w32(m, b + smp::WRAP + 4 * i, 1);
            }
        },
        "nvnSamplerBuilderSetDevice" => |c, m| w64(m, c.x[0], c.x[1]),
        "nvnSamplerBuilderSetMinMagFilter" => |c, m| {
            w32(m, c.x[0] + smp::MIN, c.x[1] as u32);
            w32(m, c.x[0] + smp::MAG, c.x[2] as u32);
        },
        "nvnSamplerBuilderSetWrapMode" => |c, m| {
            for i in 0..3 {
                w32(m, c.x[0] + smp::WRAP + 4 * i, c.x[1 + i as usize] as u32);
            }
        },
        "nvnSamplerBuilderSetLodClamp" => |c, m| {
            let farg = |i: usize| unsafe { c.q[i].d[0] } as u32;
            w32(m, c.x[0] + smp::LOD_MIN, farg(0));
            w32(m, c.x[0] + smp::LOD_MAX, farg(1));
        },
        "nvnSamplerBuilderSetLodBias" => |c, m| w32(m, c.x[0] + smp::LOD_BIAS, unsafe { c.q[0].d[0] } as u32),
        "nvnSamplerBuilderSetMaxAnisotropy" => |c, m| w32(m, c.x[0] + smp::ANISO, unsafe { c.q[0].d[0] } as u32),
        "nvnSamplerBuilderSetCompare" => |c, m| {
            let (b, mode_, func) = (c.x[0], c.x[1] as u32, c.x[2] as u32);
            for (byte, v) in [(smp::CMP_MODE, mode_), (smp::CMP_FUNC, func)] {
                let w = r32(m, b + smp::MODES) & !(0xFF << (8 * byte));
                w32(m, b + smp::MODES, w | (v & 0xFF) << (8 * byte));
            }
        },
        "nvnSamplerBuilderSetReductionFilter" => |c, m| {
            let (b, v, byte) = (c.x[0], c.x[1] as u32, smp::REDUCTION);
            let w = r32(m, b + smp::MODES) & !(0xFF << (8 * byte));
            w32(m, b + smp::MODES, w | (v & 0xFF) << (8 * byte));
        },
        "nvnSamplerBuilderSetBorderColor" | "nvnSamplerBuilderSetBorderColori" | "nvnSamplerBuilderSetBorderColorui" => |c, m| {
            let (dst, src) = (c.x[0] + smp::BORDER, c.x[1]);
            if ok(dst, 16) && ok(src, 16) {
                unsafe { std::ptr::copy(m.add(src as usize), m.add(dst as usize), 16) };
            }
        },
        "nvnSamplerInitialize" => |c, m| {
            let (s, b, n) = (c.x[0], c.x[1], smp::MAGIC);
            if ok(s, n) && ok(b, n) {
                unsafe { std::ptr::copy(m.add(b as usize), m.add(s as usize), n as usize) };
            }
            c.x[0] = 1;
        },
        "nvnSamplerFinalize" | "nvnSamplerSetDebugLabel" => |_, _| {},
        "nvnSamplerCompare" => |c, m| {
            let (a, b) = (c.x[0], c.x[1]);
            let n = smp::MAGIC - smp::MIN;
            let same = a == b
                || (ok(a + smp::MIN, n)
                    && ok(b + smp::MIN, n)
                    && unsafe {
                        std::slice::from_raw_parts(m.add((a + smp::MIN) as usize), n as usize)
                            == std::slice::from_raw_parts(m.add((b + smp::MIN) as usize), n as usize)
                    });
            c.x[0] = same as u64;
        },
        _ => return texture_fast_handler(name),
    };
    Some(Box::new(f))
}

/// The texture builder's setters, the texture and builder getters and the
/// texture view's procs without the kernel lock, each as its locked
/// handler: Mario Tennis Aces makes views and builders for each object it
/// draws (some 2,000 such calls a frame, 3 threads taking turns at the
/// kernel lock at a camera cut).
fn texture_fast_handler(name: &str) -> Option<crate::hle::FastFn> {
    use crate::hle::guest::{r32, r64, w32, w64, write_zero};
    // (64-bit programs: their arguments need no moving.)
    if crate::abi32::is_32bit() {
        return None;
    }
    let f: fn(&mut crate::cpu::Cpu, *mut u8) = match name {
        "nvnTextureBuilderSetDefaults" => |c, m| {
            let b = c.x[0];
            write_zero(m, b, tb::LEN);
            w32(m, b + tb::TARGET, 1);
            w32(m, b + tb::DEPTH, 1);
            w32(m, b + tb::LEVELS, 1);
            w32(m, b + tb::SWIZZLE, 0x0504_0302);
        },
        "nvnTextureBuilderSetDevice" => |c, m| w64(m, c.x[0], c.x[1]),
        "nvnTextureBuilderSetFlags" => |c, m| w32(m, c.x[0] + tb::FLAGS, c.x[1] as u32),
        "nvnTextureBuilderSetTarget" => |c, m| w32(m, c.x[0] + tb::TARGET, c.x[1] as u32),
        "nvnTextureBuilderSetWidth" | "nvnTextureBuilderSetSize1D" => |c, m| w32(m, c.x[0] + tb::WIDTH, c.x[1] as u32),
        "nvnTextureBuilderSetHeight" => |c, m| w32(m, c.x[0] + tb::HEIGHT, c.x[1] as u32),
        "nvnTextureBuilderSetDepth" => |c, m| w32(m, c.x[0] + tb::DEPTH, c.x[1] as u32),
        "nvnTextureBuilderSetLevels" => |c, m| w32(m, c.x[0] + tb::LEVELS, c.x[1] as u32),
        "nvnTextureBuilderSetFormat" => |c, m| w32(m, c.x[0] + tb::FORMAT, c.x[1] as u32),
        "nvnTextureBuilderSetSamples" => |c, m| w32(m, c.x[0] + tb::SAMPLES, c.x[1] as u32),
        "nvnTextureBuilderSetDepthStencilMode" => |c, m| w32(m, c.x[0] + tb::DS_MODE, c.x[1] as u32),
        "nvnTextureBuilderSetStride" => |c, m| w32(m, c.x[0] + tb::STRIDE, c.x[1] as u32),
        "nvnTextureBuilderSetStorage" => |c, m| {
            w64(m, c.x[0] + tb::POOL, c.x[1]);
            w64(m, c.x[0] + tb::OFF, c.x[2]);
        },
        "nvnTextureBuilderGetFlags" | "nvnTextureGetFlags" => |c, m| c.x[0] = r32(m, c.x[0] + tb::FLAGS) as u64,
        "nvnTextureBuilderGetTarget" | "nvnTextureGetTarget" => |c, m| c.x[0] = r32(m, c.x[0] + tb::TARGET) as u64,
        "nvnTextureBuilderGetWidth" | "nvnTextureGetWidth" => |c, m| c.x[0] = r32(m, c.x[0] + tb::WIDTH) as u64,
        "nvnTextureBuilderGetHeight" | "nvnTextureGetHeight" => |c, m| c.x[0] = r32(m, c.x[0] + tb::HEIGHT) as u64,
        "nvnTextureBuilderGetDepth" | "nvnTextureGetDepth" => |c, m| c.x[0] = r32(m, c.x[0] + tb::DEPTH) as u64,
        "nvnTextureBuilderGetLevels" | "nvnTextureGetLevels" => |c, m| c.x[0] = r32(m, c.x[0] + tb::LEVELS) as u64,
        "nvnTextureBuilderGetFormat" | "nvnTextureGetFormat" => |c, m| c.x[0] = r32(m, c.x[0] + tb::FORMAT) as u64,
        "nvnTextureBuilderGetSamples" | "nvnTextureGetSamples" => |c, m| c.x[0] = r32(m, c.x[0] + tb::SAMPLES) as u64,
        "nvnTextureBuilderGetStride" | "nvnTextureGetStride" => |c, m| c.x[0] = r32(m, c.x[0] + tb::STRIDE) as u64,
        "nvnTextureBuilderGetMemoryPool" | "nvnTextureGetMemoryPool" => |c, m| c.x[0] = r64(m, c.x[0] + tb::POOL),
        "nvnTextureBuilderGetMemoryOffset" | "nvnTextureGetMemoryOffset" => |c, m| c.x[0] = r64(m, c.x[0] + tb::OFF),
        "nvnTextureBuilderGetDepthStencilMode" | "nvnTextureGetDepthStencilMode" => |c, m| c.x[0] = r32(m, c.x[0] + tb::DS_MODE) as u64,
        // ---- Texture views (16 bytes)
        "nvnTextureViewSetDefaults" => |c, m| write_zero(m, c.x[0], 16),
        "nvnTextureViewSetLevels" => |c, m| {
            let v = c.x[0];
            let set = r32(m, v) & 0xFFFF | 1;
            w32(m, v, set | ((c.x[1] as u32 & 0xFF) << 16) | ((c.x[2] as u32 & 0xFF) << 24));
        },
        "nvnTextureViewSetLayers" => |c, m| {
            let v = c.x[0];
            w32(m, v, r32(m, v) | 2);
            w32(m, v + view::MIN_LAYER, (c.x[1] as u32 & 0xFFFF) | ((c.x[2] as u32 & 0xFFFF) << 16));
        },
        "nvnTextureViewSetFormat" => |c, m| {
            let v = c.x[0];
            w32(m, v, r32(m, v) | 4);
            let rest = r32(m, v + view::FORMAT) & 0xFFFF_0000;
            w32(m, v + view::FORMAT, rest | (c.x[1] as u32 & 0xFFFF));
        },
        "nvnTextureViewSetTarget" => |c, m| {
            let v = c.x[0];
            w32(m, v, r32(m, v) | 8);
            let rest = r32(m, v + view::FORMAT) & 0xFF00_FFFF;
            w32(m, v + view::FORMAT, rest | ((c.x[1] as u32 & 0xFF) << 16));
        },
        "nvnTextureViewSetDepthStencilMode" => |c, m| {
            let v = c.x[0];
            w32(m, v, r32(m, v) | 32);
            let rest = r32(m, v + view::FORMAT) & 0x00FF_FFFF;
            w32(m, v + view::FORMAT, rest | ((c.x[1] as u32 & 0xFF) << 24));
        },
        "nvnTextureViewSetSwizzle" => |c, m| {
            let v = c.x[0];
            w32(m, v, r32(m, v) | 16);
            let s = (0..4).fold(0u32, |acc, i| acc | ((c.x[1 + i] as u32 & 0xFF) << (8 * i)));
            w32(m, v + view::SWIZZLE, s);
        },
        "nvnTextureViewGetLevels" => |c, m| {
            let w = r32(m, c.x[0]);
            w32(m, c.x[1], (w >> 16) & 0xFF);
            w32(m, c.x[2], w >> 24);
            c.x[0] = (w & 1 != 0) as u64;
        },
        "nvnTextureViewGetLayers" => |c, m| {
            let (w, l) = (r32(m, c.x[0]), r32(m, c.x[0] + view::MIN_LAYER));
            w32(m, c.x[1], l & 0xFFFF);
            w32(m, c.x[2], l >> 16);
            c.x[0] = (w & 2 != 0) as u64;
        },
        "nvnTextureViewGetFormat" => |c, m| {
            let (w, f) = (r32(m, c.x[0]), r32(m, c.x[0] + view::FORMAT));
            w32(m, c.x[1], f & 0xFFFF);
            c.x[0] = (w & 4 != 0) as u64;
        },
        "nvnTextureViewGetTarget" => |c, m| {
            let (w, f) = (r32(m, c.x[0]), r32(m, c.x[0] + view::FORMAT));
            w32(m, c.x[1], (f >> 16) & 0xFF);
            c.x[0] = (w & 8 != 0) as u64;
        },
        "nvnTextureViewGetDepthStencilMode" => |c, m| {
            let (w, f) = (r32(m, c.x[0]), r32(m, c.x[0] + view::FORMAT));
            w32(m, c.x[1], f >> 24);
            c.x[0] = (w & 32 != 0) as u64;
        },
        "nvnTextureViewGetSwizzle" => |c, m| {
            let (w, s) = (r32(m, c.x[0]), r32(m, c.x[0] + view::SWIZZLE));
            for i in 0..4 {
                w32(m, c.x[1 + i], (s >> (8 * i)) & 0xFF);
            }
            c.x[0] = (w & 16 != 0) as u64;
        },
        _ => return None,
    };
    Some(Box::new(f))
}

/// Handlers for the object procs.
pub fn handler(name: &str) -> Option<Handler> {
    Some(match name {
        // ---- Memory pools
        "nvnMemoryPoolBuilderSetDefaults" => h(|c| c.zero(c.arg(0), 0x1C)),
        "nvnMemoryPoolBuilderSetDevice" => h(|c| c.w64(c.arg(0), c.arg(1))),
        "nvnMemoryPoolBuilderSetStorage" => h(|c| {
            let b = c.arg(0);
            c.w64(b + mpb::MEM, c.arg(1));
            c.w64(b + mpb::SIZE, c.arg(2));
        }),
        "nvnMemoryPoolBuilderSetFlags" => h(|c| c.w32(c.arg(0) + mpb::FLAGS, c.arg(1) as u32)),
        "nvnMemoryPoolBuilderGetDevice" => h(|c| c.ret(c.r64(c.arg(0)))),
        "nvnMemoryPoolBuilderGetMemory" => h(|c| c.ret(c.r64(c.arg(0) + mpb::MEM))),
        "nvnMemoryPoolBuilderGetSize" => h(|c| c.ret(c.r64(c.arg(0) + mpb::SIZE))),
        "nvnMemoryPoolBuilderGetFlags" => h(|c| c.ret(c.r32(c.arg(0) + mpb::FLAGS) as u64)),
        "nvnMemoryPoolInitialize" => h(|c| {
            let (p, b) = (c.arg(0), c.arg(1));
            let (mem, size, flags) = (c.r64(b + mpb::MEM), c.r64(b + mpb::SIZE), c.r32(b + mpb::FLAGS));
            c.zero(p, 0x40);
            c.w32(p + mp::MAGIC, MAGIC_POOL);
            c.w32(p + mp::FLAGS, flags);
            c.w64(p + mp::MEM, mem);
            c.w64(p + mp::SIZE, size);
            // A virtual pool mapped piece by piece (sparse textures) reads
            // and writes memory of its own; pages mapped into it are copied
            // in (nvnMemoryPoolMapVirtual).
            const VIRTUAL: u32 = 0x200;
            let mem = if mem == 0 && flags & VIRTUAL != 0 && size != 0 && super::virtual_own_memory() {
                let own = virtual_pool_memory(c.k, size);
                c.w64(p + mp::MEM, own);
                c.k.log_line(format!("[nvn] virtual pool {p:x} (size {size:x}) given its own memory at {own:x}"));
                own
            } else {
                mem
            };
            if mem != 0 {
                crate::vk::backend::register_pool(mem, size);
            }
            c.ret(1);
        }),
        "nvnMemoryPoolFinalize" => h(|c| {
            // A virtual pool's memory is the physical pool's.
            const VIRTUAL: u32 = 0x200;
            if c.r32(c.arg(0) + mp::FLAGS) & VIRTUAL == 0 || super::virtual_own_memory() {
                crate::vk::backend::unregister_pool(c.r64(c.arg(0) + mp::MEM));
            }
            c.w32(c.arg(0) + mp::MAGIC, 0)
        }),
        // nvnMemoryPoolMapVirtual(virtual pool, count, NVNmappingRequest*):
        // each request (physical pool, physical offset, virtual offset,
        // size, storage class) maps part of a physical pool into the
        // virtual one. GPU addresses are guest addresses here, so a mapping
        // of the whole virtual pool from offset 0 makes it an alias of that
        // memory (Animal Crossing maps one 76 MB pool this way). Partial
        // mappings (sparse textures) aren't supported yet and are logged.
        "nvnMemoryPoolMapVirtual" => h(|c| {
            let (pool, n, reqs) = (c.arg(0), c.arg(1), c.arg(2));
            static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let vsize = c.r64(pool + mp::SIZE);
            for i in 0..n.min(4096) {
                let r = reqs + i * 0x28;
                // NVNmappingRequest: {pool *, int64 physical offset, int64
                // virtual offset, uint64 size, storage class}, 0x28 bytes in
                // a 32-bit program too (the pointer is padded to 8). (Read
                // with a 0x20 stride, Metroid Prime Remastered's lists of
                // page mappings came out as garbage after the first.)
                let (phys, poff, voff, size) = (super::read_ptr(&*c, r), c.r64(r + 8), c.r64(r + 0x10), c.r64(r + 0x18));
                if crate::env_flag!("SWRC_MAPLOG") {
                    eprintln!("[mapvirt] pool {pool:x} phys {phys:x} +{poff:x} -> +{voff:x} size {size:x} class {:x}", c.r32(r + 0x20));
                }
                let whole = voff == 0 && size >= vsize && phys != 0;
                // Mario Tennis Aces maps and unmaps each render target's part
                // of a 609 MB pool by itself, always to the same offset of a
                // physical pool as big: one memory seen through two pools.
                let same = phys != 0 && poff == voff && c.r64(phys + mp::SIZE) >= vsize;
                let mapped = c.r64(pool + mp::MEM);
                if same && mapped == 0 {
                    let mem = c.r64(phys + mp::MEM);
                    c.w64(pool + mp::MEM, mem);
                    c.k.log_line(format!("[nvn] virtual pool {pool:x} (size {vsize:x}) is physical pool {phys:x} at {mem:x}"));
                }
                // (phys 0: unmapped, its memory unused.)
                if phys == 0 || (same && (mapped == 0 || mapped == c.r64(phys + mp::MEM))) {
                    continue;
                }
                if super::virtual_own_memory() && mapped != 0 {
                    // Own memory: the page's contents are copied in.
                    let src = c.r64(phys + mp::MEM);
                    if src != 0 && voff.saturating_add(size) <= vsize && size <= 0x1000_0000 {
                        c.copy(mapped + voff, src + poff, size as usize);
                        crate::vk::backend::texture_initialized(mapped + voff);
                    }
                    continue;
                }
                if whole {
                    let mem = c.r64(phys + mp::MEM) + poff;
                    c.w64(pool + mp::MEM, mem);
                }
                if !whole && LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 12 {
                    let line = format!(
                        "[nvn] map virtual (partial, not supported): pool {pool:x} (flags {:x}, size {:x}) phys pool {:x} +{:x} -> +{:x} size {:x} class {:x}",
                        c.r32(pool + mp::FLAGS),
                        c.r64(pool + mp::SIZE),
                        c.r64(r),
                        c.r64(r + 8),
                        c.r64(r + 0x10),
                        c.r64(r + 0x18),
                        c.r32(r + 0x20)
                    );
                    c.k.log_line(line);
                }
            }
            c.ret(1);
        }),
        "nvnMemoryPoolMap" | "nvnMemoryPoolGetBufferAddress" => h(|c| c.ret(c.r64(c.arg(0) + mp::MEM))),
        "nvnMemoryPoolGetSize" => h(|c| c.ret(c.r64(c.arg(0) + mp::SIZE))),
        "nvnMemoryPoolGetFlags" => h(|c| c.ret(c.r32(c.arg(0) + mp::FLAGS) as u64)),
        // Memory is coherent here.
        "nvnMemoryPoolFlushMappedRange" | "nvnMemoryPoolInvalidateMappedRange" | "nvnMemoryPoolSetDebugLabel" => h(|_| {}),
        // ---- Buffers
        "nvnBufferBuilderSetDefaults" => h(|c| c.zero(c.arg(0), 0x20)),
        "nvnBufferBuilderSetDevice" => h(|c| c.w64(c.arg(0), c.arg(1))),
        "nvnBufferBuilderSetStorage" => h(|c| {
            let b = c.arg(0);
            c.w64(b + bb::POOL, c.arg(1));
            c.w64(b + bb::OFF, c.arg(2));
            c.w64(b + bb::SIZE, c.arg(3));
        }),
        "nvnBufferBuilderGetMemoryPool" => h(|c| c.ret(c.r64(c.arg(0) + bb::POOL))),
        "nvnBufferBuilderGetMemoryOffset" => h(|c| c.ret(c.r64(c.arg(0) + bb::OFF))),
        "nvnBufferBuilderGetSize" => h(|c| c.ret(c.r64(c.arg(0) + bb::SIZE))),
        "nvnBufferInitialize" => h(|c| {
            let (o, b) = (c.arg(0), c.arg(1));
            let (pool, off, size) = (c.r64(b + bb::POOL), c.r64(b + bb::OFF), c.r64(b + bb::SIZE));
            let base = c.r64(pool + mp::MEM);
            c.zero(o, 0x30);
            c.w64(o + buf::POOL, pool);
            c.w64(o + buf::BASE, base);
            c.w64(o + buf::SIZE, size);
            c.w64(o + buf::OFF, off);
            c.ret(1);
        }),
        "nvnBufferFinalize" | "nvnBufferFlushMappedRange" | "nvnBufferInvalidateMappedRange" | "nvnBufferSetDebugLabel" => h(|_| {}),
        "nvnBufferMap" | "nvnBufferGetAddress" => h(|c| c.ret(c.r64(c.arg(0) + buf::BASE).wrapping_add(c.r64(c.arg(0) + buf::OFF)))),
        "nvnBufferGetSize" => h(|c| c.ret(c.r64(c.arg(0) + buf::SIZE))),
        "nvnBufferGetMemoryPool" => h(|c| c.ret(c.r64(c.arg(0) + buf::POOL))),
        "nvnBufferGetMemoryOffset" => h(|c| c.ret(c.r64(c.arg(0) + buf::OFF))),
        // ---- Samplers
        "nvnSamplerBuilderSetDefaults" => h(|c| {
            let b = c.arg(0);
            c.zero(b, smp::MAGIC as usize);
            c.w32(b + smp::LOD_MAX, 1000.0f32.to_bits());
            c.w32(b + smp::ANISO, 1.0f32.to_bits());
            // Wrap modes default to REPEAT.
            for i in 0..3 {
                c.w32(b + smp::WRAP + 4 * i, 1);
            }
        }),
        "nvnSamplerBuilderSetDevice" => h(|c| c.w64(c.arg(0), c.arg(1))),
        "nvnSamplerBuilderSetMinMagFilter" => h(|c| {
            let b = c.arg(0);
            c.w32(b + smp::MIN, c.arg(1) as u32);
            c.w32(b + smp::MAG, c.arg(2) as u32);
        }),
        "nvnSamplerBuilderSetWrapMode" => h(|c| {
            let b = c.arg(0);
            for i in 0..3 {
                c.w32(b + smp::WRAP + 4 * i, c.arg(1 + i as usize) as u32);
            }
        }),
        "nvnSamplerBuilderSetLodClamp" => h(|c| {
            let b = c.arg(0);
            c.w32(b + smp::LOD_MIN, c.farg(0).to_bits());
            c.w32(b + smp::LOD_MAX, c.farg(1).to_bits());
        }),
        "nvnSamplerBuilderSetLodBias" => h(|c| c.w32(c.arg(0) + smp::LOD_BIAS, c.farg(0).to_bits())),
        "nvnSamplerBuilderSetLodSnap" => h(|c| {
            let v = (c.farg(0).clamp(0.0, 7.9) * 32.0) as u32;
            set_sampler_mode(c, c.arg(0), smp::LOD_SNAP, v)
        }),
        "nvnSamplerBuilderSetMaxAnisotropy" => h(|c| c.w32(c.arg(0) + smp::ANISO, c.farg(0).to_bits())),
        "nvnSamplerBuilderSetCompare" => h(|c| {
            let b = c.arg(0);
            set_sampler_mode(c, b, smp::CMP_MODE, c.arg(1) as u32);
            set_sampler_mode(c, b, smp::CMP_FUNC, c.arg(2) as u32);
        }),
        "nvnSamplerBuilderSetReductionFilter" => h(|c| set_sampler_mode(c, c.arg(0), smp::REDUCTION, c.arg(1) as u32)),
        "nvnSamplerBuilderSetBorderColor" | "nvnSamplerBuilderSetBorderColori" | "nvnSamplerBuilderSetBorderColorui" => {
            h(|c| c.copy(c.arg(0) + smp::BORDER, c.arg(1), 16))
        }
        "nvnSamplerInitialize" => h(|c| {
            let (s, b) = (c.arg(0), c.arg(1));
            c.copy(s, b, smp::MAGIC as usize);
            c.ret(1);
        }),
        "nvnSamplerFinalize" | "nvnSamplerSetDebugLabel" => h(|_| {}),
        // nvnSamplerCompare(a, b) / nvnTextureCompare(a, b): whether two objects
        // are the same in everything they were made with. Super Mario Odyssey's
        // engine keeps a table of the samplers in use and shares one id among
        // equal ones (agl::driver::NVNMgr::isEqual, by its 1.0.0 symbols); with
        // "never equal" every sampler took a row of its own, the table ran full
        // some scenes in, and textures were then bound with no sampler at all
        // (the ground lit white after Cappy's scene: the ambient occlusion pass
        // read its noise texture unrepeated).
        "nvnSamplerCompare" => h(|c| {
            let (a, b) = (c.arg(0), c.arg(1));
            let n = (smp::MAGIC - smp::MIN) as usize;
            let same = a == b || c.k.mem.read_vec(a + smp::MIN, n).ok() == c.k.mem.read_vec(b + smp::MIN, n).ok();
            c.ret(same as u64);
        }),
        "nvnTextureCompare" => h(|c| {
            let (a, b) = (c.arg(0), c.arg(1));
            let n = (tex::LAYERS + 4) as usize;
            let same = a == b || c.k.mem.read_vec(a, n).ok() == c.k.mem.read_vec(b, n).ok();
            c.ret(same as u64);
        }),
        // What a sampler (or builder: the same fields) was made with. Games
        // read these to make a variant of a sampler: Animal Crossing builds
        // its anisotropic samplers from the plain ones' filters and wrap
        // modes, and without these read stack garbage (nearest
        // magnification, no mipmaps, clamped: blocky ground and snow).
        "nvnSamplerGetMinMagFilter" | "nvnSamplerBuilderGetMinMagFilter" => h(|c| {
            let s = c.arg(0);
            for (out, field) in [(c.arg(1), smp::MIN), (c.arg(2), smp::MAG)] {
                if out != 0 {
                    c.w32(out, c.r32(s + field));
                }
            }
        }),
        "nvnSamplerGetWrapMode" | "nvnSamplerBuilderGetWrapMode" => h(|c| {
            let s = c.arg(0);
            for i in 0..3u64 {
                let out = c.arg(1 + i as usize);
                if out != 0 {
                    c.w32(out, c.r32(s + smp::WRAP + 4 * i));
                }
            }
        }),
        "nvnSamplerGetLodClamp" | "nvnSamplerBuilderGetLodClamp" => h(|c| {
            let s = c.arg(0);
            for (out, field) in [(c.arg(1), smp::LOD_MIN), (c.arg(2), smp::LOD_MAX)] {
                if out != 0 {
                    c.w32(out, c.r32(s + field));
                }
            }
        }),
        "nvnSamplerGetCompare" | "nvnSamplerBuilderGetCompare" => h(|c| {
            let s = c.arg(0);
            for (out, field) in [(c.arg(1), smp::CMP_MODE), (c.arg(2), smp::CMP_FUNC)] {
                if out != 0 {
                    c.w32(out, sampler_mode(c, s, field));
                }
            }
        }),
        "nvnSamplerGetBorderColor"
        | "nvnSamplerGetBorderColori"
        | "nvnSamplerGetBorderColorui"
        | "nvnSamplerBuilderGetBorderColor"
        | "nvnSamplerBuilderGetBorderColori"
        | "nvnSamplerBuilderGetBorderColorui" => h(|c| {
            if c.arg(1) != 0 {
                c.copy(c.arg(1), c.arg(0) + smp::BORDER, 16)
            }
        }),
        "nvnSamplerGetLodBias" | "nvnSamplerBuilderGetLodBias" => h(|c| ret_f32_field(c, smp::LOD_BIAS)),
        "nvnSamplerGetLodSnap" | "nvnSamplerBuilderGetLodSnap" => h(|c| {
            let v = sampler_mode(c, c.arg(0), smp::LOD_SNAP) as f32 / 32.0;
            c.cpu.q[0].d = [v.to_bits() as u64, 0];
        }),
        "nvnSamplerGetMaxAnisotropy" | "nvnSamplerBuilderGetMaxAnisotropy" => h(|c| ret_f32_field(c, smp::ANISO)),
        "nvnSamplerGetReductionFilter" | "nvnSamplerBuilderGetReductionFilter" => h(|c| c.ret(sampler_mode(c, c.arg(0), smp::REDUCTION) as u64)),
        // ---- Texture and sampler pools
        "nvnSamplerPoolInitialize" | "nvnTexturePoolInitialize" => h(|c| {
            let p = c.arg(0);
            c.w64(p + dpool::POOL, c.arg(1));
            c.w64(p + dpool::OFF, c.arg(2));
            c.w64(p + dpool::COUNT, c.arg(3));
            c.ret(1);
        }),
        "nvnSamplerPoolFinalize" | "nvnTexturePoolFinalize" | "nvnSamplerPoolSetDebugLabel" | "nvnTexturePoolSetDebugLabel" => h(|_| {}),
        "nvnSamplerPoolGetMemoryPool" | "nvnTexturePoolGetMemoryPool" => h(|c| c.ret(c.r64(c.arg(0) + dpool::POOL))),
        "nvnSamplerPoolGetMemoryOffset" | "nvnTexturePoolGetMemoryOffset" => h(|c| c.ret(c.r64(c.arg(0) + dpool::OFF))),
        "nvnSamplerPoolGetSize" | "nvnTexturePoolGetSize" => h(|c| c.ret(c.r64(c.arg(0) + dpool::COUNT))),
        // RegisterSampler(pool, id, sampler) / RegisterSamplerBuilder(pool, id, builder)
        "nvnSamplerPoolRegisterSampler" | "nvnSamplerPoolRegisterSamplerBuilder" => h(|c| {
            let at = descriptor(c, c.arg(0), c.arg(1));
            let src = c.arg(2);
            c.copy(at, src + smp::MIN, smp::DESC_LEN);
            // The depth compare mode and function ride in the spare high bits
            // of the R wrap mode (the descriptor has no room of its own).
            let (mode, func) = (sampler_mode(c, src, smp::CMP_MODE), sampler_mode(c, src, smp::CMP_FUNC));
            let r = c.r32(at + 0x10) & 0xFFFF;
            c.w32(at + 0x10, r | func << 16 | mode << 24);
            // The maximum anisotropy (1 to 16) rides above the min filter.
            let aniso = f32::from_bits(c.r32(src + smp::ANISO));
            let aniso = if aniso.is_finite() { aniso.clamp(1.0, 16.0) as u32 } else { 1 };
            // The border colour, as one of the three Vulkan has (bits 16-17:
            // 0 transparent black, 1 opaque black, 2 opaque white). Shadow
            // maps are sampled with a white border: lit outside the map.
            let border: Vec<f32> = (0..4).map(|i| f32::from_bits(c.r32(src + smp::BORDER + 4 * i))).collect();
            let border = match (border[0] + border[1] + border[2] >= 1.5, border[3] >= 0.5) {
                (true, _) => 2,
                (false, true) => 1,
                (false, false) => 0,
            };
            // The reduction filter (0 average, 1 min, 2 max; bits 20-21).
            // Legends: Z-A builds its depth pyramid with a min sampler.
            let reduction = sampler_mode(c, src, smp::REDUCTION).min(2);
            let min = c.r32(at) & 0xFF;
            // Any other colour, for the titles that keep it (vk::custom_borders):
            // 3, its alpha in bits 24-31 here (the reduction keeps bits 20-21) and red, green, blue in bits
            // 8-31 of the mag filter word, 8 bits each.
            let rgba: Vec<f32> = (0..4).map(|i| f32::from_bits(c.r32(src + smp::BORDER + 4 * i))).collect();
            let exact = [[0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], [1.0, 1.0, 1.0, 1.0]];
            if crate::vk::custom_borders() && !exact.iter().any(|e| e[..] == rgba[..]) {
                let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
                let mag = c.r32(at + 4) & 0xFF;
                c.w32(at + 4, mag | q(rgba[0]) << 8 | q(rgba[1]) << 16 | q(rgba[2]) << 24);
                c.w32(at, min | aniso << 8 | 3 << 16 | reduction << 20 | q(rgba[3]) << 24);
            } else {
                c.w32(at, min | aniso << 8 | border << 16 | reduction << 20);
            }
            // SWRC_SAMPLERLOG=1: each sampler id the first time it is registered,
            // with the running count (cheap: a title that runs its pool full).
            if crate::env_flag!("SWRC_SAMPLERLOG") {
                static SEEN: std::sync::Mutex<std::collections::BTreeSet<u64>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
                let mut seen = SEEN.lock().unwrap();
                if seen.insert(c.arg(1)) {
                    eprintln!("[samplerlog] new id {} ({} so far, pool of {})", c.arg(1), seen.len(), c.r64(c.arg(0) + dpool::COUNT));
                }
            }
            if crate::env_flag!("SWRC_VIEWLOG") {
                let w: Vec<u32> = (0..24).map(|i| c.r32(src + 4 * i)).collect();
                eprintln!("[sampler] pool {:x} id {} at {at:x} src {src:x}: {w:x?}", c.arg(0), c.arg(1));
            }
        }),
        // RegisterTexture(pool, id, texture, view) / RegisterImage(...)
        "nvnTexturePoolRegisterTexture" | "nvnTexturePoolRegisterImage" => h(|c| {
            let at = descriptor(c, c.arg(0), c.arg(1));
            write_texture_desc(c, at, c.arg(2), c.arg(3));
        }),
        // ---- Texture builders
        "nvnTextureBuilderSetDefaults" => h(|c| {
            let b = c.arg(0);
            c.zero(b, tb::LEN);
            c.w32(b + tb::TARGET, 1);
            c.w32(b + tb::DEPTH, 1);
            c.w32(b + tb::LEVELS, 1);
            c.w32(b + tb::SWIZZLE, 0x0504_0302); // R, G, B, A selectors
        }),
        "nvnTextureBuilderSetDevice" => h(|c| c.w64(c.arg(0), c.arg(1))),
        "nvnTextureBuilderSetFlags" => h(|c| c.w32(c.arg(0) + tb::FLAGS, c.arg(1) as u32)),
        "nvnTextureBuilderSetTarget" => h(|c| c.w32(c.arg(0) + tb::TARGET, c.arg(1) as u32)),
        "nvnTextureBuilderSetWidth" => h(|c| c.w32(c.arg(0) + tb::WIDTH, c.arg(1) as u32)),
        "nvnTextureBuilderSetHeight" => h(|c| c.w32(c.arg(0) + tb::HEIGHT, c.arg(1) as u32)),
        "nvnTextureBuilderSetDepth" => h(|c| c.w32(c.arg(0) + tb::DEPTH, c.arg(1) as u32)),
        "nvnTextureBuilderSetSize1D" => h(|c| c.w32(c.arg(0) + tb::WIDTH, c.arg(1) as u32)),
        "nvnTextureBuilderSetSize2D" => h(|c| {
            let b = c.arg(0);
            c.w32(b + tb::WIDTH, c.arg(1) as u32);
            c.w32(b + tb::HEIGHT, c.arg(2) as u32);
        }),
        "nvnTextureBuilderSetSize3D" => h(|c| {
            let b = c.arg(0);
            c.w32(b + tb::WIDTH, c.arg(1) as u32);
            c.w32(b + tb::HEIGHT, c.arg(2) as u32);
            c.w32(b + tb::DEPTH, c.arg(3) as u32);
        }),
        "nvnTextureBuilderSetLevels" => h(|c| c.w32(c.arg(0) + tb::LEVELS, c.arg(1) as u32)),
        "nvnTextureBuilderSetFormat" => h(|c| c.w32(c.arg(0) + tb::FORMAT, c.arg(1) as u32)),
        "nvnTextureBuilderSetSamples" => h(|c| c.w32(c.arg(0) + tb::SAMPLES, c.arg(1) as u32)),
        "nvnTextureBuilderSetSwizzle" => h(|c| {
            let v = (0..4).fold(0u32, |acc, i| acc | ((c.arg(1 + i) as u32 & 0xFF) << (8 * i)));
            c.w32(c.arg(0) + tb::SWIZZLE, v)
        }),
        "nvnTextureBuilderSetDepthStencilMode" => h(|c| c.w32(c.arg(0) + tb::DS_MODE, c.arg(1) as u32)),
        "nvnTextureBuilderSetStride" => h(|c| c.w32(c.arg(0) + tb::STRIDE, c.arg(1) as u32)),
        "nvnTextureBuilderSetStorage" => h(|c| {
            let b = c.arg(0);
            c.w64(b + tb::POOL, c.arg(1));
            c.w64(b + tb::OFF, c.arg(2));
        }),
        "nvnTextureBuilderSetPackagedTextureData" => h(|c| c.w64(c.arg(0) + tb::PKG_DATA, c.arg(1))),
        // SetPackagedTextureLayout(builder, const NVNpackagedTextureLayout *): byte 0 is log2 of the block height, byte 1
        // of the GOB columns rows are padded to (layout::Layout::tile_w).
        "nvnTextureBuilderSetPackagedTextureLayout" => h(|c| {
            let v = if c.arg(1) == 0 { 0 } else {
                let layout = c.r32(c.arg(1));
                (layout & 0xFF) + 1 | (layout & 0xFF00) << 8
            };
            if crate::env_flag!("SWRC_TEXINITLOG") && c.arg(1) != 0 {
                let b = c.arg(0);
                let (w, h) = (c.r32(b + tb::WIDTH), c.r32(b + tb::HEIGHT));
                eprintln!("[texlayout] builder 0x{b:x} {w}x{h}: {:08x} {:08x}", c.r32(c.arg(1)), c.r32(c.arg(1) + 4));
            }
            c.w32(c.arg(0) + tb::PKG_BLOCK, v)
        }),
        "nvnTextureBuilderSetGLTextureName" => h(|_| {}),
        "nvnTextureBuilderGetStorageSize" => h(|c| {
            let d = desc_of(c, c.arg(0));
            c.ret(layout::layout(&d).size)
        }),
        "nvnTextureBuilderGetStorageAlignment" => h(|c| {
            let d = desc_of(c, c.arg(0));
            c.ret(layout::layout(&d).align as u64)
        }),
        // GetSparseTileLayout(builder, NVNtextureSparseTileLayout *): {int
        // numTiledLevels, tileWidth, tileHeight, tileDepth, reserved[4]}.
        // First needed by Metroid Prime Remastered's texture streaming; left
        // unwritten, it read its stack's leftovers as the tile size.
        "nvnTextureBuilderGetSparseTileLayout" => h(|c| {
            let d = desc_of(c, c.arg(0));
            let out = c.arg(1);
            if out != 0 {
                let (levels, w, h, depth) = layout::sparse_tile_layout(&d);
                c.w32(out, levels);
                c.w32(out + 4, w);
                c.w32(out + 8, h);
                c.w32(out + 12, depth);
                for i in 0..4 {
                    c.w32(out + 16 + 4 * i, 0);
                }
            }
        }),
        // NVNstorageClass: only matters for compressed and sparse storage.
        "nvnTextureBuilderGetStorageClass" | "nvnTextureBuilderGetRawStorageClass" | "nvnTextureGetStorageClass" | "nvnTextureGetRawStorageClass" => {
            h(|c| c.ret(0))
        }
        "nvnTextureBuilderGetDevice" => h(|c| c.ret(c.r64(c.arg(0)))),
        // GetSwizzle(texture, r, g, b, a): the component each is read from.
        "nvnTextureBuilderGetSwizzle" | "nvnTextureGetSwizzle" => h(|c| {
            let v = c.r32(c.arg(0) + tb::SWIZZLE);
            for i in 0..4 {
                if c.arg(1 + i) != 0 {
                    c.w32(c.arg(1 + i), v >> (8 * i) & 0xFF);
                }
            }
        }),
        "nvnTextureBuilderGetFlags" | "nvnTextureGetFlags" => h(|c| c.ret(c.r32(c.arg(0) + tb::FLAGS) as u64)),
        "nvnTextureBuilderGetTarget" | "nvnTextureGetTarget" => h(|c| c.ret(c.r32(c.arg(0) + tb::TARGET) as u64)),
        "nvnTextureBuilderGetWidth" | "nvnTextureGetWidth" => h(|c| c.ret(c.r32(c.arg(0) + tb::WIDTH) as u64)),
        "nvnTextureBuilderGetHeight" | "nvnTextureGetHeight" => h(|c| c.ret(c.r32(c.arg(0) + tb::HEIGHT) as u64)),
        "nvnTextureBuilderGetDepth" | "nvnTextureGetDepth" => h(|c| c.ret(c.r32(c.arg(0) + tb::DEPTH) as u64)),
        "nvnTextureBuilderGetLevels" | "nvnTextureGetLevels" => h(|c| c.ret(c.r32(c.arg(0) + tb::LEVELS) as u64)),
        "nvnTextureBuilderGetFormat" | "nvnTextureGetFormat" => h(|c| c.ret(c.r32(c.arg(0) + tb::FORMAT) as u64)),
        "nvnTextureBuilderGetSamples" | "nvnTextureGetSamples" => h(|c| c.ret(c.r32(c.arg(0) + tb::SAMPLES) as u64)),
        "nvnTextureBuilderGetStride" | "nvnTextureGetStride" => h(|c| c.ret(c.r32(c.arg(0) + tb::STRIDE) as u64)),
        "nvnTextureBuilderGetMemoryPool" | "nvnTextureGetMemoryPool" => h(|c| c.ret(c.r64(c.arg(0) + tb::POOL))),
        "nvnTextureBuilderGetMemoryOffset" | "nvnTextureGetMemoryOffset" => h(|c| c.ret(c.r64(c.arg(0) + tb::OFF))),
        "nvnTextureBuilderGetDepthStencilMode" | "nvnTextureGetDepthStencilMode" => h(|c| c.ret(c.r32(c.arg(0) + tb::DS_MODE) as u64)),
        // ---- Textures
        "nvnTextureInitialize" => h(|c| {
            let (t, b) = (c.arg(0), c.arg(1));
            let d = desc_of(c, b);
            let l = layout::layout(&d);
            let addr = storage_addr(c, b);
            let pkg = c.r64(b + tb::PKG_DATA);
            // SWRC_TEXINITLOG=1: what each texture is made with.
            if crate::env_flag!("SWRC_TEXINITLOG") {
                eprintln!("[texinit] 0x{addr:x} pkg 0x{pkg:x} {d:?} -> {l:?}");
            }
            c.copy(t, b, tb::LEN);
            c.w32(t + tex::MAGIC, MAGIC_TEXTURE);
            c.w32(t + tex::TILE_H, l.tile_h | l.tile_w << 4);
            c.w64(t + tex::ADDR, addr);
            c.w64(t + tex::SIZE, l.size);
            c.w64(t + tex::LAYER_SIZE, l.layer_size);
            c.w32(t + tex::LINEAR_STRIDE, if l.linear { l.stride } else { 0 });
            c.w32(t + tex::LAYERS, l.layers);
            layout::note_texture(addr, &d, &l);
            // Packaged texture data is already in the hardware layout.
            if pkg != 0 && addr != 0 && pkg != addr {
                c.copy(addr, pkg, l.size as usize);
            }
            // A cached image of this memory is checked again before use.
            crate::vk::backend::texture_initialized(addr);
            c.ret(1);
        }),
        "nvnTextureFinalize" | "nvnTextureSetDebugLabel" => h(|c| c.w32(c.arg(0) + tex::MAGIC, 0)),
        "nvnTextureGetStorageSize" => h(|c| c.ret(c.r64(c.arg(0) + tex::SIZE))),
        // Room for a saved ZCull region (nvnCommandBufferSaveZCullData), which
        // is never written here: one word per 16x16 pixels, in whole 4 KB.
        // Not 0: Echoes of Wisdom allocates it from its pools, and the SDK's
        // allocator runs off its tables when asked for nothing.
        "nvnTextureBuilderGetZCullStorageSize" | "nvnTextureGetZCullStorageSize" => h(|c| {
            let (w, hgt) = (c.r32(c.arg(0) + tb::WIDTH) as u64, c.r32(c.arg(0) + tb::HEIGHT) as u64);
            c.ret((w.div_ceil(16) * hgt.div_ceil(16) * 4).max(1).next_multiple_of(0x1000))
        }),
        "nvnTextureGetTextureAddress" => h(|c| c.ret(c.r64(c.arg(0) + tex::ADDR))),
        // nvnTextureGetViewOffset(texture, view): where the view's first
        // level and layer start in the texture's storage. Tears of the
        // Kingdom copies each mip level of its streamed textures there; 0
        // left every level past the first zero (invalid ASTC: magenta).
        // Per game (set_view_offsets); others get 0 as before.
        "nvnTextureGetViewOffset" => h(|c| {
            let (t, v) = (c.arg(0), c.arg(1));
            if v == 0 || !VIEW_OFFSETS.load(std::sync::atomic::Ordering::Relaxed) {
                return c.ret(0);
            }
            let d = desc_of(c, t);
            let l = layout::layout(&d);
            let w = c.r32(v);
            let level = if w & 1 != 0 { (w >> 16) & 0xFF } else { 0 };
            let layer = if w & 2 != 0 { c.r32(v + view::MIN_LAYER) & 0xFFFF } else { 0 };
            c.ret(layer as u64 * l.layer_size + layout::level_offset(&d, &l, level))
        }),
        // ---- Texture views (16 bytes)
        "nvnTextureViewSetDefaults" => h(|c| c.zero(c.arg(0), 16)),
        "nvnTextureViewSetLevels" => h(|c| {
            let v = c.arg(0);
            let set = c.r32(v) & 0xFFFF | 1;
            c.w32(v, set | ((c.arg(1) as u32 & 0xFF) << 16) | ((c.arg(2) as u32 & 0xFF) << 24));
        }),
        "nvnTextureViewSetLayers" => h(|c| {
            let v = c.arg(0);
            let set = c.r32(v) | 2;
            c.w32(v, set);
            c.w32(v + view::MIN_LAYER, (c.arg(1) as u32 & 0xFFFF) | ((c.arg(2) as u32 & 0xFFFF) << 16));
        }),
        "nvnTextureViewSetFormat" => h(|c| {
            let v = c.arg(0);
            let set = c.r32(v) | 4;
            c.w32(v, set);
            let rest = c.r32(v + view::FORMAT) & 0xFFFF_0000;
            c.w32(v + view::FORMAT, rest | (c.arg(1) as u32 & 0xFFFF));
        }),
        "nvnTextureViewSetTarget" => h(|c| {
            let v = c.arg(0);
            let set = c.r32(v) | 8;
            c.w32(v, set);
            let rest = c.r32(v + view::FORMAT) & 0xFF00_FFFF;
            c.w32(v + view::FORMAT, rest | ((c.arg(1) as u32 & 0xFF) << 16));
        }),
        "nvnTextureViewSetDepthStencilMode" => h(|c| {
            let v = c.arg(0);
            let set = c.r32(v) | 32;
            c.w32(v, set);
            let rest = c.r32(v + view::FORMAT) & 0x00FF_FFFF;
            c.w32(v + view::FORMAT, rest | ((c.arg(1) as u32 & 0xFF) << 24));
        }),
        "nvnTextureViewSetSwizzle" => h(|c| {
            let v = c.arg(0);
            let set = c.r32(v) | 16;
            c.w32(v, set);
            let s = (0..4).fold(0u32, |acc, i| acc | ((c.arg(1 + i) as u32 & 0xFF) << (8 * i)));
            c.w32(v + view::SWIZZLE, s);
        }),
        // Getters: write the field and return whether it was set.
        "nvnTextureViewGetLevels" => h(|c| {
            let w = c.r32(c.arg(0));
            c.w32(c.arg(1), (w >> 16) & 0xFF);
            c.w32(c.arg(2), w >> 24);
            c.ret((w & 1 != 0) as u64)
        }),
        "nvnTextureViewGetLayers" => h(|c| {
            let (w, l) = (c.r32(c.arg(0)), c.r32(c.arg(0) + view::MIN_LAYER));
            c.w32(c.arg(1), l & 0xFFFF);
            c.w32(c.arg(2), l >> 16);
            c.ret((w & 2 != 0) as u64)
        }),
        "nvnTextureViewGetFormat" => h(|c| {
            let (w, f) = (c.r32(c.arg(0)), c.r32(c.arg(0) + view::FORMAT));
            c.w32(c.arg(1), f & 0xFFFF);
            c.ret((w & 4 != 0) as u64)
        }),
        "nvnTextureViewGetTarget" => h(|c| {
            let (w, f) = (c.r32(c.arg(0)), c.r32(c.arg(0) + view::FORMAT));
            c.w32(c.arg(1), (f >> 16) & 0xFF);
            c.ret((w & 8 != 0) as u64)
        }),
        "nvnTextureViewGetDepthStencilMode" => h(|c| {
            let (w, f) = (c.r32(c.arg(0)), c.r32(c.arg(0) + view::FORMAT));
            c.w32(c.arg(1), f >> 24);
            c.ret((w & 32 != 0) as u64)
        }),
        "nvnTextureViewGetSwizzle" => h(|c| {
            let (w, s) = (c.r32(c.arg(0)), c.r32(c.arg(0) + view::SWIZZLE));
            for i in 0..4 {
                c.w32(c.arg(1 + i), (s >> (8 * i)) & 0xFF);
            }
            c.ret((w & 16 != 0) as u64)
        }),
        "nvnTextureViewCompare" => h(|c| {
            let (a, b) = (
                c.k.mem.read_vec(c.arg(0), 16).unwrap_or_default(),
                c.k.mem.read_vec(c.arg(1), 16).unwrap_or_default(),
            );
            c.ret((a == b) as u64)
        }),
        // ---- Programs (0xC0): stage count, then up to six {code address, control section}.
        "nvnProgramInitialize" => h(|c| {
            c.zero(c.arg(0), prog::STAGES as usize + 16 * 6);
            c.w32(c.arg(0), 1);
            c.ret(1)
        }),
        "nvnProgramFinalize" => h(|c| c.w32(c.arg(0), 0)),
        "nvnProgramSetDebugLabel" => h(|_| {}),
        // SetShaders(program, count, const NVNshaderData *) / SetShadersExt (entries of 0x18 bytes)
        "nvnProgramSetShaders" | "nvnProgramSetShadersExt" => {
            // (A 32-bit program's Ext entries are 0x10 bytes: {data, control,
            // a 4-byte pointer}, as Tokyo Mirage Sessions builds them.)
            let stride = if name.ends_with("Ext") && !crate::abi32::is_32bit() { 0x18 } else { 0x10 };
            h(move |c| {
                let (p, n, list) = (c.arg(0), c.arg(1).min(6), c.arg(2));
                c.w32(p + prog::COUNT, n as u32);
                for i in 0..n {
                    // NVNshaderData: {NVNbufferAddress data, const void *control}
                    // (16 bytes in a 32-bit program too: the u64 aligns it).
                    let (data, mut control) = (c.r64(list + stride * i), super::read_ptr(&*c, list + stride * i + 8));
                    // NVN reads the control section now; the title may free it.
                    let size = crate::vk::shader::CONTROL_SIZE;
                    if control != 0
                        && let Ok(bytes) = c.k.mem.read_vec(control, size)
                    {
                        control = super::draw::keep_control(bytes);
                    }
                    c.w64(p + prog::STAGES + 16 * i, data);
                    c.w64(p + prog::STAGES + 16 * i + 8, control);
                }
                c.ret(1);
            })
        }
        // ---- Events: a 32-bit value in a memory pool (builder: pool at 0,
        // offset at 8; event: address at 0, pool at 8, offset at 16). The
        // command buffer's SignalEvent writes it when the queue gets there
        // (Pikmin 4 reuses texture IDs only once its events say the GPU has
        // passed a frame: without them its pool of IDs ran out).
        "nvnEventBuilderSetDefaults" => h(|c| c.zero(c.arg(0), 16)),
        "nvnEventBuilderSetStorage" => h(|c| {
            c.w64(c.arg(0), c.arg(1));
            c.w64(c.arg(0) + 8, c.arg(2));
        }),
        "nvnEventBuilderGetStorage" => h(|c| {
            if c.arg(1) != 0 {
                c.w64(c.arg(1), c.r64(c.arg(0) + 8));
            }
            c.ret(c.r64(c.arg(0)))
        }),
        "nvnEventInitialize" => h(|c| {
            let (ev, eb) = (c.arg(0), c.arg(1));
            let (pool, off) = (c.r64(eb), c.r64(eb + 8));
            let addr = if pool == 0 { 0 } else { c.r64(pool + mp::MEM).wrapping_add(off) };
            c.w64(ev, addr);
            c.w64(ev + 8, pool);
            c.w64(ev + 16, off);
            c.ret(u64::from(addr != 0))
        }),
        "nvnEventFinalize" | "nvnEventSetDebugLabel" => h(|_| {}),
        "nvnEventGetMemoryPool" => h(|c| c.ret(c.r64(c.arg(0) + 8))),
        "nvnEventGetMemoryOffset" => h(|c| c.ret(c.r64(c.arg(0) + 16))),
        "nvnEventGetValue" => h(|c| {
            let a = c.r64(c.arg(0));
            c.ret(if a == 0 { 0 } else { u64::from(c.r32(a)) })
        }),
        // Signal(event, mode WRITE 0 / ADD 1, value)
        "nvnEventSignal" => h(|c| {
            let a = c.r64(c.arg(0));
            if a != 0 {
                let v = c.arg(2) as u32;
                let v = if c.arg(1) == 1 { c.r32(a).wrapping_add(v) } else { v };
                c.w32(a, v);
            }
        }),
        // ---- Syncs. Submissions run on the GPU queue thread; a fence is
        // the number of the last job queued before it (sync + 8), signalled
        // once the queue has done that job.
        "nvnSyncInitialize" => h(|c| {
            c.zero(c.arg(0), 16);
            c.ret(1)
        }),
        "nvnSyncFinalize" | "nvnSyncSetDebugLabel" => h(|_| {}),
        // Wait(sync, timeout ns) -> ALREADY_SIGNALED 0, CONDITION_SATISFIED 1,
        // TIMEOUT_EXPIRED 2. A blocking wait happens once the kernel lock is
        // released.
        "nvnSyncWait" => h(|c| {
            let job = c.r64(c.arg(0) + 8);
            if super::cmd::oplog_now() {
                eprintln!("[op] wait for sync {:x}: job {job} (last {}, done {}), timeout {} from {:x}", c.arg(0), super::cmd::last_job(), super::cmd::done_job(), c.arg(1) as i64, c.cpu.x[30]);
            }
            if super::cmd::job_done(job) {
                c.ret(0);
            } else if c.arg(1) == 0 {
                c.ret(2);
            } else {
                if crate::env_flag!("SWRC_SYNCLOG") {
                    eprintln!(
                        "[sync] f{} wait job {job} (last queued {}, done {}) from {:x}",
                        super::presents(),
                        super::cmd::last_job(),
                        super::cmd::done_job(),
                        c.cpu.x[30]
                    );
                }
                super::cmd::wait_after_unlock_for(job, "wait: nvnSyncWait");
                c.ret(1);
            }
        }),
        "nvnQueueFenceSync" => h(|c| {
            c.w32(c.arg(1) + 4, 1);
            c.w64(c.arg(1) + 8, super::cmd::last_job());
            if super::cmd::oplog_now() {
                eprintln!("[op] fence sync {:x}: job {} from {:x}", c.arg(1), super::cmd::last_job(), c.cpu.x[30]);
            }
        }),
        "nvnQueueWaitSync" => h(|c| c.ret(1)),
        // ---- Queues
        // (Nothing is kept in a queue builder, so nothing is written.)
        "nvnQueueBuilderSetDefaults" => h(|_| {}),
        "nvnQueueBuilderGetQueueMemorySize" => h(|c| c.ret(0x1000)),
        n if n.starts_with("nvnQueueBuilderSet") => h(|_| {}),
        n if n.starts_with("nvnQueueBuilderGet") => h(|c| c.ret(0)),
        "nvnQueueInitialize" => h(|c| c.ret(1)),
        "nvnQueueFinish" => h(|_| super::cmd::wait_after_unlock_for(super::cmd::last_job(), "wait: nvnQueueFinish")),
        "nvnQueueFinalize" | "nvnQueueFlush" | "nvnQueueSetDebugLabel" => h(|_| {}),
        // GetError(queue, info) -> NVN_QUEUE_GET_ERROR_RESULT_GPU_NO_ERROR
        "nvnQueueGetError" => h(|c| c.ret(0)),
        // ---- Windows
        "nvnWindowBuilderSetDefaults" => h(|c| {
            let b = c.arg(0);
            c.zero(b, wb::LEN);
            c.w32(b + win::INTERVAL, 1);
        }),
        "nvnWindowBuilderSetDevice" => h(|c| c.w64(c.arg(0), c.arg(1))),
        "nvnWindowBuilderSetNativeWindow" => h(|c| c.w64(c.arg(0) + win::NATIVE, c.arg(1))),
        // SWRC_FORCE_INTERVAL replaces the interval the title sets (it then
        // reads it back too): an experiment for higher frame rates.
        "nvnWindowBuilderSetPresentInterval" => h(|c| c.w32(c.arg(0) + win::INTERVAL, forced_interval(c.arg(1) as u32))),
        // SetTextures(builder, count, NVNtexture *const *textures)
        "nvnWindowBuilderSetTextures" => h(|c| {
            let (b, n, list) = (c.arg(0), (c.arg(1) as u32).min(win::MAX_TEXTURES), c.arg(2));
            let active = c.r32(b + win::COUNT) & 0xFFFF_0000;
            c.w32(b + win::COUNT, n | active);
            c.w64(b + wb::LIST, list);
        }),
        "nvnWindowBuilderGetNumTextures" => h(|c| c.ret((c.r32(c.arg(0) + win::COUNT) & 0xFFFF) as u64)),
        // SetNumActiveTextures(builder, n) (newer SDKs): how many of the
        // textures the window cycles through at first. Kept in the count's
        // high half (the builder has no spare field); 0 means all.
        "nvnWindowBuilderSetNumActiveTextures" => h(|c| {
            let b = c.arg(0);
            let count = c.r32(b + win::COUNT) & 0xFFFF;
            c.w32(b + win::COUNT, count | (c.arg(1) as u32 & 0xFFFF) << 16);
        }),
        "nvnWindowBuilderGetNumActiveTextures" => h(|c| {
            let v = c.r32(c.arg(0) + win::COUNT);
            c.ret(if v >> 16 != 0 { v >> 16 } else { v & 0xFFFF } as u64)
        }),
        "nvnWindowInitialize" => h(|c| {
            let (w, b) = (c.arg(0), c.arg(1));
            c.zero(w, win::MAGIC as usize);
            c.copy(w, b, wb::LIST as usize);
            c.w32(w + win::MAGIC, 1);
            c.w32(w + win::NEXT, 0);
            let v = c.r32(b + win::COUNT);
            let n = (v & 0xFFFF).min(win::MAX_TEXTURES);
            // The builder's `NVNtexture *const *` list, kept as 8-byte entries.
            let list = c.r64(b + wb::LIST);
            super::copy_ptr_list(c, w + win::TEXTURES, list, n as u64);
            c.w32(w + win::COUNT, n);
            c.w32(w + win::ACTIVE, if v >> 16 != 0 { (v >> 16).min(n.max(1)) } else { n });
            c.ret(1);
        }),
        "nvnWindowFinalize" | "nvnWindowSetDebugLabel" => h(|c| c.w32(c.arg(0) + win::MAGIC, 0)),
        // AcquireTexture(window, sync, int *index) -> NVN_WINDOW_ACQUIRE_TEXTURE_RESULT_SUCCESS
        "nvnWindowAcquireTexture" => h(|c| {
            let (w, sync, out) = (c.arg(0), c.arg(1), c.arg(2));
            let n = c.r32(w + win::ACTIVE).max(1);
            let i = c.r32(w + win::NEXT) % n;
            c.w32(w + win::NEXT, (i + 1) % n);
            c.w32(out, i);
            if super::cmd::oplog_now() {
                eprintln!("[op] acquired texture {i} of {n}, sync {sync:x}, last job {}, done {}", super::cmd::last_job(), super::cmd::done_job());
            }
            if sync != 0 {
                c.w32(sync + 4, 1);
            }
            crate::latency::acquired();
            super::cmd::acquire_waits();
            c.ret(0);
        }),
        // QueueAcquireTexture(queue, window, int *index): the older form
        // (NVN 53, SDK 4: Mario Kart 8 Deluxe), with no sync to signal.
        "nvnQueueAcquireTexture" => h(|c| {
            let (w, out) = (c.arg(1), c.arg(2));
            let n = c.r32(w + win::ACTIVE).max(1);
            let i = c.r32(w + win::NEXT) % n;
            c.w32(w + win::NEXT, (i + 1) % n);
            c.w32(out, i);
            super::cmd::acquire_waits();
            c.ret(0);
        }),
        "nvnWindowSetPresentInterval" => h(|c| {
            crate::vk::subtrace::event(|| format!("title sets present interval {}", c.arg(1)));
            hold_thirty(c);
            c.w32(c.arg(0) + win::INTERVAL, forced_interval(c.arg(1) as u32))
        }),
        // (With a held interval, the title reads back what it asked for:
        // Echoes of Wisdom sets it only when its choice differs from this.)
        "nvnWindowGetPresentInterval" => h(|c| {
            let held = HELD_INTERVAL.load(std::sync::atomic::Ordering::Relaxed) != 0;
            let asked = TITLE_ASKED.load(std::sync::atomic::Ordering::Relaxed);
            c.ret(if held && asked != 0 { asked } else { c.r32(c.arg(0) + win::INTERVAL) } as u64)
        }),
        "nvnWindowSetCrop" => h(|c| {
            let w = c.arg(0);
            for i in 0..4 {
                c.w32(w + win::CROP + 4 * i, c.arg(1 + i as usize) as u32);
            }
        }),
        "nvnWindowGetCrop" => h(|c| {
            let (w, out) = (c.arg(0), c.arg(1));
            c.copy(out, w + win::CROP, 16);
        }),
        "nvnWindowSetNumActiveTextures" => h(|c| c.w32(c.arg(0) + win::ACTIVE, c.arg(1) as u32)),
        "nvnWindowGetNumActiveTextures" => h(|c| c.ret(c.r32(c.arg(0) + win::ACTIVE) as u64)),
        "nvnWindowGetNumTextures" => h(|c| c.ret(c.r32(c.arg(0) + win::COUNT) as u64)),
        _ => return None,
    })
}

static VIEW_OFFSETS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game (quirks.rs): nvnTextureGetViewOffset answers where a view's
/// level and layer start (Tears of the Kingdom); otherwise 0, as before.
pub fn set_view_offsets(on: bool) {
    VIEW_OFFSETS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The present interval to use instead of the title's (SWRC_FORCE_INTERVAL).
static HOLD_THIRTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Breath of the Wild (1.9.0): 20 fps only when the game is slow for a
/// while (quirks.rs). Its frame loop (sead GameFrameworkNx) times each frame
/// (framework + 0x250, ticks of 19.2 MHz) and after three frames in a row
/// over 1.9 refreshes goes from a present interval of 2 to 3, capped by the
/// highest interval it may pick (framework + 0x234, 3); its time step
/// follows the interval. One burst of new shaders or streamed textures
/// held it at 20 fps for a while, which on a Steam Deck is most of the
/// time spent turning the camera. The cap is kept at 2 unless most frames
/// of the last stretch were slow; then the game's own rule decides again
/// (it goes back to 2 by itself, and the cap returns to 2 once fewer than
/// half as many frames are slow). Read from Savage Wind Recomp's
/// `nvnWindowSetPresentInterval` (MIT).
pub fn set_hold_thirty(on: bool) {
    HOLD_THIRTY.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The frame loop's return address from setting the interval in 1.9.0
/// (main + 0x11267c4), and the words before it (ldr x8, [x19];
/// mov x0, x19; ldr x8, [x8, #0x130]; blr x8).
const FRAME_LOOP_LR: u64 = 0x912_c7c4;
const FRAME_LOOP_CODE: [u32; 4] = [0xf940_0268, 0xaa13_03e0, 0xf940_9908, 0xd63f_0100];

struct Hold {
    /// (when, slow) of the frames of the last stretch.
    frames: std::collections::VecDeque<(std::time::Instant, bool)>,
    /// The game's own highest interval (3).
    own_max: u32,
    open: bool,
    checked: Option<bool>,
    // Figures for the log: frames at 3, bursts kept at 30, times opened.
    at_three: u64,
    held: u64,
    opened: u64,
    run: u32,
    frames_seen: u64,
    last: Option<std::time::Instant>,
}

fn hold_thirty(c: &mut Call) {
    use std::sync::atomic::Ordering::Relaxed;
    if !HOLD_THIRTY.load(Relaxed) || c.cpu.x[30] != FRAME_LOOP_LR {
        return;
    }
    static S: std::sync::Mutex<Option<Hold>> = std::sync::Mutex::new(None);
    static SETTINGS: std::sync::OnceLock<(std::time::Duration, f64)> = std::sync::OnceLock::new();
    // SWRC_BOTW_HOLD30=<ms>: the stretch (default 1500); 0: the game's own
    // rule. SWRC_BOTW_HOLD30_SHARE=<percent> of its frames slow (default 70).
    let (span, share) = *SETTINGS.get_or_init(|| {
        let ms = crate::envs::var("SWRC_BOTW_HOLD30").and_then(|v| v.parse::<u64>().ok()).unwrap_or(1500);
        let share = crate::envs::var("SWRC_BOTW_HOLD30_SHARE").and_then(|v| v.parse::<f64>().ok()).unwrap_or(70.0);
        (std::time::Duration::from_millis(ms), (share / 100.0).clamp(0.05, 1.0))
    });
    if span.is_zero() {
        return;
    }
    let mut g = S.lock().unwrap();
    let s = g.get_or_insert_with(|| Hold {
        frames: Default::default(),
        own_max: 0,
        open: false,
        checked: None,
        at_three: 0,
        held: 0,
        opened: 0,
        run: 0,
        frames_seen: 0,
        last: None,
    });
    let ok = *s.checked.get_or_insert_with(|| {
        let ok = (0..4).all(|i| c.r32(FRAME_LOOP_LR - 16 + 4 * i) == FRAME_LOOP_CODE[i as usize]);
        if !ok {
            c.k.log_line("[hold30] not the frame loop of 1.9.0: the game's own rule for 20 fps".to_string());
        }
        ok
    });
    if !ok {
        return;
    }
    let fw = c.cpu.x[19];
    let game_ms = c.r64(fw + 0x250) as f64 / 19_200.0;
    let now = std::time::Instant::now();
    let interval = c.r32(fw + 0x270);
    // Slow for 30 fps by the game's own measure, or (at 30 fps) by the time
    // the frame took: with the CPU busy elsewhere its measure stayed under
    // 1.9 refreshes while frames took 50 ms (slow motion at 30 fps).
    let wall_ms = s.last.map_or(0.0, |t| now.duration_since(t).as_secs_f64() * 1000.0);
    s.last = Some(now);
    let slow = game_ms > 1.9 * 16.667 || (interval < 3 && wall_ms > 36.0);
    s.frames.push_back((now, slow));
    while s.frames.front().is_some_and(|(t, _)| now.duration_since(*t) > span) {
        s.frames.pop_front();
    }
    // A stretch, not a few frames around a pause (a load): at least one
    // frame per 100 ms of it.
    let full = s.frames.front().is_some_and(|(t, _)| now.duration_since(*t) * 10 >= span * 9)
        && s.frames.len() as u128 * 100 >= span.as_millis();
    let n = s.frames.len().max(1) as f64;
    let part = s.frames.iter().filter(|f| f.1).count() as f64 / n;
    if s.own_max == 0 {
        s.own_max = c.r32(fw + 0x234);
        c.k.log_line(format!(
            "[hold30] Breath of the Wild: 20 fps only after {} ms with {:.0}% of frames slow (its highest interval {})",
            span.as_millis(),
            share * 100.0,
            s.own_max
        ));
    }
    if s.own_max <= 2 {
        return;
    }
    let was = s.open;
    if !s.open && full && part >= share {
        s.open = true;
        s.opened += 1;
    } else if s.open && part < share / 2.0 {
        s.open = false;
    }
    // Three slow frames in a row the game would have gone to 20 fps for.
    s.run = if slow { s.run + 1 } else { 0 };
    if s.run == 3 && !s.open {
        s.held += 1;
    }
    if interval >= 3 {
        s.at_three += 1;
    }
    s.frames_seen += 1;
    let log = crate::env_flag!("SWRC_LOG_INTERVAL");
    if log && was != s.open {
        eprintln!(
            "[hold30] frame {}: {} ({:.0}% of the last {} frames slow, this one {game_ms:.1} ms)",
            super::cmd::PRESENTS.load(Relaxed),
            if s.open { "20 fps allowed" } else { "held at 30 fps" },
            part * 100.0,
            s.frames.len()
        );
    }
    if s.frames_seen.is_multiple_of(1800) {
        c.k.log_line(format!(
            "[hold30] {} frames: {} at 20 fps, {} slow bursts kept at 30, 20 fps allowed {} times",
            s.frames_seen, s.at_three, s.held, s.opened
        ));
    }
    c.w32(fw + 0x234, if s.open { s.own_max } else { 2 });
}

/// The present interval held for the whole session, whatever the title
/// asks (0: the title's own). Echoes of Wisdom (quirks.rs) switches between
/// 60 and 30 by itself, frame by frame; the player's rule is one rate per
/// session: 30, or 60 with its 60 fps setting.
static HELD_INTERVAL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The interval the title last asked for.
static TITLE_ASKED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub fn set_held_interval(interval: u32) {
    HELD_INTERVAL.store(interval, std::sync::atomic::Ordering::Relaxed);
}

fn forced_interval(asked: u32) -> u32 {
    crate::headroom::asked(asked);
    TITLE_ASKED.store(asked, std::sync::atomic::Ordering::Relaxed);
    // SWRC_LOG_INTERVAL: log each change of the interval the title asks for
    // (a title that switches between 2 and 3 runs at an uneven 20-30 fps).
    if crate::env_flag!("SWRC_LOG_INTERVAL") {
        static LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);
        if LAST.swap(asked, std::sync::atomic::Ordering::Relaxed) != asked {
            let frame = super::cmd::PRESENTS.load(std::sync::atomic::Ordering::Relaxed);
            eprintln!("[interval] frame {frame}: the title asks for {asked}");
        }
    }
    let held = HELD_INTERVAL.load(std::sync::atomic::Ordering::Relaxed);
    crate::envs::var("SWRC_FORCE_INTERVAL").and_then(|v| v.parse().ok()).unwrap_or(if held != 0 { held } else { asked })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::Cpu;
    use crate::kernel::Kernel;
    use crate::memory::{GuestMemory, perm, state};

    const AT: u64 = 0x1000_0000;

    fn kernel() -> Kernel {
        let mut mem = GuestMemory::new().unwrap();
        mem.map(AT, 0x10000, state::HEAP, perm::RW).unwrap();
        Kernel::new(mem)
    }

    fn call(k: &mut Kernel, name: &str, args: &[u64]) -> u64 {
        let mut cpu = Cpu::boxed();
        cpu.x[..args.len()].copy_from_slice(args);
        super::super::implemented(name).unwrap_or_else(|| panic!("{name}"))(&mut Call { k, cpu: &mut cpu, name });
        cpu.x[0]
    }

    /// Every builder proc, with nothing written past what NVN writes itself
    /// (titles have their own data right behind).
    #[test]
    fn builders_stay_within_their_size() {
        let mut k = kernel();
        let (b, list) = (AT + 0x1000, AT + 0x3000);
        let list_args = [b, 5, list, 3, 4, 5, 6];
        for (kind, len) in BUILDER_WRITES {
            k.mem.write(b, &[0xCC; 0x200]).unwrap();
            for set in [
                "Defaults", "Device", "Flags", "Storage", "Textures", "NativeWindow", "PresentInterval", "NumActiveTextures", "QueueMemory",
                "CommandMemorySize", "Target", "Size2D", "Size3D", "Levels", "Format", "Samples", "Swizzle", "DepthStencilMode", "Stride",
                "PackagedTextureData", "PackagedTextureLayout", "MinMagFilter", "WrapMode", "LodClamp", "LodBias", "LodSnap", "MaxAnisotropy",
                "Compare", "ReductionFilter", "BorderColor",
            ] {
                let name = format!("nvn{kind}BuilderSet{set}");
                if super::super::implemented(&name).is_some() {
                    call(&mut k, &name, &list_args);
                }
            }
            let past = k.mem.read_vec(b + len as u64, 0x200 - len).unwrap();
            assert!(past.iter().all(|v| *v == 0xCC), "{kind} builder written past 0x{len:x}");
        }
    }

    #[test]
    fn a_window_takes_its_textures_from_the_builders_list() {
        let mut k = kernel();
        let (b, w, list) = (AT + 0x1000, AT + 0x2000, AT + 0x3000);
        let textures = [0x100u64, 0x200, 0x300, 0x400, 0x500];
        for (i, t) in textures.iter().enumerate() {
            k.mem.write(list + 8 * i as u64, &t.to_le_bytes()).unwrap();
        }
        call(&mut k, "nvnWindowBuilderSetDefaults", &[b]);
        call(&mut k, "nvnWindowBuilderSetNativeWindow", &[b, 0x1234]);
        call(&mut k, "nvnWindowBuilderSetTextures", &[b, 5, list]);
        call(&mut k, "nvnWindowBuilderSetPresentInterval", &[b, 2]);
        call(&mut k, "nvnWindowBuilderSetNumActiveTextures", &[b, 3]);
        k.mem.write(w, &[0xCC; 0x180]).unwrap();
        assert_eq!(call(&mut k, "nvnWindowInitialize", &[w, b]), 1);
        assert_eq!(call(&mut k, "nvnWindowGetNumTextures", &[w]), 5);
        assert_eq!(call(&mut k, "nvnWindowGetNumActiveTextures", &[w]), 3);
        assert_eq!(call(&mut k, "nvnWindowGetPresentInterval", &[w]), 2);
        assert_eq!(k.mem.read_u64(w + win::NATIVE).unwrap(), 0x1234);
        for (i, t) in textures.iter().enumerate() {
            assert_eq!(k.mem.read_u64(w + win::TEXTURES + 8 * i as u64).unwrap(), *t);
        }
        for want in [0, 1, 2, 0] {
            assert_eq!(call(&mut k, "nvnWindowAcquireTexture", &[w, 0, AT]), 0);
            assert_eq!(k.mem.read_u32(AT).unwrap(), want);
        }
    }

    /// A 32-bit program's pointer arrays hold 4-byte entries; the runtime's
    /// copies keep 8-byte ones. (The `_in` forms take the program's
    /// bitness: the global flag stays off while tests run in parallel.)
    #[test]
    fn guest_pointers_are_4_bytes_in_a_32_bit_program() {
        let mut k = kernel();
        k.mem.write(AT, &[0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC]).unwrap();
        k.mem.write(AT + 12, &[0xEE; 16]).unwrap();
        let mut cpu = Cpu::boxed();
        let mut c = Call { k: &mut k, cpu: &mut cpu, name: "test" };
        use super::super::{copy_ptr_list_in, ptr_at_in, read_ptr_in};
        assert_eq!(read_ptr_in(false, &c, AT), 0x8877_6655_4433_2211);
        assert_eq!(ptr_at_in(false, &c, AT, 1), 0xEEEE_EEEE_CCBB_AA99);
        assert_eq!(read_ptr_in(true, &c, AT), 0x4433_2211);
        assert_eq!(ptr_at_in(true, &c, AT, 1), 0x8877_6655);
        assert_eq!(ptr_at_in(true, &c, AT, 2), 0xCCBB_AA99);
        let dst = AT + 0x100;
        copy_ptr_list_in(true, &mut c, dst, AT, 3);
        assert_eq!(c.k.mem.read_vec(dst, 24).unwrap(), [[0x11u8, 0x22, 0x33, 0x44, 0, 0, 0, 0], [0x55, 0x66, 0x77, 0x88, 0, 0, 0, 0], [0x99, 0xAA, 0xBB, 0xCC, 0, 0, 0, 0]].concat());
        copy_ptr_list_in(false, &mut c, dst, AT, 1);
        assert_eq!(c.k.mem.read_u64(dst).unwrap(), 0x8877_6655_4433_2211);
    }
}
