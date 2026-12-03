//! Software draw path: vertex fetch, the vertex shader, primitive assembly,
//! clipping, the viewport transform, rasterisation, the fragment shader and
//! render-target writes, all on the CPU.
//!
//! Supported for now: triangle lists, strips, fans, quads and polygons;
//! vertex-array and indexed draws; face culling; colour write masks; any
//! render-target format `pack_color` knows. Not yet: depth/stencil, blending,
//! textures, instancing, tessellation and geometry stages. What a draw needs
//! but this path ignores is listed in the report, so traces show it.

use crate::gpu::{channel_byte_mask, method3d as m, pack_color};
use crate::memory::GuestMemory;
use crate::shader::{self, ShaderEnv, ShaderError};

/// Constant-buffer bindings per shader stage group (5 groups x 18 slots).
pub const CB_GROUPS: usize = 5;
pub const CB_SLOTS: usize = 18;
pub type CbBindings = [[Option<(u64, u32)>; CB_SLOTS]; CB_GROUPS];

#[derive(Default, Debug)]
pub struct Report {
    pub triangles: u64,
    pub pixels: u64,
    /// Things the draw used that this path does not handle (deduplicated by the caller).
    pub notes: Vec<String>,
}

pub struct Draw<'a> {
    pub regs: &'a [u32],
    pub translate: &'a dyn Fn(u64) -> Option<u64>,
    pub cbufs: &'a CbBindings,
    pub indexed: bool,
}

const ATTR_WORDS: usize = 0x400 / 4;
type Attrs = [u32; ATTR_WORDS];

#[derive(Clone)]
struct Vertex {
    out: Box<Attrs>,
}
impl Vertex {
    fn pos(&self) -> [f32; 4] {
        std::array::from_fn(|i| f32::from_bits(self.out[0x70 / 4 + i]))
    }
}

/// A vertex after the viewport transform.
struct Screen {
    x: f32,
    y: f32,
    z: f32,
    inv_w: f32,
}

struct Program {
    header: Vec<u8>,
    code: Vec<u64>,
}

struct Target {
    cpu: u64,
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    format: u32,
    bpp: usize,
    linear: bool,
    pitch: u64,
    row_gobs: u64,
    block_gobs: u64,
    byte_mask: Vec<u8>,
}

impl Target {
    fn offset(&self, x: u32, y: u32) -> usize {
        let (xb, y) = (x as u64 * self.bpp as u64, y as u64);
        if self.linear {
            return (y * self.pitch + xb) as usize;
        }
        let rows = 8 * self.block_gobs;
        let base = ((y / rows) * self.row_gobs + xb / 64) * 512 * self.block_gobs + ((y % rows) / 8) * 512;
        let (x, yy) = (xb % 64, y % 8);
        (base + (x / 32) * 256 + (yy / 2) * 64 + ((x % 32) / 16) * 32 + (yy % 2) * 16 + x % 16) as usize
    }
    fn write(&mut self, x: u32, y: u32, color: [f32; 4]) {
        let Some((px, _)) = pack_color(self.format, color) else { return };
        let o = self.offset(x, y);
        if let Some(dst) = self.bytes.get_mut(o..o + self.bpp) {
            for i in 0..self.bpp {
                dst[i] = (dst[i] & !self.byte_mask[i]) | (px[i] & self.byte_mask[i]);
            }
        }
    }
}

fn f(regs: &[u32], i: u32) -> f32 {
    f32::from_bits(regs[i as usize])
}
fn addr(regs: &[u32], upper: u32) -> u64 {
    ((regs[upper as usize] as u64 & 0xFF) << 32) | regs[upper as usize + 1] as u64
}

fn read_bytes(mem: &GuestMemory, translate: &dyn Fn(u64) -> Option<u64>, va: u64, len: usize) -> Option<Vec<u8>> {
    mem.read_vec(translate(va)?, len).ok()
}

fn read_program(mem: &GuestMemory, translate: &dyn Fn(u64) -> Option<u64>, va: u64) -> Option<Program> {
    // Programs carry no length; read as much as is mapped, up to 64 KiB.
    let bytes = [0x10000, 0x4000, 0x1000, 0x460].iter().find_map(|&n| read_bytes(mem, translate, va, n))?;
    let code = bytes[0x50..].as_chunks::<8>().0.iter().map(|c| u64::from_le_bytes(*c)).collect();
    Some(Program {
        header: bytes[..0x50].to_vec(),
        code,
    })
}

struct VsEnv<'a> {
    inputs: &'a Attrs,
    outputs: Box<Attrs>,
    cb: &'a [Vec<u8>],
}

fn cb_read(cb: &[Vec<u8>], index: u32, offset: u32) -> u32 {
    let o = offset as usize;
    cb.get(index as usize)
        .and_then(|b| b.get(o..o + 4))
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .unwrap_or(0)
}

impl ShaderEnv for VsEnv<'_> {
    fn cbuf(&mut self, index: u32, offset: u32) -> u32 {
        cb_read(self.cb, index, offset)
    }
    fn attr_in(&mut self, addr: u32) -> u32 {
        self.inputs.get(addr as usize / 4).copied().unwrap_or(0)
    }
    fn attr_out(&mut self, addr: u32, value: u32) {
        if let Some(w) = self.outputs.get_mut(addr as usize / 4) {
            *w = value;
        }
    }
    fn ipa(&mut self, _addr: u32, _mode: u32) -> f32 {
        0.0
    }
}

struct FsEnv<'a> {
    verts: [&'a Attrs; 3],
    /// Barycentric weights and the weights divided by w (perspective-correct numerators).
    l: [f32; 3],
    lw: [f32; 3],
    frag: [f32; 4],
    cb: &'a [Vec<u8>],
}

impl ShaderEnv for FsEnv<'_> {
    fn cbuf(&mut self, index: u32, offset: u32) -> u32 {
        cb_read(self.cb, index, offset)
    }
    fn attr_in(&mut self, addr: u32) -> u32 {
        // ALD in a fragment shader: fragment coordinates, else the interpolated value.
        self.ipa(addr, 0).to_bits()
    }
    fn attr_out(&mut self, _addr: u32, _value: u32) {}
    fn ipa(&mut self, addr: u32, mode: u32) -> f32 {
        // Position: window x/y (pixel centre), depth, and 1/w.
        if (0x70..0x80).contains(&addr) {
            return self.frag[(addr as usize - 0x70) / 4];
        }
        let i = addr as usize / 4;
        let a = |v: usize| self.verts[v].get(i).map(|w| f32::from_bits(*w)).unwrap_or(0.0);
        match mode {
            // Multiply: the shader multiplies by w, so return the sum of a/w.
            1 => (0..3).map(|v| self.lw[v] * a(v)).sum(),
            // Constant (flat): the provoking (first) vertex.
            2 => a(0),
            _ => (0..3).map(|v| self.l[v] * a(v)).sum(),
        }
    }
}

fn half_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((h >> 10) & 0x1F) as i32;
    let man = (h & 0x3FF) as f32;
    match exp {
        0 => sign * man * 2f32.powi(-24),
        31 => {
            if man == 0.0 {
                sign * f32::INFINITY
            } else {
                f32::NAN
            }
        }
        _ => sign * (1.0 + man / 1024.0) * 2f32.powi(exp - 15),
    }
}

/// Decodes one vertex attribute from its VERTEX_ATTRIB register and raw data.
/// Returns four words (float bits, or integer bits for integer types).
fn decode_attrib(reg: u32, raw: &[u8]) -> Option<[u32; 4]> {
    let size = (reg >> 21) & 0x3F;
    let ty = (reg >> 27) & 7;
    let widths: &[u32] = match size {
        0x01 => &[32, 32, 32, 32],
        0x02 => &[32, 32, 32],
        0x03 => &[16, 16, 16, 16],
        0x04 => &[32, 32],
        0x05 => &[16, 16, 16],
        0x0A => &[8, 8, 8, 8],
        0x0F => &[16, 16],
        0x12 => &[32],
        0x13 => &[8, 8, 8],
        0x18 => &[8, 8],
        0x1B => &[16],
        0x1D => &[8],
        0x30 => &[10, 10, 10, 2],
        _ => return None,
    };
    let integer = ty == 3 || ty == 4;
    let one = if integer { 1 } else { 1.0f32.to_bits() };
    let mut out = [0, 0, 0, one];
    let mut bits = 0u128;
    for (i, b) in raw.iter().take(16).enumerate() {
        bits |= (*b as u128) << (8 * i);
    }
    let mut at = 0;
    for (c, &w) in widths.iter().enumerate() {
        let v = ((bits >> at) as u64) & ((1u64 << w) - 1);
        at += w;
        let sv = ((v << (64 - w)) as i64) >> (64 - w);
        out[c] = match ty {
            1 => (sv as f32 / ((1u64 << (w - 1)) - 1) as f32).max(-1.0).to_bits(),
            2 => (v as f32 / ((1u64 << w) - 1) as f32).to_bits(),
            3 => sv as u32,
            4 => v as u32,
            5 => (v as f32).to_bits(),
            6 => (sv as f32).to_bits(),
            7 => match w {
                32 => v as u32,
                16 => half_to_f32(v as u16).to_bits(),
                _ => return None,
            },
            _ => return None,
        };
    }
    if reg >> 31 == 1 {
        out.swap(0, 2);
    }
    Some(out)
}

/// Clips a polygon to w >= epsilon (in front of the eye), interpolating every output.
fn clip_near(poly: Vec<Vertex>) -> Vec<Vertex> {
    const EPS: f32 = 1e-6;
    if poly.iter().all(|v| v.pos()[3] >= EPS) {
        return poly;
    }
    let mut out = Vec::new();
    for i in 0..poly.len() {
        let (a, b) = (&poly[i], &poly[(i + 1) % poly.len()]);
        let (wa, wb) = (a.pos()[3], b.pos()[3]);
        if wa >= EPS {
            out.push(a.clone());
        }
        if (wa >= EPS) != (wb >= EPS) {
            let t = (EPS - wa) / (wb - wa);
            let mut v = a.clone();
            for k in 0..ATTR_WORDS {
                let (x, y) = (f32::from_bits(a.out[k]), f32::from_bits(b.out[k]));
                v.out[k] = (x + (y - x) * t).to_bits();
            }
            out.push(v);
        }
    }
    out
}

pub fn draw(mem: &mut GuestMemory, d: &Draw) -> Report {
    let mut rep = Report::default();
    let regs = d.regs;
    let r = |i: u32| regs[i as usize];
    let note = |rep: &mut Report, s: &str| rep.notes.push(s.to_string());

    // Shader stages: 1 = vertex (B), 5 = fragment.
    let region = addr(regs, m::PROGRAM_REGION_A);
    let stage = |s: u32| {
        let base = m::PIPELINE + s * 16;
        // Constant-buffer bind groups follow the stage: vertex 0, tessellation 1-2, geometry 3, fragment 4.
        (r(base) & 1 == 1).then(|| (region + r(base + 1) as u64, s.saturating_sub(1) as usize))
    };
    if stage(0).is_some() {
        note(&mut rep, "vertex stage A (dual vertex programs) is not supported");
        return rep;
    }
    if (2..=4).any(|s| stage(s).is_some()) {
        note(&mut rep, "tessellation and geometry stages are not supported");
    }
    let Some((vs_va, vs_group)) = stage(1) else {
        note(&mut rep, "draw without a vertex shader");
        return rep;
    };
    let Some(vs) = read_program(mem, d.translate, vs_va) else {
        note(&mut rep, "vertex program is not mapped");
        return rep;
    };
    let fs = match stage(5) {
        Some((va, group)) => match read_program(mem, d.translate, va) {
            Some(p) => Some((p, group)),
            None => {
                note(&mut rep, "fragment program is not mapped");
                return rep;
            }
        },
        None => None,
    };
    if r(m::DEPTH_TEST_ENABLE) & 1 == 1 {
        note(&mut rep, "depth test is ignored");
    }

    // Constant buffers bound to a stage group, read once per draw.
    let load_cbs = |group: usize| -> Vec<Vec<u8>> {
        d.cbufs[group]
            .iter()
            .map(|b| match b {
                Some((va, size)) => read_bytes(mem, d.translate, *va, (*size as usize).min(0x10000)).unwrap_or_default(),
                None => Vec::new(),
            })
            .collect()
    };
    let vs_cb = load_cbs(vs_group);
    let fs_cb = fs.as_ref().map(|(_, g)| load_cbs(*g)).unwrap_or_default();

    // Vertex indices.
    let indices: Vec<u32> = if d.indexed {
        let (first, count) = (r(m::INDEX_BUFFER_FIRST), r(m::INDEX_BUFFER_COUNT));
        let size = 1usize << r(m::INDEX_BUFFER_FORMAT).min(2);
        let va = addr(regs, m::INDEX_BUFFER_ADDRESS) + first as u64 * size as u64;
        let Some(bytes) = read_bytes(mem, d.translate, va, count as usize * size) else {
            note(&mut rep, "index buffer is not mapped");
            return rep;
        };
        bytes
            .chunks_exact(size)
            .map(|c| match size {
                1 => c[0] as u32,
                2 => u16::from_le_bytes([c[0], c[1]]) as u32,
                _ => u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
            })
            .collect()
    } else {
        let first = r(m::VERTEX_ARRAY_START);
        (first..first + r(m::VERTEX_ARRAY_COUNT)).collect()
    };

    // Vertex processing (cached per index).
    let mut cache: std::collections::HashMap<u32, Vertex> = Default::default();
    let mut verts = Vec::with_capacity(indices.len());
    for &index in &indices {
        if let Some(v) = cache.get(&index) {
            verts.push(v.clone());
            continue;
        }
        let mut inputs: Box<Attrs> = Box::new([0; ATTR_WORDS]);
        for i in 0..32u32 {
            let reg = r(m::VERTEX_ATTRIB + i);
            let base = (0x80 / 4 + i * 4) as usize;
            let def = [0, 0, 0, 1.0f32.to_bits()];
            let value = if reg & (1 << 6) != 0 || reg == 0 {
                def
            } else {
                let stream = reg & 0x1F;
                let sfmt = r(m::VERTEX_STREAM + stream * 4);
                let stride = (sfmt & 0xFFF) as u64;
                let va = addr(regs, m::VERTEX_STREAM + stream * 4 + 1) + index as u64 * stride + ((reg >> 7) & 0x3FFF) as u64;
                match read_bytes(mem, d.translate, va, 16).or_else(|| read_bytes(mem, d.translate, va, 4)) {
                    Some(raw) if sfmt & (1 << 12) != 0 => decode_attrib(reg, &raw).unwrap_or(def),
                    _ => def,
                }
            };
            inputs[base..base + 4].copy_from_slice(&value);
        }
        inputs[0x2FC / 4] = index;
        let mut env = VsEnv {
            inputs: &inputs,
            outputs: Box::new([0; ATTR_WORDS]),
            cb: &vs_cb,
        };
        // Unwritten position defaults to (0, 0, 0, 1).
        env.outputs[0x7C / 4] = 1.0f32.to_bits();
        if let Err(e) = shader::run(&vs.code, &mut env) {
            note(&mut rep, &describe("vertex", e));
            return rep;
        }
        let v = Vertex { out: env.outputs };
        cache.insert(index, v.clone());
        verts.push(v);
    }

    // Primitive assembly into triangles.
    let mut tris: Vec<[usize; 3]> = Vec::new();
    let n = verts.len();
    match r(m::BEGIN) & 0xFFFF {
        4 => tris.extend((0..n / 3).map(|i| [3 * i, 3 * i + 1, 3 * i + 2])),
        5 => tris.extend((0..n.saturating_sub(2)).map(|i| if i % 2 == 0 { [i, i + 1, i + 2] } else { [i + 1, i, i + 2] })),
        6 | 9 => tris.extend((1..n.saturating_sub(1)).map(|i| [0, i, i + 1])),
        7 => {
            for q in 0..n / 4 {
                tris.push([4 * q, 4 * q + 1, 4 * q + 2]);
                tris.push([4 * q, 4 * q + 2, 4 * q + 3]);
            }
        }
        other => {
            note(&mut rep, &format!("primitive topology {other} is not supported"));
            return rep;
        }
    }
    let Some((fs, _)) = fs else { return rep };

    // Render targets written by the fragment shader.
    let sel = r(m::CT_SELECT);
    let masks = shader::ps_output_masks(&fs.header);
    let mut targets: Vec<(usize, Target)> = Vec::new();
    for j in 0..(sel & 0xF).min(8) {
        let rt = (sel >> (4 + 3 * j)) & 7;
        let base = m::RT_BASE + rt * 0x10;
        let (width, height, format, tile) = (r(base + 2), r(base + 3), r(base + 4), r(base + 5));
        let Some((_, bpp)) = pack_color(format, [0.0; 4]) else {
            if format != 0 {
                note(&mut rep, &format!("render-target format 0x{format:X} is not supported for draws"));
            }
            continue;
        };
        let linear = tile & 0x1000 != 0;
        let block_gobs = 1u64 << ((tile >> 4) & 0xF).min(5);
        let row_gobs = (width as u64 * bpp as u64).div_ceil(64);
        let (pixels_wide, size) = if linear {
            (width / bpp as u32, width as u64 * height as u64)
        } else {
            (width, row_gobs * 512 * block_gobs * (height as u64).div_ceil(8 * block_gobs))
        };
        let write = r(m::CT_WRITE + rt);
        let mask = (0..4).fold(0, |acc, c| acc | (((write >> (4 * c)) & 1) << c));
        if r(m::BLEND_ENABLE + rt) & 1 == 1 {
            note(&mut rep, "blending is ignored");
        }
        let va = addr(regs, base);
        let Some(cpu) = (d.translate)(va) else { continue };
        let Ok(bytes) = mem.read_vec(cpu, size as usize) else { continue };
        targets.push((
            j as usize,
            Target {
                cpu,
                bytes,
                width: pixels_wide,
                height,
                format,
                bpp,
                linear,
                pitch: width as u64,
                row_gobs,
                block_gobs,
                byte_mask: channel_byte_mask(format, mask, bpp),
            },
        ));
    }
    let Some((_, first)) = targets.first() else {
        note(&mut rep, "draw without a supported render target");
        return rep;
    };
    let (rt_w, rt_h) = (first.width, first.height);

    // Viewport 0, window origin, scissor 0, culling.
    let vp = m::VIEWPORT_TRANSFORM;
    let (sx, sy, sz, ox, oy, oz) = (f(regs, vp), f(regs, vp + 1), f(regs, vp + 2), f(regs, vp + 3), f(regs, vp + 4), f(regs, vp + 5));
    let lower_left = r(m::WINDOW_ORIGIN) & 1 == 1;
    let to_screen = |v: &Vertex| {
        let [x, y, z, w] = v.pos();
        let inv_w = 1.0 / w;
        let y = (y * inv_w) * sy + oy;
        Screen {
            x: (x * inv_w) * sx + ox,
            y: if lower_left { rt_h as f32 - y } else { y },
            z: (z * inv_w) * sz + oz,
            inv_w,
        }
    };
    let (mut x0, mut y0, mut x1, mut y1) = (0i64, 0i64, rt_w as i64, rt_h as i64);
    if r(m::SCISSOR) & 1 == 1 {
        let (h, v) = (r(m::SCISSOR + 1), r(m::SCISSOR + 2));
        x0 = x0.max((h & 0xFFFF) as i64);
        x1 = x1.min((h >> 16) as i64);
        y0 = y0.max((v & 0xFFFF) as i64);
        y1 = y1.min((v >> 16) as i64);
    }
    let cull = r(m::CULL_ENABLE) & 1 == 1;
    let front_ccw = r(m::FRONT_FACE) == 0x901;
    let cull_face = r(m::CULL_FACE);

    for tri in tris {
        let poly = clip_near(tri.iter().map(|&i| verts[i].clone()).collect());
        for k in 1..poly.len().saturating_sub(1) {
            let pv = [&poly[0], &poly[k], &poly[k + 1]];
            let s = pv.map(to_screen);
            let edge = |a: &Screen, b: &Screen, px: f32, py: f32| (b.x - a.x) * (py - a.y) - (b.y - a.y) * (px - a.x);
            let area = edge(&s[0], &s[1], s[2].x, s[2].y);
            if area == 0.0 || !area.is_finite() {
                continue;
            }
            // Framebuffer y points down: a negative area is counter-clockwise on screen.
            let front = (area < 0.0) == front_ccw;
            if cull && (cull_face == 0x408 || (cull_face == 0x404) == front) {
                continue;
            }
            rep.triangles += 1;
            // Order the vertices so the edge functions are positive inside.
            let order = if area > 0.0 { [0, 1, 2] } else { [0, 2, 1] };
            let (a, b, c) = (&s[order[0]], &s[order[1]], &s[order[2]]);
            let area = area.abs();
            // Top-left fill rule (y down): include an edge's own pixels only on top or left edges.
            let top_left = |p: &Screen, q: &Screen| {
                let (dx, dy) = (q.x - p.x, q.y - p.y);
                (dy == 0.0 && dx < 0.0) || dy > 0.0
            };
            let tl = [top_left(b, c), top_left(c, a), top_left(a, b)];
            let bx0 = (a.x.min(b.x).min(c.x).floor() as i64).max(x0);
            let bx1 = (a.x.max(b.x).max(c.x).ceil() as i64).min(x1);
            let by0 = (a.y.min(b.y).min(c.y).floor() as i64).max(y0);
            let by1 = (a.y.max(b.y).max(c.y).ceil() as i64).min(y1);
            let attrs: [&Attrs; 3] = [&pv[order[0]].out, &pv[order[1]].out, &pv[order[2]].out];
            for py in by0..by1 {
                for px in bx0..bx1 {
                    let (cx, cy) = (px as f32 + 0.5, py as f32 + 0.5);
                    let w = [edge(b, c, cx, cy), edge(c, a, cx, cy), edge(a, b, cx, cy)];
                    if (0..3).any(|i| w[i] < 0.0 || (w[i] == 0.0 && !tl[i])) {
                        continue;
                    }
                    let l = w.map(|v| v / area);
                    let inv_w = l[0] * a.inv_w + l[1] * b.inv_w + l[2] * c.inv_w;
                    let mut env = FsEnv {
                        verts: attrs,
                        l,
                        lw: [l[0] * a.inv_w, l[1] * b.inv_w, l[2] * c.inv_w],
                        frag: [cx, cy, l[0] * a.z + l[1] * b.z + l[2] * c.z, inv_w],
                        cb: &fs_cb,
                    };
                    let x = match shader::run(&fs.code, &mut env) {
                        Ok(x) => x,
                        Err(e) => {
                            note(&mut rep, &describe("fragment", e));
                            return finish(mem, targets, rep);
                        }
                    };
                    if x.killed {
                        continue;
                    }
                    rep.pixels += 1;
                    // Outputs: each enabled component of each target takes the next register.
                    let mut reg = 0usize;
                    for (j, mask) in masks.iter().enumerate() {
                        let mut color = [0.0f32; 4];
                        for (c, out) in color.iter_mut().enumerate() {
                            if mask & (1 << c) != 0 {
                                *out = f32::from_bits(x.regs[reg]);
                                reg += 1;
                            }
                        }
                        if *mask != 0
                            && let Some((_, t)) = targets.iter_mut().find(|(k, _)| *k == j)
                            && (px as u32) < t.width
                            && (py as u32) < t.height
                        {
                            t.write(px as u32, py as u32, color);
                        }
                    }
                }
            }
        }
    }
    finish(mem, targets, rep)
}

fn finish(mem: &mut GuestMemory, targets: Vec<(usize, Target)>, rep: Report) -> Report {
    for (_, t) in targets {
        let _ = mem.write(t.cpu, &t.bytes);
    }
    rep
}

fn describe(stage: &str, e: ShaderError) -> String {
    match e {
        ShaderError::Unsupported(op, w) => format!("{stage} shader: instruction {op:04x} ({w:016x}) is not supported"),
        ShaderError::BadControlFlow => format!("{stage} shader: control flow left the program"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_vertex_attributes() {
        // RGBA8 unorm (size 0x0A, type 2).
        let reg = (0x0A << 21) | (2 << 27);
        let v = decode_attrib(reg, &[255, 0, 51, 255]).unwrap().map(f32::from_bits);
        assert_eq!(v, [1.0, 0.0, 0.2, 1.0]);
        // RG32 float leaves z = 0, w = 1.
        let reg = (0x04 << 21) | (7 << 27);
        let raw: Vec<u8> = [0.5f32, -2.0].iter().flat_map(|f| f.to_le_bytes()).collect();
        assert_eq!(decode_attrib(reg, &raw).unwrap().map(f32::from_bits), [0.5, -2.0, 0.0, 1.0]);
        // RGBA16 snorm with the BGRA swap.
        let reg = (0x03 << 21) | (1 << 27) | (1 << 31);
        let raw: Vec<u8> = [32767i16, 0, -32767, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(decode_attrib(reg, &raw).unwrap().map(f32::from_bits), [-1.0, 0.0, 1.0, 0.0]);
    }

    #[test]
    fn block_linear_addressing_matches_the_gob_layout() {
        let t = Target {
            cpu: 0,
            bytes: vec![],
            width: 64,
            height: 32,
            format: 0xD5,
            bpp: 4,
            linear: false,
            pitch: 0,
            row_gobs: 4,
            block_gobs: 2,
            byte_mask: vec![],
        };
        assert_eq!(t.offset(0, 0), 0);
        assert_eq!(t.offset(0, 1), 16); // second row of a 16x2 sector
        assert_eq!(t.offset(4, 0), 32); // next sector across
        assert_eq!(t.offset(8, 0), 256);
        assert_eq!(t.offset(0, 8), 512); // next GOB down in the same block
        assert_eq!(t.offset(16, 0), 1024); // next block across (2 GOBs per block)
        assert_eq!(t.offset(0, 16), 4 * 1024); // next block row
    }
}
