//! ASTC LDR decoder, for GPUs without ASTC textures (desktop GPUs): titles
//! ship some textures as ASTC (Animal Crossing's item icons), which then
//! decode to RGBA8 on upload.
//!
//! Ported from Project Dodo's `runtime/src/nvn/nvn_astc.cpp` (MIT,
//! https://github.com/Nycolazs/ProjectDodo), itself written from the Khronos
//! Data Format Specification, "ASTC Compressed Texture Image Formats": block
//! mode, partitions, colour endpoint modes, integer sequence encoding,
//! weight infill, void extent, and HDR endpoint modes.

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

fn clamp12(v: i32) -> u16 {
    v.clamp(0, 0xFFF) as u16
}

/// bit_transfer_signed: `a` becomes a signed 6-bit offset, `b` the base with a's top bit.
fn transfer(a: &mut i32, b: &mut i32) {
    *b = (*b >> 1) | (*a & 0x80);
    *a = (*a >> 1) & 0x3F;
    if *a & 0x20 != 0 {
        *a -= 0x40;
    }
}

fn set(e: &mut [u16; 4], r: i32, g: i32, b: i32, a: i32) {
    *e = [clamp8(r) as u16, clamp8(g) as u16, clamp8(b) as u16, clamp8(a) as u16];
}

fn blue_contract(e: &mut [u16; 4], r: i32, g: i32, b: i32, a: i32) {
    set(e, (r + b) >> 1, (g + b) >> 1, b, a);
}

#[derive(Clone, Copy, Default)]
struct Endpoints {
    e0: [u16; 4],
    e1: [u16; 4],
    /// Bit per component; set means the endpoint is a 12-bit HDR LNS value.
    hdr: u8,
}

fn sign_extend(v: i32, bits: u32) -> i32 {
    (v << (32 - bits)) >> (32 - bits)
}

fn hdr_rgb(c: &[i32], e0: &mut [u16; 4], e1: &mut [u16; 4]) {
    let (v0, v1, v2, v3, v4, v5) = (c[0], c[1], c[2], c[3], c[4], c[5]);
    let majcomp = ((v4 & 0x80) >> 7) | ((v5 & 0x80) >> 6);
    if majcomp == 3 {
        *e0 = [(v0 << 4) as u16, (v2 << 4) as u16, ((v4 & 0x7F) << 5) as u16, 0x780];
        *e1 = [(v1 << 4) as u16, (v3 << 4) as u16, ((v5 & 0x7F) << 5) as u16, 0x780];
        return;
    }

    let mode = ((v1 & 0x80) >> 7) | ((v2 & 0x80) >> 6) | ((v3 & 0x80) >> 5);
    let mut a = v0 | ((v1 & 0x40) << 2);
    let mut b0 = v2 & 0x3F;
    let mut b1 = v3 & 0x3F;
    let mut cc = v1 & 0x3F;
    let dbits = [7, 6, 7, 6, 5, 6, 5, 6][mode as usize];
    let mut d0 = sign_extend(v4 & 0x7F, dbits);
    let mut d1 = sign_extend(v5 & 0x7F, dbits);
    let x = [(v2 >> 6) & 1, (v3 >> 6) & 1, (v4 >> 6) & 1, (v5 >> 6) & 1, (v4 >> 5) & 1, (v5 >> 5) & 1];
    let ohm = 1 << mode;
    if ohm & 0xA4 != 0 { a |= x[0] << 9; }
    if ohm & 0x08 != 0 { a |= x[2] << 9; }
    if ohm & 0x50 != 0 { a |= x[4] << 9; }
    if ohm & 0x50 != 0 { a |= x[5] << 10; }
    if ohm & 0xA0 != 0 { a |= x[1] << 10; }
    if ohm & 0xC0 != 0 { a |= x[2] << 11; }
    if ohm & 0x04 != 0 { cc |= x[1] << 6; }
    if ohm & 0xE8 != 0 { cc |= x[3] << 6; }
    if ohm & 0x20 != 0 { cc |= x[2] << 7; }
    if ohm & 0x5B != 0 { b0 |= x[0] << 6; b1 |= x[1] << 6; }
    if ohm & 0x12 != 0 { b0 |= x[2] << 7; b1 |= x[3] << 7; }

    let sh = (mode >> 1) ^ 3;
    a <<= sh;
    b0 <<= sh;
    b1 <<= sh;
    cc <<= sh;
    d0 <<= sh;
    d1 <<= sh;
    *e1 = [clamp12(a), clamp12(a - b0), clamp12(a - b1), 0x780];
    *e0 = [clamp12(a - cc), clamp12(a - b0 - cc - d0), clamp12(a - b1 - cc - d1), 0x780];
    if majcomp == 1 {
        e0.swap(0, 1);
        e1.swap(0, 1);
    } else if majcomp == 2 {
        e0.swap(0, 2);
        e1.swap(0, 2);
    }
}

/// Endpoints of one partition from its unquantized colour values.
fn endpoints(cem: u32, c: &[u8]) -> Option<Endpoints> {
    let mut v = [0i32; 8];
    let n = ((cem >> 2) + 1) as usize * 2;
    for (k, x) in v.iter_mut().enumerate() {
        if k < n {
            *x = c[k] as i32;
        }
    }
    let (mut e0, mut e1) = ([0u16; 4], [0u16; 4]);
    let mut hdr = 0u8;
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
        2 => {
            let (y0, y1) = if v[1] >= v[0] { (v[0] << 4, v[1] << 4) } else { ((v[1] << 4) + 8, (v[0] << 4) - 8) };
            e0 = [y0 as u16, y0 as u16, y0 as u16, 0x780];
            e1 = [y1 as u16, y1 as u16, y1 as u16, 0x780];
            hdr = 0xF;
        }
        3 => {
            let (y0, d) = if v[0] & 0x80 != 0 {
                (((v[1] & 0xE0) << 4) | ((v[0] & 0x7F) << 2), (v[1] & 0x1F) << 2)
            } else {
                (((v[1] & 0xF0) << 4) | ((v[0] & 0x7F) << 1), (v[1] & 0x0F) << 1)
            };
            let y1 = (y0 + d).min(0xFFF);
            e0 = [y0 as u16, y0 as u16, y0 as u16, 0x780];
            e1 = [y1 as u16, y1 as u16, y1 as u16, 0x780];
            hdr = 0xF;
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
        7 => {
            let modeval = ((v[0] & 0xC0) >> 6) | ((v[1] & 0x80) >> 5) | ((v[2] & 0x80) >> 4);
            let (majcomp, mode) = if modeval & 0xC != 0xC {
                (modeval >> 2, modeval & 3)
            } else if modeval != 0xF {
                (modeval & 3, 4)
            } else {
                (0, 5)
            };
            let (mut red, mut green, mut blue, mut scale) = (v[0] & 0x3F, v[1] & 0x1F, v[2] & 0x1F, v[3] & 0x1F);
            let x = [(v[1] >> 6) & 1, (v[1] >> 5) & 1, (v[2] >> 6) & 1, (v[2] >> 5) & 1, (v[3] >> 7) & 1, (v[3] >> 6) & 1, (v[3] >> 5) & 1];
            let ohm = 1 << mode;
            if ohm & 0x30 != 0 { green |= x[0] << 6; blue |= x[2] << 6; }
            if ohm & 0x3A != 0 { green |= x[1] << 5; blue |= x[3] << 5; }
            if ohm & 0x3D != 0 { scale |= x[6] << 5; }
            if ohm & 0x2D != 0 { scale |= x[5] << 6; }
            if ohm & 0x04 != 0 { scale |= x[4] << 7; red |= x[3] << 6; }
            if ohm & 0x3B != 0 { red |= x[4] << 6; }
            if ohm & 0x10 != 0 { red |= x[5] << 7; }
            if ohm & 0x0F != 0 { red |= x[2] << 7; }
            if ohm & 0x05 != 0 { red |= x[1] << 8; red |= x[0] << 9; }
            if ohm & 0x0A != 0 { red |= x[0] << 8; }
            if ohm & 0x02 != 0 { red |= x[6] << 9; red |= x[5] << 10; }
            if ohm & 0x01 != 0 { red |= x[3] << 10; }
            let sh = [1, 1, 2, 3, 4, 5][mode as usize];
            red <<= sh;
            green <<= sh;
            blue <<= sh;
            scale <<= sh;
            if mode != 5 {
                green = red - green;
                blue = red - blue;
            }
            if majcomp == 1 { std::mem::swap(&mut red, &mut green); }
            if majcomp == 2 { std::mem::swap(&mut red, &mut blue); }
            e1 = [clamp12(red), clamp12(green), clamp12(blue), 0x780];
            e0 = [clamp12(red - scale), clamp12(green - scale), clamp12(blue - scale), 0x780];
            hdr = 0xF;
        }
        10 => {
            set(&mut e0, (v[0] * v[3]) >> 8, (v[1] * v[3]) >> 8, (v[2] * v[3]) >> 8, v[4]);
            set(&mut e1, v[0], v[1], v[2], v[5]);
        }
        11 | 14 | 15 => {
            hdr_rgb(&v, &mut e0, &mut e1);
            hdr = if cem == 14 { 0x7 } else { 0xF };
            if cem == 14 {
                e0[3] = v[6] as u16;
                e1[3] = v[7] as u16;
            } else if cem == 15 {
                let mode = ((v[6] >> 7) & 1) | ((v[7] >> 6) & 2);
                let mut a0 = v[6] & 0x7F;
                let mut a1 = v[7] & 0x7F;
                if mode == 3 {
                    a0 <<= 5;
                    a1 <<= 5;
                } else {
                    a0 |= (a1 << (mode + 1)) & 0x780;
                    a1 &= 0x3F >> mode;
                    a1 = sign_extend(a1, (6 - mode) as u32);
                    a0 <<= 4 - mode;
                    a1 = (a0 + (a1 << (4 - mode))).clamp(0, 0xFFF);
                }
                e0[3] = a0 as u16;
                e1[3] = a1 as u16;
                hdr = 0xF;
            }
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
    Some(Endpoints { e0, e1, hdr })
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

/// A block's partition pattern: the per-block part of the hash, made once
/// (it was made again for every texel).
struct Partitions {
    rnum: u32,
    s: [u32; 12],
    count: i32,
    small: bool,
}

impl Partitions {
    fn new(seed: u32, count: i32, small: bool) -> Self {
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
        Partitions { rnum, s, count, small }
    }

    fn of(&self, mut x: u32, mut y: u32, mut z: u32) -> usize {
        if self.small {
            x <<= 1;
            y <<= 1;
            z <<= 1;
        }
        let (rnum, s, count) = (self.rnum, &self.s, self.count);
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
}

fn error_block(bw: u32, bh: u32, rgba: &mut [u8]) -> bool {
    rgba[..(bw * bh * 4) as usize].as_chunks_mut::<4>().0.fill([0xFF, 0, 0xFF, 0xFF]);
    false
}

fn note_hdr_block() {
    static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!("[astc] HDR blocks: decoded and clamped to 0..1 (RGBA8)");
    }
}

/// Converts the 16-bit interpolated ASTC LNS representation to IEEE FP16.
fn lns_to_fp16(c: u16) -> u16 {
    let e = (c & 0xF800) >> 11;
    let m = (c & 0x7FF) as u32;
    let mt = if m < 512 { 3 * m } else if m >= 1536 { 5 * m - 2048 } else { 4 * m - 512 };
    let fp = (e << 10) | (mt >> 3) as u16;
    fp.min(0x7BFF)
}

fn fp16_to_f32(v: u16) -> f32 {
    let sign = ((v as u32) & 0x8000) << 16;
    let exp = (v >> 10) & 0x1F;
    let mantissa = (v & 0x3FF) as u32;
    if exp == 0 {
        let value = mantissa as f32 * (1.0 / 16_777_216.0);
        if sign != 0 { -value } else { value }
    } else if exp == 0x1F {
        f32::from_bits(sign | 0x7F80_0000 | (mantissa << 13))
    } else {
        f32::from_bits(sign | (((exp as u32) + 112) << 23) | (mantissa << 13))
    }
}

fn fp16_to_unorm8(v: u16) -> u8 {
    let f = fp16_to_f32(v);
    if f.is_nan() {
        0
    } else {
        (f.clamp(0.0, 1.0) * 255.0).round() as u8
    }
}

/// Decodes one 16-byte block of `bw`x`bh` texels into `rgba` (row-major,
/// 4 bytes a texel). False (and magenta) for invalid blocks.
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
            note_hdr_block();
            let c: [u8; 4] = std::array::from_fn(|k| fp16_to_unorm8(b.get(64 + 16 * k as i32, 16) as u16));
            rgba[..(bw * bh * 4) as usize].as_chunks_mut::<4>().0.fill(c);
            return true;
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
    let mut ep = [Endpoints::default(); 4];
    let mut at = 0usize;
    let mut has_hdr = false;
    for p in 0..partitions as usize {
        match endpoints(cem[p], &colors[at..]) {
            Some(e) => {
                has_hdr |= e.hdr != 0;
                ep[p] = e;
            }
            None => return error_block(bw, bh, rgba),
        }
        at += ((cem[p] >> 2) + 1) as usize * 2;
    }
    if has_hdr {
        note_hdr_block();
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
    let pt = (partitions > 1).then(|| Partitions::new(seed, partitions, small));
    let ldr: [([u32; 4], [u32; 4]); 4] = std::array::from_fn(|p| {
        let e = &ep[p];
        let wide = |v: u16| if srgb { (v as u32) << 8 | 0x80 } else { v as u32 * 257 };
        (std::array::from_fn(|c| wide(e.e0[c])), std::array::from_fn(|c| wide(e.e1[c])))
    });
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
            let part = pt.as_ref().map_or(0, |p| p.of(s, t, 0));
            let o = 4 * (t * bw + s) as usize;
            if !has_hdr {
                // (LDR: the ends as 16 bits once a block.)
                let (c0, c1) = (&ldr[part].0, &ldr[part].1);
                for c in 0..4 {
                    let wt = if dual && c as u32 == ccs { pw[1] } else { pw[0] } as u32;
                    rgba[o + c] = (((c0[c] * (64 - wt) + c1[c] * wt + 32) >> 6) >> 8) as u8;
                }
                continue;
            }
            for c in 0..4 {
                let wt = if dual && c as u32 == ccs { pw[1] } else { pw[0] } as u32;
                let (e0, e1) = (ep[part].e0[c] as u32, ep[part].e1[c] as u32);
                if ep[part].hdr & (1 << c) != 0 {
                    let lns = ((e0 * 16 * (64 - wt) + e1 * 16 * wt + 32) >> 6) as u16;
                    rgba[o + c] = fp16_to_unorm8(lns_to_fp16(lns));
                } else {
                    let (c0, c1) = if srgb { (e0 << 8 | 0x80, e1 << 8 | 0x80) } else { (e0 * 257, e1 * 257) };
                    rgba[o + c] = (((c0 * (64 - wt) + c1 * wt + 32) >> 6) >> 8) as u8;
                }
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
    let mut report = Report(0, width, height, bw, bh, [0; 16]);
    for y in 0..by {
        for x in 0..bx {
            let at = ((y * bx + x) * 16) as usize;
            let Some(src) = blocks.get(at..at + 16) else { return };
            if !decode_block(src.try_into().unwrap(), bw, bh, srgb, &mut texels) {
                if report.0 == 0 {
                    report.5.copy_from_slice(src);
                }
                report.0 += 1;
            }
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

/// Logs (the first few) images with blocks that decoded to the error colour.
struct Report(u32, u32, u32, u32, u32, [u8; 16]);

impl Drop for Report {
    fn drop(&mut self) {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = if self.0 > 0 { N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) } else { 1 };
        if self.0 > 0 && (n < 20 || n.is_power_of_two()) {
            let zero = self.5 == [0; 16];
            eprintln!(
                "[astc] f{} {}x{} ({}x{} blocks): {} blocks invalid (magenta), image #{n} with such, first {}",
                crate::nvn::presents(),
                self.1,
                self.2,
                self.3,
                self.4,
                self.0,
                if zero { "all zero".to_string() } else { format!("{:02x?}", self.5) }
            );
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
    fn hdr_void_extent_is_clamped_fp16() {
        let mut blk = [0xFFu8; 16];
        blk[0..2].copy_from_slice(&0xFFFCu16.to_le_bytes());
        // 1.0, 0.5, 0.0, 2.0 in IEEE FP16.
        blk[8..10].copy_from_slice(&0x3C00u16.to_le_bytes());
        blk[10..12].copy_from_slice(&0x3800u16.to_le_bytes());
        blk[12..14].copy_from_slice(&0x0000u16.to_le_bytes());
        blk[14..16].copy_from_slice(&0x4000u16.to_le_bytes());
        let mut out = [0u8; 6 * 6 * 4];
        assert!(decode_block(&blk, 6, 6, false, &mut out));
        assert!(out.as_chunks::<4>().0.iter().all(|p| *p == [255, 128, 0, 255]));
    }

    #[test]
    fn lns_to_fp16_known_values() {
        assert_eq!(lns_to_fp16(0x0000), 0x0000);
        assert_eq!(lns_to_fp16(0x7000), 0x3800); // 0.5
        assert_eq!(lns_to_fp16(0x7800), 0x3C00); // 1.0
        assert_eq!(lns_to_fp16(0x8000), 0x4000); // 2.0
    }

    /// Checksum of the decodes of random blocks of every size (output must
    /// not change when the decoder is made faster).
    fn golden() -> u64 {
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut out = [0u8; 12 * 12 * 4];
        for (bw, bh) in [(4u32, 4u32), (5, 4), (5, 5), (6, 5), (6, 6), (8, 5), (8, 6), (8, 8), (10, 5), (10, 6), (10, 8), (10, 10), (12, 10), (12, 12)] {
            for i in 0..20000 {
                let mut b = [0u8; 16];
                b[..8].copy_from_slice(&rnd().to_le_bytes());
                b[8..].copy_from_slice(&rnd().to_le_bytes());
                let ok = decode_block(&b, bw, bh, i % 2 == 0, &mut out);
                h = (h ^ ok as u64).wrapping_mul(0x100_0000_01b3);
                for v in &out[..(bw * bh * 4) as usize] {
                    h = (h ^ *v as u64).wrapping_mul(0x100_0000_01b3);
                }
            }
        }
        h
    }

    #[test]
    fn decodes_unchanged() {
        let h = golden();
        eprintln!("astc golden {h:#x}");
        assert_eq!(h, GOLDEN);
    }

    const GOLDEN: u64 = 0x3095_330a_713f_1af1;

    /// Speed of valid random blocks (cargo test --release -- --ignored astc_speed --nocapture).
    #[test]
    #[ignore]
    fn astc_speed() {
        let mut x = 0x1234_5678_9abc_def0u64;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for (bw, bh) in [(4u32, 4u32), (6, 6), (8, 8)] {
            let mut blocks: Vec<[u8; 16]> = Vec::new();
            let mut out = [0u8; 12 * 12 * 4];
            while blocks.len() < 20000 {
                let mut b = [0u8; 16];
                b[..8].copy_from_slice(&rnd().to_le_bytes());
                b[8..].copy_from_slice(&rnd().to_le_bytes());
                // Mostly one partition, like real textures.
                if blocks.len() % 4 != 0 {
                    b[1] &= !0x18;
                }
                if b[0] & 0xFC == 0xFC || !decode_block(&b, bw, bh, false, &mut out) {
                    continue;
                }
                blocks.push(b);
            }
            let t = std::time::Instant::now();
            let mut sum = 0u32;
            for _ in 0..5 {
                for b in &blocks {
                    decode_block(b, bw, bh, false, &mut out);
                    sum = sum.wrapping_add(out[5] as u32);
                }
            }
            let ns = t.elapsed().as_nanos() as f64 / (5.0 * blocks.len() as f64 * (bw * bh) as f64);
            eprintln!("astc {bw}x{bh}: {ns:.1} ns/texel ({sum})");
        }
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
