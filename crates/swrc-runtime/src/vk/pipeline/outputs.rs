//! Vertex shader outputs the fragment shader reads and the vertex shader
//! never writes.
//!
//! The translator works on one stage at a time, so a vertex shader only
//! declares the outputs it writes. On the console a fragment shader input
//! with no vertex shader output behind it reads (0, 0, 0, 1); in Vulkan it is
//! undefined (Legends Z-A's Fire Punch multiplies its flame mask by such a
//! `w`: a solid orange cone on a Steam Deck, a player's analysis: GitHub issue
//! #4). When a pipeline is made from the two, the vertex shader gets those
//! outputs as constants: (0, 0, 0, 1) cut to the input's size.
//!
//! Only plain inputs (a scalar or vector of 32-bit floats or integers, one
//! location, no Component decoration) are added; a vertex shader whose
//! outputs are arrays or blocks with locations is left as it is.

use std::collections::HashMap;

const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_POINTER: u32 = 32;
const OP_CONSTANT: u32 = 43;
const OP_CONSTANT_COMPOSITE: u32 = 44;
const OP_FUNCTION: u32 = 54;
const OP_VARIABLE: u32 = 59;
const OP_STORE: u32 = 62;
const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;
const OP_LABEL: u32 = 248;
const OP_LINE: u32 = 8;
const OP_NO_LINE: u32 = 317;
const LOCATION: u32 = 30;
const COMPONENT: u32 = 31;
const BUILT_IN: u32 = 11;
const INPUT: u32 = 1;
const OUTPUT: u32 = 3;

/// The words of each instruction after the header.
fn ops(spirv: &[u32]) -> Vec<&[u32]> {
    let mut out = Vec::new();
    let mut i = 5;
    while i < spirv.len() {
        let n = (spirv[i] >> 16) as usize;
        if n == 0 || i + n > spirv.len() {
            break;
        }
        out.push(&spirv[i..i + n]);
        i += n;
    }
    out
}

/// A plain interface type: (component type, 32-bit: 0 float, 1 int, 2
/// uint) and the number of components.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Plain {
    kind: u32,
    n: u32,
}

/// Interface variables of one storage class with a Location: location ->
/// plain type (None: not plain). `blocky`: a Location on a struct member.
struct Interface {
    vars: HashMap<u32, Option<Plain>>,
    blocky: bool,
}

fn interface(spirv: &[u32], class: u32) -> Interface {
    let ops = ops(spirv);
    let mut location = HashMap::new();
    let mut partial = std::collections::HashSet::new();
    let mut builtin = std::collections::HashSet::new();
    let mut blocky = false;
    let mut scalars = HashMap::new();
    let mut vectors = HashMap::new();
    let mut pointers = HashMap::new();
    for o in &ops {
        match o[0] & 0xFFFF {
            OP_DECORATE if o.len() >= 4 && o[2] == LOCATION => {
                location.insert(o[1], o[3]);
            }
            OP_DECORATE if o.len() >= 3 && o[2] == COMPONENT => {
                partial.insert(o[1]);
            }
            OP_DECORATE if o.len() >= 3 && o[2] == BUILT_IN => {
                builtin.insert(o[1]);
            }
            OP_MEMBER_DECORATE if o.len() >= 4 && o[3] == LOCATION => blocky = true,
            OP_TYPE_FLOAT if o.len() >= 3 && o[2] == 32 => {
                scalars.insert(o[1], 0);
            }
            OP_TYPE_INT if o.len() >= 4 && o[2] == 32 => {
                scalars.insert(o[1], if o[3] == 1 { 1 } else { 2 });
            }
            OP_TYPE_VECTOR if o.len() >= 4 => {
                vectors.insert(o[1], (o[2], o[3]));
            }
            OP_TYPE_POINTER if o.len() >= 4 => {
                pointers.insert(o[1], (o[2], o[3]));
            }
            _ => {}
        }
    }
    let plain = |ty: u32| -> Option<Plain> {
        if let Some(&kind) = scalars.get(&ty) {
            return Some(Plain { kind, n: 1 });
        }
        let &(c, n) = vectors.get(&ty)?;
        Some(Plain { kind: *scalars.get(&c)?, n }).filter(|p| (2..=4).contains(&p.n))
    };
    let mut vars = HashMap::new();
    for o in &ops {
        if o[0] & 0xFFFF == OP_VARIABLE && o.len() >= 4 && o[3] == class {
            let id = o[2];
            if builtin.contains(&id) {
                continue;
            }
            let Some(&loc) = location.get(&id) else {
                continue;
            };
            let ty = pointers.get(&o[1]).map(|&(_, t)| t);
            let p = if partial.contains(&id) { None } else { ty.and_then(plain) };
            vars.insert(loc, p);
        }
    }
    Interface { vars, blocky }
}

/// The locations `fragment` reads that `vertex` never writes, with their
/// types (empty: nothing to add, or the vertex shader's outputs can't be
/// told apart).
fn missing(vertex: &[u32], fragment: &[u32]) -> Vec<(u32, Plain)> {
    let out = interface(vertex, OUTPUT);
    if out.blocky || out.vars.values().any(|p| p.is_none()) {
        return Vec::new();
    }
    let inp = interface(fragment, INPUT);
    let mut v: Vec<(u32, Plain)> = inp
        .vars
        .iter()
        .filter(|(loc, _)| !out.vars.contains_key(loc))
        .filter_map(|(&loc, p)| Some((loc, (*p)?)))
        .collect();
    v.sort_by_key(|x| x.0);
    v
}

/// A mask of the locations `fragment` reads and `vertex` never writes (the
/// ones `with_defaults` adds); 0: none.
pub fn missing_mask(vertex: &[u32], fragment: &[u32]) -> u64 {
    missing(vertex, fragment).iter().filter(|(l, _)| *l < 64).fold(0, |m, (l, _)| m | 1 << l)
}

/// `vertex` with an output (0, 0, 0, 1) for every location `fragment`
/// reads and it never writes. None: nothing to add (or it can't be done).
pub fn with_defaults(vertex: &[u32], fragment: &[u32]) -> Option<Vec<u32>> {
    let add = missing(vertex, fragment);
    if add.is_empty() || vertex.len() < 5 {
        return None;
    }
    let ops = ops(vertex);
    // The vertex entry point and its function.
    let entry = ops.iter().position(|o| o[0] & 0xFFFF == OP_ENTRY_POINT && o.len() >= 3 && o[1] == 0)?;
    let func = ops[entry][2];
    // Types there are already (a second declaration of one is invalid).
    let mut scalar_ty: HashMap<u32, u32> = HashMap::new();
    let mut vector_ty: HashMap<(u32, u32), u32> = HashMap::new();
    for o in &ops {
        match o[0] & 0xFFFF {
            OP_TYPE_FLOAT if o.len() == 3 && o[2] == 32 => {
                scalar_ty.entry(0).or_insert(o[1]);
            }
            OP_TYPE_INT if o.len() == 4 && o[2] == 32 => {
                scalar_ty.entry(if o[3] == 1 { 1 } else { 2 }).or_insert(o[1]);
            }
            OP_TYPE_VECTOR if o.len() == 4 => {
                vector_ty.entry((o[2], o[3])).or_insert(o[1]);
            }
            _ => {}
        }
    }
    let mut bound = vertex[3];
    let mut next = || {
        bound += 1;
        bound - 1
    };
    let mut globals: Vec<u32> = Vec::new();
    let mut decorations: Vec<u32> = Vec::new();
    let mut stores: Vec<u32> = Vec::new();
    let mut vars: Vec<u32> = Vec::new();
    for (loc, p) in add {
        let scalar = match scalar_ty.get(&p.kind) {
            Some(&t) => t,
            None => {
                let t = next();
                if p.kind == 0 {
                    globals.extend([3 << 16 | OP_TYPE_FLOAT, t, 32]);
                } else {
                    globals.extend([4 << 16 | OP_TYPE_INT, t, 32, (p.kind == 1) as u32]);
                }
                scalar_ty.insert(p.kind, t);
                t
            }
        };
        let ty = if p.n == 1 {
            scalar
        } else {
            match vector_ty.get(&(scalar, p.n)) {
                Some(&t) => t,
                None => {
                    let t = next();
                    globals.extend([4 << 16 | OP_TYPE_VECTOR, t, scalar, p.n]);
                    vector_ty.insert((scalar, p.n), t);
                    t
                }
            }
        };
        let one = if p.kind == 0 { 1f32.to_bits() } else { 1 };
        let (c0, c1) = (next(), next());
        globals.extend([4 << 16 | OP_CONSTANT, scalar, c0, 0, 4 << 16 | OP_CONSTANT, scalar, c1, one]);
        let value = if p.n == 1 {
            c0
        } else {
            let v = next();
            globals.extend([(3 + p.n) << 16 | OP_CONSTANT_COMPOSITE, ty, v]);
            globals.extend((0..p.n).map(|i| if i == 3 { c1 } else { c0 }));
            v
        };
        let ptr = next();
        let var = next();
        globals.extend([4 << 16 | OP_TYPE_POINTER, ptr, OUTPUT, ty, 4 << 16 | OP_VARIABLE, ptr, var, OUTPUT]);
        decorations.extend([4 << 16 | OP_DECORATE, var, LOCATION, loc]);
        stores.extend([3 << 16 | OP_STORE, var, value]);
        vars.push(var);
    }
    // Where things go: decorations before the first type, constant or
    // global variable (the end of the annotations), the new globals before
    // the first function, the stores after the entry function's first
    // label and its variables.
    let is_global = |op: u32| (19..=39).contains(&op) || (41..=52).contains(&op) || op == OP_VARIABLE || op == 1;
    let first_global = ops.iter().position(|o| is_global(o[0] & 0xFFFF))?;
    let first_function = ops.iter().position(|o| o[0] & 0xFFFF == OP_FUNCTION)?;
    if first_global > first_function {
        return None;
    }
    let entry_fn = ops.iter().position(|o| o[0] & 0xFFFF == OP_FUNCTION && o.len() >= 3 && o[2] == func)?;
    let label = entry_fn + ops[entry_fn..].iter().position(|o| o[0] & 0xFFFF == OP_LABEL)?;
    let mut body = label + 1;
    while body < ops.len() && matches!(ops[body][0] & 0xFFFF, OP_VARIABLE | OP_LINE | OP_NO_LINE) {
        body += 1;
    }
    let mut out = Vec::with_capacity(vertex.len() + globals.len() + decorations.len() + stores.len() + vars.len());
    out.extend_from_slice(&vertex[..5]);
    out[3] = bound;
    for (i, o) in ops.iter().enumerate() {
        if i == first_global {
            out.extend_from_slice(&decorations);
        }
        if i == first_function {
            out.extend_from_slice(&globals);
        }
        if i == body {
            out.extend_from_slice(&stores);
        }
        if i == entry {
            let n = o.len() + vars.len();
            out.push((n as u32) << 16 | OP_ENTRY_POINT);
            out.extend_from_slice(&o[1..]);
            out.extend_from_slice(&vars);
        } else {
            out.extend_from_slice(o);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spirv(src: &str) -> Vec<u32> {
        let module = naga::front::wgsl::parse_str(src).unwrap();
        let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap();
        naga::back::spv::write_vec(&module, &info, &naga::back::spv::Options::default(), None).unwrap()
    }

    const VS: &str = "struct O { @builtin(position) p: vec4<f32>, @location(0) a: vec4<f32>, @location(1) b: vec2<f32> }
        @vertex fn main() -> O { return O(vec4<f32>(0.0), vec4<f32>(1.0), vec2<f32>(2.0)); }";
    const FS: &str = "@fragment fn main(@location(0) a: vec4<f32>, @location(1) b: vec2<f32>, @location(6) c: vec4<f32>,
        @location(3) @interpolate(flat) d: vec2<i32>, @location(4) @interpolate(flat) e: u32) -> @location(0) vec4<f32> {
        return a * c + vec4<f32>(b, vec2<f32>(d)) + f32(e); }";
    const FS_MATCHING: &str = "@fragment fn main(@location(0) a: vec4<f32>, @location(1) b: vec2<f32>) -> @location(0) vec4<f32> {
        return a + vec4<f32>(b, 0.0, 0.0); }";

    #[test]
    fn finds_what_the_fragment_shader_reads_and_nothing_writes() {
        let (vs, fs) = (spirv(VS), spirv(FS));
        let (f4, i2, u1) = (Plain { kind: 0, n: 4 }, Plain { kind: 1, n: 2 }, Plain { kind: 2, n: 1 });
        assert_eq!(missing(&vs, &fs), vec![(3, i2), (4, u1), (6, f4)]);
        assert_eq!(missing_mask(&vs, &fs), 1 << 3 | 1 << 4 | 1 << 6);
        // A pair that matches needs nothing.
        assert_eq!(missing_mask(&vs, &spirv(FS_MATCHING)), 0);
        assert_eq!(with_defaults(&vs, &spirv(FS_MATCHING)), None);
    }

    /// A pair of translated shaders from a cache (SWRC_TEST_VS, SWRC_TEST_FS)
    /// written changed to SWRC_TEST_OUT, to check with spirv-val.
    #[test]
    #[ignore]
    fn a_pair_from_a_cache() {
        let read = |v: &str| -> Vec<u32> {
            let b = std::fs::read(std::env::var(v).unwrap()).unwrap();
            b.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()
        };
        let (vs, fs) = (read("SWRC_TEST_VS"), read("SWRC_TEST_FS"));
        println!("missing {:#x}", missing_mask(&vs, &fs));
        let out = with_defaults(&vs, &fs).unwrap();
        std::fs::write(std::env::var("SWRC_TEST_OUT").unwrap(), out.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    }

    #[test]
    fn adds_them_as_constants_written_first() {
        let (vs, fs) = (spirv(VS), spirv(FS));
        let out = with_defaults(&vs, &fs).unwrap();
        if let Some(dir) = std::env::var_os("SWRC_TEST_SPV_OUT") {
            let bytes = |w: &[u32]| w.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
            std::fs::write(std::path::Path::new(&dir).join("outputs_vs.spv"), bytes(&out)).unwrap();
            std::fs::write(std::path::Path::new(&dir).join("outputs_fs.spv"), bytes(&fs)).unwrap();
        }
        // Nothing left to add, and the vertex shader's own outputs stay.
        assert_eq!(missing(&out, &fs), vec![]);
        let o = interface(&out, OUTPUT);
        let mut locs: Vec<u32> = o.vars.keys().copied().collect();
        locs.sort();
        assert_eq!(locs, vec![0, 1, 3, 4, 6]);
        // The entry point lists them, and the entry function stores them
        // before anything else.
        let ops = ops(&out);
        let ep = ops.iter().find(|o| o[0] & 0xFFFF == OP_ENTRY_POINT).unwrap();
        let new_vars: Vec<u32> = ops
            .iter()
            .filter(|o| o[0] & 0xFFFF == OP_DECORATE && o[2] == LOCATION && [3, 4, 6].contains(&o[3]))
            .map(|o| o[1])
            .filter(|v| *v >= vs[3])
            .collect();
        assert_eq!(new_vars.len(), 3);
        assert!(new_vars.iter().all(|v| ep[ep.len() - 3..].contains(v)));
        let stores: Vec<u32> = ops.iter().filter(|o| o[0] & 0xFFFF == OP_STORE).map(|o| o[1]).take(3).collect();
        assert_eq!(stores.iter().filter(|v| new_vars.contains(v)).count(), 3);
        // The id bound covers the new ids, and no type is declared twice.
        assert!(out[3] > vs[3]);
        let types: Vec<&[u32]> = ops.iter().filter(|o| matches!(o[0] & 0xFFFF, OP_TYPE_INT | OP_TYPE_FLOAT | OP_TYPE_VECTOR)).map(|o| &o[2..]).collect();
        let mut kinds: Vec<(u32, &[u32])> = ops.iter().filter(|o| matches!(o[0] & 0xFFFF, OP_TYPE_INT | OP_TYPE_FLOAT | OP_TYPE_VECTOR)).map(|o| (o[0] & 0xFFFF, &o[2..])).collect();
        kinds.sort();
        kinds.dedup();
        assert_eq!(kinds.len(), types.len());
    }
}
