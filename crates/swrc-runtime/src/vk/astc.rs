//! ASTC LDR decoder, for GPUs without ASTC textures (desktop GPUs): titles
//! ship some textures as ASTC (Animal Crossing's item icons), which then
//! decode to RGBA8 on upload.
//!
//! Ported from Project Dodo's `runtime/src/nvn/nvn_astc.cpp` (MIT,
//! https://github.com/Nycolazs/ProjectDodo), itself written from the Khronos
//! Data Format Specification, "ASTC Compressed Texture Image Formats": block
//! mode, partitions, colour endpoint modes, integer sequence encoding,
//! weight infill, void extent. HDR modes decode to the error colour
//! (magenta).

#[derive(Clone, Copy)]
struct Block {
    w: [u64; 2],
}

impl Block {
    /// Bits [pos, pos + n), n <= 32, LSB first.
    fn get(&self, pos: i32, n: i32) -> u32 {
        if n <= 0 {
            return 0;
        }
        let v = if pos >= 64 {
            self.w[1] >> (pos - 64)
        } else if pos + n <= 64 {
            self.w[0] >> pos
        } else {
            (self.w[0] >> pos) | (self.w[1] << (64 - pos))
        };
        (v & ((1u64 << n) - 1)) as u32
    }
}

#[derive(Clone, Copy)]
struct Range {
    trits: bool,
    quints: bool,
    bits: i32,
}

const fn r(t: u8, q: u8, b: i32) -> Range {
    Range {
        trits: t != 0,
        quints: q != 0,
        bits: b,
    }
}

/// The 21 quantization ranges: levels = (3 if trits, 5 if quints, else 1) << bits.
const RANGES: [Range; 21] = [
    r(0, 0, 1),
    r(1, 0, 0),
    r(0, 0, 2),
    r(0, 1, 0),
    r(1, 0, 1),
    r(0, 0, 3),
    r(0, 1, 1),
    r(1, 0, 2),
    r(0, 0, 4),
    r(0, 1, 2),
    r(1, 0, 3),
    r(0, 0, 5),
    r(0, 1, 3),
    r(1, 0, 4),
    r(0, 0, 6),
    r(0, 1, 4),
    r(1, 0, 5),
    r(0, 0, 7),
    r(0, 1, 5),
    r(1, 0, 6),
    r(0, 0, 8),
];

fn ise_bits(count: i32, range: usize) -> i32 {
    let q = RANGES[range];
    count * q.bits
        + if q.trits {
            (8 * count + 4) / 5
        } else if q.quints {
            (7 * count + 2) / 3
        } else {
            0
        }
}

#[derive(Clone, Copy, Default)]
struct IseValue {
    digit: u8,
    low: u32,
}

/// Reads bits of one encoded sequence; bits past its end read as zero.
struct Reader<'a> {
    b: &'a Block,
    pos: i32,
    end: i32,
}

impl Reader<'_> {
    fn read(&mut self, n: i32) -> u32 {
        let have = n.min(self.end - self.pos).max(0);
        let v = self.b.get(self.pos, have);
        self.pos += n;
        v
    }
}

fn trits_of(t: u32) -> [u8; 5] {
    let bit = |v: u32, i: u32| (v >> i) & 1;
    let (c, t3, t4);
    if (t >> 2) & 7 == 7 {
        c = ((t >> 5) & 7) << 2 | (t & 3);
        t4 = 2;
        t3 = 2;
    } else {
        c = t & 0x1F;
        if (t >> 5) & 3 == 3 {
            t4 = 2;
            t3 = bit(t, 7);
        } else {
            t4 = bit(t, 7);
            t3 = (t >> 5) & 3;
        }
    }
    let (t0, t1, t2);
    if c & 3 == 3 {
        t2 = 2;
        t1 = bit(c, 4);
        t0 = bit(c, 3) << 1 | (bit(c, 2) & !bit(c, 3) & 1);
    } else if (c >> 2) & 3 == 3 {
        t2 = 2;
        t1 = 2;
        t0 = c & 3;
    } else {
        t2 = bit(c, 4);
        t1 = (c >> 2) & 3;
        t0 = bit(c, 1) << 1 | (bit(c, 0) & !bit(c, 1) & 1);
    }
    [t0 as u8, t1 as u8, t2 as u8, t3 as u8, t4 as u8]
}

fn quints_of(q: u32) -> [u8; 3] {
    let bit = |v: u32, i: u32| (v >> i) & 1;
    let (q0, q1, q2);
    if (q >> 1) & 3 == 3 && (q >> 5) & 3 == 0 {
        q2 = bit(q, 0) << 2 | (bit(q, 4) & !bit(q, 0) & 1) << 1 | (bit(q, 3) & !bit(q, 0) & 1);
        q1 = 4;
        q0 = 4;
    } else {
        let c;
        if (q >> 1) & 3 == 3 {
            q2 = 4;
            c = ((q >> 3) & 3) << 3 | ((!q >> 5) & 3) << 1 | (q & 1);
        } else {
            q2 = (q >> 5) & 3;
            c = q & 0x1F;
        }
        if c & 7 == 5 {
            q1 = 4;
            q0 = (c >> 3) & 3;
        } else {
            q1 = (c >> 3) & 3;
            q0 = c & 7;
        }
    }
    [q0 as u8, q1 as u8, q2 as u8]
}

fn ise_decode(b: &Block, pos: i32, count: i32, range: usize, out: &mut [IseValue]) {
    let q = RANGES[range];
    let m = q.bits;
    let mut rd = Reader {
        b,
        pos,
        end: pos + ise_bits(count, range),
    };
    let count = count as usize;
    if q.trits {
        let mut i = 0;
        while i < count {
            let mut low = [0u32; 5];
            let mut t = 0u32;
            low[0] = rd.read(m);
            t |= rd.read(2);
            low[1] = rd.read(m);
            t |= rd.read(2) << 2;
            low[2] = rd.read(m);
            t |= rd.read(1) << 4;
            low[3] = rd.read(m);
            t |= rd.read(2) << 5;
            low[4] = rd.read(m);
            t |= rd.read(1) << 7;
            let d = trits_of(t);
            for j in 0..5 {
                if i + j < count {
                    out[i + j] = IseValue { digit: d[j], low: low[j] };
                }
            }
            i += 5;
        }
    } else if q.quints {
        let mut i = 0;
        while i < count {
            let mut low = [0u32; 3];
            let mut v = 0u32;
            low[0] = rd.read(m);
            v |= rd.read(3);
            low[1] = rd.read(m);
            v |= rd.read(2) << 3;
            low[2] = rd.read(m);
            v |= rd.read(2) << 5;
            let d = quints_of(v);
            for j in 0..3 {
                if i + j < count {
                    out[i + j] = IseValue { digit: d[j], low: low[j] };
                }
            }
            i += 3;
        }
    } else {
        for o in out.iter_mut().take(count) {
            *o = IseValue { digit: 0, low: rd.read(m) };
        }
    }
}

fn replicate(v: u32, from: i32, to: i32) -> u32 {
    if from == 0 {
        return 0;
    }
    let mut r = 0u32;
    let mut n = 0;
    while n < to {
        let take = from.min(to - n);
        r = r << take | v >> (from - take);
        n += take;
    }
    r
}

fn unquantize_color(v: IseValue, range: usize) -> u8 {
    let q = RANGES[range];
    let m = q.bits;
    if !q.trits && !q.quints {
        return replicate(v.low, m, 8) as u8;
    }
    let a = if v.low & 1 != 0 { 0x1FF } else { 0 };
    let bits = v.low >> 1;
    let (b, c);
    if q.trits {
        const C: [u32; 7] = [0, 204, 93, 44, 22, 11, 5];
        c = C[m as usize];
        b = match m {
            2 => (bits & 1) * 0x116,
            3 => bits << 7 | bits << 2 | bits,
            4 => bits << 6 | bits,
            5 => bits << 5 | bits >> 2,
            6 => bits << 4 | bits >> 4,
            _ => 0,
        };
    } else {
        const C: [u32; 6] = [0, 113, 54, 26, 13, 6];
        c = C[m as usize];
        b = match m {
            2 => (bits & 1) * 0x10C,
            3 => bits << 7 | bits << 1 | bits >> 1,
            4 => bits << 6 | bits >> 1,
            5 => bits << 5 | bits >> 3,
            _ => 0,
        };
    }
    let t = (v.digit as u32 * c + b) ^ a;
    ((a & 0x80) | (t >> 2)) as u8
}

fn unquantize_weight(v: IseValue, range: usize) -> u8 {
    let q = RANGES[range];
    let m = q.bits;
    let w = if !q.trits && !q.quints {
        replicate(v.low, m, 6)
    } else if m == 0 {
        const T: [u32; 3] = [0, 32, 63];
        const Q: [u32; 5] = [0, 16, 32, 47, 63];
        if q.trits { T[v.digit as usize % 3] } else { Q[v.digit as usize % 5] }
    } else {
        let a = if v.low & 1 != 0 { 0x7F } else { 0 };
        let bits = v.low >> 1;
        let (mut b, c);
        b = 0;
        if q.trits {
            c = match m {
                1 => 50,
                2 => 23,
                _ => 11,
            };
            if m == 2 {
                b = (bits & 1) * 0x45;
            } else if m == 3 {
                b = bits << 5 | bits;
            }
        } else {
            c = if m == 1 { 28 } else { 13 };
            if m == 2 {
                b = (bits & 1) * 0x42;
            }
        }
        let t = (v.digit as u32 * c + b) ^ a;
        (a & 0x20) | (t >> 2)
    };
    (if w > 32 { w + 1 } else { w }) as u8
}

/// Block mode -> (weight grid x, y, dual plane, weight range).
fn decode_mode(mode: u32) -> Option<(i32, i32, bool, usize)> {
    let mut r = (mode >> 4) & 1;
    let mut h = (mode >> 9) & 1;
    let mut d = (mode >> 10) & 1;
    let a = (mode >> 5) & 3;
    let (x, y);
    if mode & 3 != 0 {
        r |= (mode & 3) << 1;
        let mut b = (mode >> 7) & 3;
        match (mode >> 2) & 3 {
            0 => (x, y) = (b + 4, a + 2),
            1 => (x, y) = (b + 8, a + 2),
            2 => (x, y) = (a + 2, b + 8),
            _ => {
                b &= 1;
                if mode & 0x100 != 0 {
                    (x, y) = (b + 2, a + 2);
                } else {
                    (x, y) = (a + 2, b + 6);
                }
            }
        }
    } else {
        if (mode >> 2) & 3 == 0 {
            return None;
        }
        r |= ((mode >> 2) & 3) << 1;
        let b = (mode >> 9) & 3;
        match (mode >> 7) & 3 {
            0 => (x, y) = (12, a + 2),
            1 => (x, y) = (a + 2, 12),
            2 => {
                (x, y) = (a + 6, b + 6);
                d = 0;
                h = 0;
            }
            _ => match (mode >> 5) & 3 {
                0 => (x, y) = (6, 10),
                1 => (x, y) = (10, 6),
                _ => return None,
            },
        }
    }
    let range = r as i32 - 2 + 6 * h as i32;
    (r >= 2 && range <= 11).then_some((x as i32, y as i32, d != 0, range as usize))
}

fn clamp8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// bit_transfer_signed: `a` becomes a signed 6-bit offset, `b` the base with a's top bit.
fn transfer(a: &mut i32, b: &mut i32) {
    *b = (*b >> 1) | (*a & 0x80);
    *a = (*a >> 1) & 0x3F;
    if *a & 0x20 != 0 {
        *a -= 0x40;
    }
}

fn set(e: &mut [u8; 4], r: i32, g: i32, b: i32, a: i32) {
    *e = [clamp8(r), clamp8(g), clamp8(b), clamp8(a)];
}

fn blue_contract(e: &mut [u8; 4], r: i32, g: i32, b: i32, a: i32) {
    set(e, (r + b) >> 1, (g + b) >> 1, b, a);
}

/// Endpoints of one partition from its colour values; None for HDR modes.
fn endpoints(cem: u32, c: &[u8]) -> Option<([u8; 4], [u8; 4])> {
    let mut v = [0i32; 8];
    let n = ((cem >> 2) + 1) as usize * 2;
    for (k, x) in v.iter_mut().enumerate() {
        if k < n {
            *x = c[k] as i32;
        }
    }
    let (mut e0, mut e1) = ([0u8; 4], [0u8; 4]);
    match cem {
        0 => {
            set(&mut e0, v[0], v[0], v[0], 255);
            set(&mut e1, v[1], v[1], v[1], 255);
        }
        1 => {
            let l0 = (v[0] >> 2) | (v[1] & 0xC0);
            let l1 = (l0 + (v[1] & 0x3F)).min(255);
            set(&mut e0, l0, l0, l0, 255);
            set(&mut e1, l1, l1, l1, 255);
        }
        4 => {
            set(&mut e0, v[0], v[0], v[0], v[2]);
            set(&mut e1, v[1], v[1], v[1], v[3]);
        }
        5 => {
            let (mut a1, mut b0) = (v[1], v[0]);
            transfer(&mut a1, &mut b0);
            let (mut a3, mut b2) = (v[3], v[2]);
            transfer(&mut a3, &mut b2);
            set(&mut e0, b0, b0, b0, b2);
            set(&mut e1, b0 + a1, b0 + a1, b0 + a1, b2 + a3);
        }
        6 => {
            set(&mut e0, (v[0] * v[3]) >> 8, (v[1] * v[3]) >> 8, (v[2] * v[3]) >> 8, 255);
            set(&mut e1, v[0], v[1], v[2], 255);
        }
        10 => {
            set(&mut e0, (v[0] * v[3]) >> 8, (v[1] * v[3]) >> 8, (v[2] * v[3]) >> 8, v[4]);
            set(&mut e1, v[0], v[1], v[2], v[5]);
        }
        8 | 12 => {
            let (a0, a1) = if cem == 12 { (v[6], v[7]) } else { (255, 255) };
            if v[1] + v[3] + v[5] >= v[0] + v[2] + v[4] {
                set(&mut e0, v[0], v[2], v[4], a0);
                set(&mut e1, v[1], v[3], v[5], a1);
            } else {
                blue_contract(&mut e0, v[1], v[3], v[5], a1);
                blue_contract(&mut e1, v[0], v[2], v[4], a0);
            }
        }
        9 | 13 => {
            let mut v = v;
            let (mut x1, mut x0) = (v[1], v[0]);
            transfer(&mut x1, &mut x0);
            (v[1], v[0]) = (x1, x0);
            let (mut x3, mut x2) = (v[3], v[2]);
            transfer(&mut x3, &mut x2);
            (v[3], v[2]) = (x3, x2);
            let (mut x5, mut x4) = (v[5], v[4]);
            transfer(&mut x5, &mut x4);
            (v[5], v[4]) = (x5, x4);
            if cem == 13 {
                let (mut x7, mut x6) = (v[7], v[6]);
                transfer(&mut x7, &mut x6);
                (v[7], v[6]) = (x7, x6);
            } else {
                v[6] = 255;
                v[7] = 0;
            }
            if v[1] + v[3] + v[5] >= 0 {
                set(&mut e0, v[0], v[2], v[4], v[6]);
                set(&mut e1, v[0] + v[1], v[2] + v[3], v[4] + v[5], v[6] + v[7]);
            } else {
                blue_contract(&mut e0, v[0] + v[1], v[2] + v[3], v[4] + v[5], v[6] + v[7]);
                blue_contract(&mut e1, v[0], v[2], v[4], v[6]);
            }
        }
        _ => return None,
    }
    Some((e0, e1))
}

fn hash52(mut p: u32) -> u32 {
    p ^= p >> 15;
    p = p.wrapping_sub(p << 17);
    p = p.wrapping_add(p << 7);
    p = p.wrapping_add(p << 4);
    p ^= p >> 5;
    p = p.wrapping_add(p << 16);
    p ^= p >> 7;
    p ^= p >> 3;
    p ^= p << 6;
    p ^= p >> 17;
    p
}

fn partition_of(seed: u32, mut x: u32, mut y: u32, mut z: u32, count: i32, small: bool) -> usize {
    if small {
        x <<= 1;
        y <<= 1;
        z <<= 1;
    }
    let seed = seed.wrapping_add((count as u32 - 1) * 1024);
    let rnum = hash52(seed);
    let mut s = [
        rnum & 0xF,
        (rnum >> 4) & 0xF,
        (rnum >> 8) & 0xF,
        (rnum >> 12) & 0xF,
        (rnum >> 16) & 0xF,
        (rnum >> 20) & 0xF,
        (rnum >> 24) & 0xF,
        (rnum >> 28) & 0xF,
        (rnum >> 18) & 0xF,
        (rnum >> 22) & 0xF,
        (rnum >> 26) & 0xF,
        rnum.rotate_left(2) & 0xF,
    ];
    for v in &mut s {
        *v *= *v;
    }
    let (sh1, sh2) = if seed & 1 != 0 {
        (if seed & 2 != 0 { 4 } else { 5 }, if count == 3 { 6 } else { 5 })
    } else {
        (if count == 3 { 6 } else { 5 }, if seed & 2 != 0 { 4 } else { 5 })
    };
    let sh3 = if seed & 0x10 != 0 { sh1 } else { sh2 };
    for (k, v) in s.iter_mut().enumerate().take(8) {
        *v >>= if k & 1 != 0 { sh2 } else { sh1 };
    }
    for v in s.iter_mut().skip(8) {
        *v >>= sh3;
    }
    let f = |a: u32, b: u32, c: u32, sh: u32| {
        (a.wrapping_mul(x)
            .wrapping_add(b.wrapping_mul(y))
            .wrapping_add(c.wrapping_mul(z))
            .wrapping_add(rnum >> sh))
            & 0x3F
    };
    let a = f(s[0], s[1], s[10], 14);
    let b = f(s[2], s[3], s[11], 10);
    let c = if count < 3 { 0 } else { f(s[4], s[5], s[8], 6) };
    let d = if count < 4 { 0 } else { f(s[6], s[7], s[9], 2) };
    if a >= b && a >= c && a >= d {
        0
    } else if b >= c && b >= d {
        1
    } else if c >= d {
        2
    } else {
        3
    }
}

fn error_block(bw: u32, bh: u32, rgba: &mut [u8]) -> bool {
    rgba[..(bw * bh * 4) as usize].as_chunks_mut::<4>().0.fill([0xFF, 0, 0xFF, 0xFF]);
    false
}

/// Decodes one 16-byte block of `bw`x`bh` texels into `rgba` (row-major,
/// 4 bytes a texel). False (and magenta) for HDR or invalid blocks.
pub fn decode_block(src: &[u8; 16], bw: u32, bh: u32, srgb: bool, rgba: &mut [u8]) -> bool {
    let b = Block {
        w: [
            u64::from_le_bytes(src[0..8].try_into().unwrap()),
            u64::from_le_bytes(src[8..16].try_into().unwrap()),
        ],
    };
    let mode = b.get(0, 11);
    if mode & 0x1FF == 0x1FC {
        // Void extent: one colour.
        if mode & 0x200 != 0 {
            return error_block(bw, bh, rgba);
        }
        let c: [u8; 4] = std::array::from_fn(|k| (b.get(64 + 16 * k as i32, 16) >> 8) as u8);
        rgba[..(bw * bh * 4) as usize].as_chunks_mut::<4>().0.fill(c);
        return true;
    }
    let Some((wx, wy, dual, wrange)) = decode_mode(mode) else {
        return error_block(bw, bh, rgba);
    };
    if wx > bw as i32 || wy > bh as i32 {
        return error_block(bw, bh, rgba);
    }
    let partitions = b.get(11, 2) as i32 + 1;
    let planes = if dual { 2 } else { 1 };
    let nweights = wx * wy * planes;
    let wbits = ise_bits(nweights, wrange);
    if nweights > 64 || !(24..=96).contains(&wbits) || (dual && partitions == 4) {
        return error_block(bw, bh, rgba);
    }
    let mut below = 128 - wbits;
    let mut color_start = 17;
    let mut cem = [0u32; 4];
    let mut seed = 0u32;
    if partitions == 1 {
        cem[0] = b.get(13, 4);
    } else {
        seed = b.get(13, 10);
        color_start = 29;
        let enc = b.get(23, 6);
        if enc & 3 == 0 {
            for c in cem.iter_mut().take(partitions as usize) {
                *c = enc >> 2;
            }
        } else {
            let extra = 3 * partitions - 4;
            below -= extra;
            let all = enc >> 2 | b.get(below, extra) << 4;
            let base = (enc & 3) - 1;
            for p in 0..partitions as u32 {
                cem[p as usize] = (((all >> p) & 1) + base) << 2 | ((all >> (partitions as u32 + 2 * p)) & 3);
            }
        }
    }
    let mut ccs = 0u32;
    if dual {
        below -= 2;
        ccs = b.get(below, 2);
    }
    let ncolors: i32 = cem.iter().take(partitions as usize).map(|c| ((c >> 2) + 1) as i32 * 2).sum();
    if ncolors > 18 || below < color_start {
        return error_block(bw, bh, rgba);
    }
    let Some(crange) = (0..=20usize).rev().find(|&r| ise_bits(ncolors, r) <= below - color_start) else {
        return error_block(bw, bh, rgba);
    };
    if crange < 4 {
        return error_block(bw, bh, rgba);
    }
    let mut cv = [IseValue::default(); 18];
    ise_decode(&b, color_start, ncolors, crange, &mut cv);
    let mut colors = [0u8; 18];
    for k in 0..ncolors as usize {
        colors[k] = unquantize_color(cv[k], crange);
    }
    let mut ep = [([0u8; 4], [0u8; 4]); 4];
    let mut at = 0usize;
    for p in 0..partitions as usize {
        match endpoints(cem[p], &colors[at..]) {
            Some(e) => ep[p] = e,
            None => return error_block(bw, bh, rgba),
        }
        at += ((cem[p] >> 2) + 1) as usize * 2;
    }
    // The weights are stored from bit 127 down.
    let rev = Block {
        w: [b.w[1].reverse_bits(), b.w[0].reverse_bits()],
    };
    let mut wv = [IseValue::default(); 64];
    ise_decode(&rev, 0, nweights, wrange, &mut wv);
    let mut w = [0u8; 64];
    for k in 0..nweights as usize {
        w[k] = unquantize_weight(wv[k], wrange);
    }
    let ds = (1024 + bw as i32 / 2) / (bw as i32 - 1);
    let dt = (1024 + bh as i32 / 2) / (bh as i32 - 1);
    let small = bw * bh < 31;
    for t in 0..bh {
        for s in 0..bw {
            let gs = (ds * s as i32 * (wx - 1) + 32) >> 6;
            let gt = (dt * t as i32 * (wy - 1) + 32) >> 6;
            let (js, fs, jt, ft) = ((gs >> 4).min(wx - 1), gs & 15, (gt >> 4).min(wy - 1), gt & 15);
            let w11 = (fs * ft + 8) >> 4;
            let (w10, w01, w00) = (ft - w11, fs - w11, 16 - fs - ft + w11);
            let (s1, t1) = ((js + 1).min(wx - 1), (jt + 1).min(wy - 1));
            let mut pw = [0i32; 2];
            for (pl, p) in pw.iter_mut().enumerate().take(planes as usize) {
                let at = |x: i32, y: i32| w[((y * wx + x) * planes + pl as i32) as usize] as i32;
                *p = (at(js, jt) * w00 + at(s1, jt) * w01 + at(js, t1) * w10 + at(s1, t1) * w11 + 8) >> 4;
            }
            let part = if partitions > 1 { partition_of(seed, s, t, 0, partitions, small) } else { 0 };
            let o = 4 * (t * bw + s) as usize;
            for c in 0..4 {
                let wt = if dual && c as u32 == ccs { pw[1] } else { pw[0] } as u32;
                let (e0, e1) = (ep[part].0[c] as u32, ep[part].1[c] as u32);
                let (c0, c1) = if srgb { (e0 << 8 | 0x80, e1 << 8 | 0x80) } else { (e0 * 257, e1 * 257) };
                rgba[o + c] = (((c0 * (64 - wt) + c1 * wt + 32) >> 6) >> 8) as u8;
            }
        }
    }
    true
}

/// Decodes a level's blocks (row-major, 16 bytes each) of `width`x`height`
/// texels into RGBA8 (`rgba`, width * height * 4 bytes).
pub fn decode_image(blocks: &[u8], width: u32, height: u32, bw: u32, bh: u32, srgb: bool, rgba: &mut [u8]) {
    let (bx, by) = (width.div_ceil(bw), height.div_ceil(bh));
    let mut texels = [0u8; 12 * 12 * 4];
    for y in 0..by {
        for x in 0..bx {
            let at = ((y * bx + x) * 16) as usize;
            let Some(src) = blocks.get(at..at + 16) else { return };
            decode_block(src.try_into().unwrap(), bw, bh, srgb, &mut texels);
            let w = bw.min(width - x * bw) as usize;
            let h = bh.min(height - y * bh);
            for r in 0..h {
                let dst = (((y * bh + r) * width + x * bw) * 4) as usize;
                let src = (r * bw * 4) as usize;
                rgba[dst..dst + w * 4].copy_from_slice(&texels[src..src + w * 4]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn void_extent_is_one_colour() {
        // Void extent LDR: mode 0x1FC, colours at bits 64.. as 16-bit values.
        let mut blk = [0u8; 16];
        blk[0..2].copy_from_slice(&0x1FCu16.to_le_bytes());
        blk[8..16].copy_from_slice(&[0x00, 0xFF, 0x00, 0x80, 0x00, 0x40, 0x00, 0xFF]);
        let mut out = [0u8; 4 * 4 * 4];
        assert!(decode_block(&blk, 4, 4, false, &mut out));
        assert_eq!(&out[0..4], &[0xFF, 0x80, 0x40, 0xFF]);
        assert_eq!(&out[60..64], &[0xFF, 0x80, 0x40, 0xFF]);
    }

    #[test]
    fn reserved_mode_is_magenta() {
        let blk = [0u8; 16];
        let mut out = [0u8; 4 * 4 * 4];
        assert!(!decode_block(&blk, 4, 4, false, &mut out));
        assert_eq!(&out[0..4], &[0xFF, 0, 0xFF, 0xFF]);
    }

    #[test]
    fn hdr_void_extent_is_magenta() {
        let mut blk = [0xFFu8; 16];
        blk[0] = 0xFC;
        blk[1] = 0xFF;
        let mut out = [0u8; 6 * 6 * 4];
        assert!(!decode_block(&blk, 6, 6, false, &mut out));
        assert!(out.as_chunks::<4>().0.iter().all(|p| *p == [0xFF, 0, 0xFF, 0xFF]));
    }

    #[test]
    fn edge_blocks_are_clipped() {
        // 7x5 texels in 2x2 blocks of 4x4, each block a void extent of red 0x10 * (b + 1).
        let mut blocks = vec![0u8; 4 * 16];
        for b in 0..4 {
            let blk = &mut blocks[16 * b..16 * b + 16];
            blk[..8].fill(0xFF);
            blk[0] = 0xFC;
            blk[1] = 0xFD;
            blk[8..10].copy_from_slice(&(0x1000 * (b as u16 + 1)).to_le_bytes());
            blk[14..16].copy_from_slice(&0xFFFFu16.to_le_bytes());
        }
        let mut img = vec![0u8; 7 * 5 * 4];
        decode_image(&blocks, 7, 5, 4, 4, false, &mut img);
        assert_eq!(img[0], 0x10);
        assert_eq!(img[(4 * 7 + 6) * 4], 0x40);
        assert_eq!(img[6 * 4], 0x20);
    }
}
