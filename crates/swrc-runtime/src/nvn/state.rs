//! NVN state objects: small value structs the title keeps (often on its
//! stack) and copies freely, so their fields are packed into exactly NVN's
//! sizes. Defaults follow NVN's (GL's) defaults.
//!
//! Layouts (bit ranges in the little-endian word):
//! - ColorState (4): blend enable per target 0-7, logic op 8-11, alpha test 12-15
//! - ChannelMaskState (4): 4 bits per target (r 1, g 2, b 4, a 8)
//! - BlendState (8): target 0-2, src rgb 3-9, dst rgb 10-16, src a 17-23,
//!   dst a 24-30, eq rgb 31-33, eq a 34-36, advanced mode 37-44, overlap
//!   45-46, premultiplied src 47, normalized dst 48
//! - DepthStencilState (8): depth test 0, depth write 1, depth func 2-5,
//!   stencil test 6, stencil func front 7-10 / back 11-14, ops front
//!   (fail, zfail, zpass) 15-26, ops back 27-38
//! - PolygonState (4): cull 0-1, front face 2, mode 3-4, offset enables 5-7
//! - VertexAttribState (4): format 0-7, offset 8-26, stream 27-31
//! - VertexStreamState (8): stride (u32), divisor (u32)
//! - MultisampleState (0x18): one byte each: enable, samples, alpha to
//!   coverage, its dither, raster samples, coverage modulation, coverage to
//!   colour enable and output, sample locations enable, grid enable

use crate::hle::{Call, Handler};
use std::sync::Arc;

fn h(f: impl Fn(&mut Call) + Send + Sync + 'static) -> Handler {
    Arc::new(f)
}

fn read(c: &Call, a: u64, size: u32) -> u64 {
    if size == 8 { c.r64(a) } else { c.r32(a) as u64 }
}
fn write(c: &mut Call, a: u64, size: u32, v: u64) {
    if size == 8 { c.w64(a, v) } else { c.w32(a, v as u32) }
}
fn get(c: &Call, a: u64, size: u32, lo: u32, w: u32) -> u64 {
    (read(c, a, size) >> lo) & ((1 << w) - 1)
}
fn set(c: &mut Call, a: u64, size: u32, lo: u32, w: u32, v: u64) {
    let m = ((1u64 << w) - 1) << lo;
    let old = read(c, a, size);
    write(c, a, size, (old & !m) | ((v << lo) & m));
}

/// A setter of one field from argument 1.
fn setter(size: u32, lo: u32, w: u32) -> Handler {
    h(move |c| set(c, c.arg(0), size, lo, w, c.arg(1)))
}
/// A getter of one field returned in X0.
fn getter(size: u32, lo: u32, w: u32) -> Handler {
    h(move |c| c.ret(get(c, c.arg(0), size, lo, w)))
}

// Depth-stencil faces: front 1, back 2, both 3.
fn faces(face: u64) -> (bool, bool) {
    (face & 1 != 0, face & 2 != 0)
}

pub fn handler(name: &str) -> Option<Handler> {
    Some(match name {
        // ---- ColorState
        "nvnColorStateSetDefaults" => h(|c| write(c, c.arg(0), 4, 3 << 8 | 8 << 12)),
        "nvnColorStateSetBlendEnable" => h(|c| {
            let i = (c.arg(1) as u32).min(7);
            set(c, c.arg(0), 4, i, 1, c.arg(2) & 1)
        }),
        "nvnColorStateGetBlendEnable" => h(|c| c.ret(get(c, c.arg(0), 4, (c.arg(1) as u32).min(7), 1))),
        "nvnColorStateSetLogicOp" => setter(4, 8, 4),
        "nvnColorStateGetLogicOp" => getter(4, 8, 4),
        "nvnColorStateSetAlphaTest" => setter(4, 12, 4),
        "nvnColorStateGetAlphaTest" => getter(4, 12, 4),
        // ---- ChannelMaskState
        "nvnChannelMaskStateSetDefaults" => h(|c| write(c, c.arg(0), 4, 0xFFFF_FFFF)),
        "nvnChannelMaskStateSetChannelMask" => h(|c| {
            let i = (c.arg(1) as u32).min(7);
            let v = (0..4).fold(0u64, |acc, k| acc | ((c.arg(2 + k) & 1) << k));
            set(c, c.arg(0), 4, 4 * i, 4, v)
        }),
        // GetChannelMask(state, index, NVNboolean *r, *g, *b, *a)
        "nvnChannelMaskStateGetChannelMask" => h(|c| {
            let i = (c.arg(1) as u32).min(7);
            let v = get(c, c.arg(0), 4, 4 * i, 4);
            for k in 0..4 {
                let p = c.arg(2 + k);
                if p != 0 {
                    let _ = c.k.mem.write(p, &[((v >> k) & 1) as u8]);
                }
            }
        }),
        // ---- BlendState
        "nvnBlendStateSetDefaults" => h(|c| write(c, c.arg(0), 8, 2 << 3 | 1 << 10 | 2 << 17 | 1 << 24 | 1 << 31 | 1 << 34)),
        "nvnBlendStateSetBlendTarget" => setter(8, 0, 3),
        "nvnBlendStateGetBlendTarget" => getter(8, 0, 3),
        "nvnBlendStateSetBlendFunc" => h(|c| {
            for (k, lo) in [3u32, 10, 17, 24].iter().enumerate() {
                set(c, c.arg(0), 8, *lo, 7, c.arg(1 + k));
            }
        }),
        "nvnBlendStateGetBlendFunc" => h(|c| {
            for (k, lo) in [3u32, 10, 17, 24].iter().enumerate() {
                let v = get(c, c.arg(0), 8, *lo, 7);
                let p = c.arg(1 + k);
                if p != 0 {
                    c.w32(p, v as u32);
                }
            }
        }),
        "nvnBlendStateSetBlendEquation" => h(|c| {
            set(c, c.arg(0), 8, 31, 3, c.arg(1));
            set(c, c.arg(0), 8, 34, 3, c.arg(2));
        }),
        "nvnBlendStateGetBlendEquation" => h(|c| {
            for (k, lo) in [31u32, 34].iter().enumerate() {
                let v = get(c, c.arg(0), 8, *lo, 3);
                let p = c.arg(1 + k);
                if p != 0 {
                    c.w32(p, v as u32);
                }
            }
        }),
        "nvnBlendStateSetAdvancedMode" => setter(8, 37, 8),
        "nvnBlendStateGetAdvancedMode" => getter(8, 37, 8),
        "nvnBlendStateSetAdvancedOverlap" => setter(8, 45, 2),
        "nvnBlendStateGetAdvancedOverlap" => getter(8, 45, 2),
        "nvnBlendStateSetAdvancedPremultipliedSrc" => setter(8, 47, 1),
        "nvnBlendStateGetAdvancedPremultipliedSrc" => getter(8, 47, 1),
        "nvnBlendStateSetAdvancedNormalizedDst" => setter(8, 48, 1),
        "nvnBlendStateGetAdvancedNormalizedDst" => getter(8, 48, 1),
        // ---- DepthStencilState
        "nvnDepthStencilStateSetDefaults" => h(|c| {
            let keep = 1u64;
            let mut v = 1 << 1 | 2 << 2 | 8 << 7 | 8 << 11;
            for lo in [15, 19, 23, 27, 31, 35] {
                v |= keep << lo;
            }
            write(c, c.arg(0), 8, v)
        }),
        "nvnDepthStencilStateSetDepthTestEnable" => setter(8, 0, 1),
        "nvnDepthStencilStateGetDepthTestEnable" => getter(8, 0, 1),
        "nvnDepthStencilStateSetDepthWriteEnable" => setter(8, 1, 1),
        "nvnDepthStencilStateGetDepthWriteEnable" => getter(8, 1, 1),
        "nvnDepthStencilStateSetDepthFunc" => setter(8, 2, 4),
        "nvnDepthStencilStateGetDepthFunc" => getter(8, 2, 4),
        "nvnDepthStencilStateSetStencilTestEnable" => setter(8, 6, 1),
        "nvnDepthStencilStateGetStencilTestEnable" => getter(8, 6, 1),
        // SetStencilFunc(state, face, func) / GetStencilFunc(state, face)
        "nvnDepthStencilStateSetStencilFunc" => h(|c| {
            let (front, back) = faces(c.arg(1));
            if front {
                set(c, c.arg(0), 8, 7, 4, c.arg(2));
            }
            if back {
                set(c, c.arg(0), 8, 11, 4, c.arg(2));
            }
        }),
        "nvnDepthStencilStateGetStencilFunc" => h(|c| {
            let lo = if c.arg(1) == 2 { 11 } else { 7 };
            c.ret(get(c, c.arg(0), 8, lo, 4))
        }),
        // SetStencilOp(state, face, fail, depth fail, depth pass) / GetStencilOp(state, face, *fail, *zfail, *zpass)
        "nvnDepthStencilStateSetStencilOp" => h(|c| {
            let (front, back) = faces(c.arg(1));
            for (on, base) in [(front, 15u32), (back, 27)] {
                if on {
                    for k in 0..3 {
                        set(c, c.arg(0), 8, base + 4 * k, 4, c.arg(2 + k as usize));
                    }
                }
            }
        }),
        "nvnDepthStencilStateGetStencilOp" => h(|c| {
            let base = if c.arg(1) == 2 { 27 } else { 15 };
            for k in 0..3 {
                let v = get(c, c.arg(0), 8, base + 4 * k, 4);
                let p = c.arg(2 + k as usize);
                if p != 0 {
                    c.w32(p, v as u32);
                }
            }
        }),
        // ---- PolygonState
        "nvnPolygonStateSetDefaults" => h(|c| write(c, c.arg(0), 4, 1 << 2 | 2 << 3)),
        "nvnPolygonStateSetCullFace" => setter(4, 0, 2),
        "nvnPolygonStateGetCullFace" => getter(4, 0, 2),
        "nvnPolygonStateSetFrontFace" => setter(4, 2, 1),
        "nvnPolygonStateGetFrontFace" => getter(4, 2, 1),
        "nvnPolygonStateSetPolygonMode" => setter(4, 3, 2),
        "nvnPolygonStateGetPolygonMode" => getter(4, 3, 2),
        "nvnPolygonStateSetPolygonOffsetEnables" => setter(4, 5, 3),
        "nvnPolygonStateGetPolygonOffsetEnables" => getter(4, 5, 3),
        // ---- VertexAttribState
        "nvnVertexAttribStateSetDefaults" => h(|c| write(c, c.arg(0), 4, 0)),
        // SetFormat(state, format, ptrdiff_t offset)
        "nvnVertexAttribStateSetFormat" => h(|c| {
            set(c, c.arg(0), 4, 0, 8, c.arg(1));
            set(c, c.arg(0), 4, 8, 19, c.arg(2));
        }),
        // GetFormat(state, NVNformat *format, ptrdiff_t *offset)
        "nvnVertexAttribStateGetFormat" => h(|c| {
            let (f, o) = (get(c, c.arg(0), 4, 0, 8), get(c, c.arg(0), 4, 8, 19));
            if c.arg(1) != 0 {
                c.w32(c.arg(1), f as u32);
            }
            if c.arg(2) != 0 {
                c.w64(c.arg(2), o);
            }
        }),
        "nvnVertexAttribStateSetStreamIndex" => setter(4, 27, 5),
        "nvnVertexAttribStateGetStreamIndex" => getter(4, 27, 5),
        // ---- VertexStreamState
        "nvnVertexStreamStateSetDefaults" => h(|c| c.w64(c.arg(0), 0)),
        "nvnVertexStreamStateSetStride" => h(|c| c.w32(c.arg(0), c.arg(1) as u32)),
        "nvnVertexStreamStateGetStride" => h(|c| c.ret(c.r32(c.arg(0)) as u64)),
        "nvnVertexStreamStateSetDivisor" => h(|c| c.w32(c.arg(0) + 4, c.arg(1) as u32)),
        "nvnVertexStreamStateGetDivisor" => h(|c| c.ret(c.r32(c.arg(0) + 4) as u64)),
        // ---- MultisampleState (one byte per field)
        "nvnMultisampleStateSetDefaults" => h(|c| {
            c.zero(c.arg(0), 0x18);
            let _ = c.k.mem.write(c.arg(0), &[1]);
        }),
        n if n.starts_with("nvnMultisampleState") => {
            const FIELDS: [&str; 10] = [
                "MultisampleEnable",
                "Samples",
                "AlphaToCoverageEnable",
                "AlphaToCoverageDither",
                "RasterSamples",
                "CoverageModulationMode",
                "CoverageToColorEnable",
                "CoverageToColorOutput",
                "SampleLocationsEnable",
                "SampleLocationsGridEnable",
            ];
            let rest = &n["nvnMultisampleState".len()..];
            if let Some(f) = rest.strip_prefix("Set") {
                match FIELDS.iter().position(|x| *x == f) {
                    Some(i) => h(move |c| {
                        let _ = c.k.mem.write(c.arg(0) + i as u64, &[c.arg(1) as u8]);
                    }),
                    // SetSampleLocations: programmable sample positions are not modelled.
                    None => h(|_| {}),
                }
            } else {
                let i = FIELDS.iter().position(|x| Some(*x) == rest.strip_prefix("Get"))?;
                h(move |c| {
                    let v = c.k.mem.read_vec(c.arg(0) + i as u64, 1).map(|b| b[0]).unwrap_or(0);
                    c.ret(v as u64)
                })
            }
        }
        _ => return None,
    })
}
