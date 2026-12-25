//! A small, quick BC7 encoder for textures decoded on the CPU: ASTC on GPUs
//! without it (`super::astc`). As RGBA8 such a texture takes 4 times the
//! memory BC7 does, 4 to 16 times what it took as ASTC: Bayonetta 3, nearly
//! all ASTC, held 9 GB of them after a few minutes, and went over what a
//! Steam Deck's kernel lets the GPU have.
//!
//! Two of the eight modes, one line of colours a block: mode 6 (RGBA
//! together, 16 steps) and, where alpha goes its own way, mode 5 (RGB and
//! alpha apart, 4 steps each). An ASTC block is mostly one line of colours
//! over 25 to 144 texels, so 16 of them seldom need more.

const W2: [i32; 4] = [0, 21, 43, 64];
const W4: [i32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

type Block = [[u8; 4]; 16];

struct Bits(u128, u32);

impl Bits {
    fn put(&mut self, v: u32, n: u32) {
        self.0 |= (v as u128) << self.1;
        self.1 += n;
    }
}

/// A block by channel: 16 values side by side, which the compiler turns into
/// SIMD.
type Planes = [[f32; 16]; 4];

fn planes(px: &Block) -> Planes {
    std::array::from_fn(|c| std::array::from_fn(|i| px[i][c] as f32))
}

/// The ends of the line through the first `N` channels that fits the texels
/// best: their mean, moved along the direction they spread most in.
fn line<const N: usize>(p: &Planes) -> ([f32; N], [f32; N]) {
    let mean: [f32; N] = std::array::from_fn(|c| p[c].iter().sum::<f32>() / 16.0);
    let mut d = [[0f32; 16]; N];
    for c in 0..N {
        for i in 0..16 {
            d[c][i] = p[c][i] - mean[c];
        }
    }
    let mut cov = [[0f32; N]; N];
    for a in 0..N {
        for b in a..N {
            let mut sum = [0f32; 4];
            for i in 0..16 {
                sum[i % 4] += d[a][i] * d[b][i];
            }
            cov[a][b] = sum.iter().sum();
            cov[b][a] = cov[a][b];
        }
    }
    // The widest channel's row leads to the main direction in a few steps.
    let widest = (0..N).max_by(|a, b| cov[*a][*a].total_cmp(&cov[*b][*b])).unwrap_or(0);
    if cov[widest][widest] < 0.01 {
        return (mean, mean);
    }
    let mut axis = cov[widest];
    for _ in 0..3 {
        let next: [f32; N] = std::array::from_fn(|i| (0..N).map(|j| cov[i][j] * axis[j]).sum());
        let top = next.iter().fold(0f32, |m, v| m.max(v.abs()));
        if top <= 0.0 {
            break;
        }
        axis = next.map(|v| v / top);
    }
    let len2: f32 = axis.iter().map(|v| v * v).sum();
    let mut t = [0f32; 16];
    for c in 0..N {
        for i in 0..16 {
            t[i] += d[c][i] * axis[c];
        }
    }
    let (t0, t1) = t.iter().fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
    let at = |t: f32| std::array::from_fn(|c| (mean[c] + axis[c] * t / len2).clamp(0.0, 255.0));
    (at(t0), at(t1))
}

/// Each texel's nearest step between `e0` and `e1` (channels `from` on) and
/// the squared error of them all.
fn steps<const N: usize, const S: usize>(p: &Planes, from: usize, e0: [i32; N], e1: [i32; N], weights: &[i32; S]) -> ([u8; 16], f32) {
    let d: [f32; N] = std::array::from_fn(|c| (e1[c] - e0[c]) as f32);
    let len2: f32 = d.iter().map(|v| v * v).sum();
    let scale = if len2 == 0.0 { 0.0 } else { (S - 1) as f32 / len2 };
    let mut t = [0.5f32; 16];
    for c in 0..N {
        let (e, k) = (e0[c] as f32, d[c] * scale);
        for i in 0..16 {
            t[i] += (p[from + c][i] - e) * k;
        }
    }
    let idx: [u8; 16] = std::array::from_fn(|i| t[i].clamp(0.0, (S - 1) as f32) as u8);
    let w: [f32; 16] = std::array::from_fn(|i| weights[idx[i] as usize] as f32 / 64.0);
    let mut err = [0f32; 16];
    for c in 0..N {
        for i in 0..16 {
            let e = e0[c] as f32 + d[c] * w[i] - p[from + c][i];
            err[i] += e * e;
        }
    }
    (idx, err.iter().sum())
}

/// Steps with the first texel's in the lower half (its top bit isn't
/// stored): the ends change places when it isn't.
fn anchored(idx: &mut [u8; 16], top: u8) -> bool {
    let swap = idx[0] > top / 2;
    if swap {
        idx.iter_mut().for_each(|k| *k = top - *k);
    }
    swap
}

fn mode6(p: &Planes) -> (u128, f32) {
    let (a, b) = line::<4>(p);
    // Seven bits a channel and one shared by an end's four: alpha's 0 and 255
    // are kept whole, else the one that comes nearest.
    let end = |e: [f32; 4]| {
        let quant = |p: i32| -> [i32; 4] { std::array::from_fn(|c| ((e[c] - p as f32) / 2.0 + 0.5).clamp(0.0, 127.0) as i32) };
        let miss = |p: i32| {
            let q = quant(p);
            (0..4).map(|c| ((q[c] * 2 + p) as f32 - e[c]).powi(2)).sum::<f32>()
        };
        let p = if e[3] >= 254.5 {
            1
        } else if e[3] <= 0.5 {
            0
        } else {
            (miss(1) < miss(0)) as i32
        };
        (quant(p), p)
    };
    let ((mut q0, mut p0), (mut q1, mut p1)) = (end(a), end(b));
    let full = |q: [i32; 4], p: i32| q.map(|v| v * 2 + p);
    let (mut idx, err) = steps::<4, 16>(p, 0, full(q0, p0), full(q1, p1), &W4);
    if anchored(&mut idx, 15) {
        std::mem::swap(&mut q0, &mut q1);
        std::mem::swap(&mut p0, &mut p1);
    }
    let mut o = Bits(0, 0);
    o.put(0x40, 7);
    for c in 0..4 {
        o.put(q0[c] as u32, 7);
        o.put(q1[c] as u32, 7);
    }
    o.put(p0 as u32, 1);
    o.put(p1 as u32, 1);
    for (i, k) in idx.iter().enumerate() {
        o.put(*k as u32, if i == 0 { 3 } else { 4 });
    }
    (o.0, err)
}

fn mode5(p: &Planes) -> (u128, f32) {
    let (a, b) = line::<3>(p);
    let quant = |e: [f32; 3]| -> [i32; 3] { e.map(|v| (v * 127.0 / 255.0 + 0.5) as i32) };
    let full = |q: [i32; 3]| q.map(|v| v << 1 | v >> 6);
    let (mut q0, mut q1) = (quant(a), quant(b));
    let (mut idx, err) = steps::<3, 4>(p, 0, full(q0), full(q1), &W2);
    if anchored(&mut idx, 3) {
        std::mem::swap(&mut q0, &mut q1);
    }
    let (mut a0, mut a1) = p[3].iter().fold((255i32, 0i32), |(lo, hi), v| (lo.min(*v as i32), hi.max(*v as i32)));
    let (mut alpha, err_a) = steps::<1, 4>(p, 3, [a0], [a1], &W2);
    if anchored(&mut alpha, 3) {
        std::mem::swap(&mut a0, &mut a1);
    }
    let mut o = Bits(0, 0);
    o.put(0x20, 6);
    o.put(0, 2);
    for c in 0..3 {
        o.put(q0[c] as u32, 7);
        o.put(q1[c] as u32, 7);
    }
    o.put(a0 as u32, 8);
    o.put(a1 as u32, 8);
    for list in [&idx, &alpha] {
        for (i, k) in list.iter().enumerate() {
            o.put(*k as u32, if i == 0 { 1 } else { 2 });
        }
    }
    (o.0, err + err_a)
}

/// One 4x4 block.
pub fn encode_block(px: &Block) -> [u8; 16] {
    let p = planes(px);
    let (six, err) = mode6(&p);
    // (An error of a few steps a texel is not worth another look.)
    if err > 256.0 && px.iter().any(|p| p[3] != px[0][3]) {
        let (five, err5) = mode5(&p);
        if err5 < err {
            return five.to_le_bytes();
        }
    }
    six.to_le_bytes()
}

/// Bytes of a `width` x `height` image.
pub fn size(width: u32, height: u32) -> usize {
    width.div_ceil(4) as usize * height.div_ceil(4) as usize * 16
}

/// Rows of texels to decode and encode in one go when a texture is split
/// between threads: 128 or a little more, ending a block of both kinds
/// (`block_h` rows high there, 4 here).
pub fn band_rows(block_h: u32) -> u32 {
    let both = if block_h.is_multiple_of(4) {
        block_h
    } else if block_h.is_multiple_of(2) {
        block_h * 2
    } else {
        block_h * 4
    };
    128u32.next_multiple_of(both)
}

/// RGBA8 (row-major) into BC7 blocks; the last column and row are repeated
/// where the size is no multiple of 4.
pub fn encode_image(rgba: &[u8], width: u32, height: u32, out: &mut [u8]) {
    let (w, h) = (width as usize, height as usize);
    let cols = w.div_ceil(4);
    let (texels, _) = rgba.as_chunks::<4>();
    for (i, block) in out.as_chunks_mut::<16>().0.iter_mut().enumerate() {
        let (bx, by) = (i % cols * 4, i / cols * 4);
        let px: Block = std::array::from_fn(|k| {
            let (x, y) = ((bx + k % 4).min(w - 1), (by + k / 4).min(h - 1));
            texels.get(y * w + x).copied().unwrap_or_default()
        });
        *block = encode_block(&px);
    }
}

/// What a GPU makes of a block in one of the two modes.
#[cfg(test)]
pub fn decode_block(b: &[u8; 16]) -> Block {
    let v = u128::from_le_bytes(*b);
    let mut at = 0;
    let mut get = |n: u32| {
        let r = (v >> at) as u32 & ((1u32 << n) - 1);
        at += n;
        r as i32
    };
    let mix = |a: i32, b: i32, w: i32| (((64 - w) * a + w * b + 32) >> 6) as u8;
    if v & 0x7F == 0x40 {
        get(7);
        let mut e = [[0i32; 4]; 2];
        for c in 0..4 {
            e[0][c] = get(7);
            e[1][c] = get(7);
        }
        for end in &mut e {
            let p = get(1);
            end.iter_mut().for_each(|q| *q = *q * 2 + p);
        }
        std::array::from_fn(|i| {
            let w = W4[get(if i == 0 { 3 } else { 4 }) as usize];
            std::array::from_fn(|c| mix(e[0][c], e[1][c], w))
        })
    } else {
        assert_eq!(v & 0x3F, 0x20, "mode 5 or 6");
        get(8);
        let mut e = [[0i32; 4]; 2];
        for c in 0..3 {
            for end in &mut e {
                let q = get(7);
                end[c] = q << 1 | q >> 6;
            }
        }
        (e[0][3], e[1][3]) = (get(8), get(8));
        let mut read = || -> [i32; 16] { std::array::from_fn(|i| W2[get(if i == 0 { 1 } else { 2 }) as usize]) };
        let (rgb, a) = (read(), read());
        std::array::from_fn(|i| std::array::from_fn(|c| mix(e[0][c], e[1][c], if c == 3 { a[i] } else { rgb[i] })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worst(px: &Block) -> i32 {
        let got = decode_block(&encode_block(px));
        (0..16).flat_map(|i| (0..4).map(move |c| (i, c))).map(|(i, c)| (got[i][c] as i32 - px[i][c] as i32).abs()).max().unwrap()
    }

    #[test]
    fn plain_blocks_come_back() {
        for p in [[0, 0, 0, 0], [255; 4], [12, 200, 77, 255], [90, 1, 254, 128]] {
            assert!(worst(&[p; 16]) <= 1, "{p:?}");
        }
        // Opaque stays opaque, and cut-out stays cut out.
        for a in [0, 255] {
            assert!(decode_block(&encode_block(&[[31, 61, 90, a]; 16])).iter().all(|p| p[3] == a));
        }
    }

    #[test]
    fn a_ramp_is_near_exact_whichever_way_it_runs() {
        for flip in [false, true] {
            let px: Block = std::array::from_fn(|i| {
                let t = if flip { 15 - i } else { i } as u8;
                [t * 10, 255 - t * 8, 40 + t * 3, 255 - t]
            });
            assert!(worst(&px) <= 3);
        }
    }

    #[test]
    fn a_cut_out_edge_keeps_its_colours() {
        // Colour from top to bottom, alpha cut from left to right.
        let px: Block = std::array::from_fn(|i| [40 + 50 * (i / 4) as u8, 60, 20, if i % 4 < 2 { 0 } else { 255 }]);
        let got = decode_block(&encode_block(&px));
        assert!((0..16).all(|i| got[i][3] == px[i][3]));
        assert!(worst(&px) <= 4);
    }

    #[test]
    fn bands_end_whole_blocks() {
        for h in [4, 5, 6, 8, 10, 12] {
            let b = band_rows(h);
            assert!(b >= 128 && b <= 148 && b % h == 0 && b % 4 == 0, "{h}: {b}");
        }
    }

    #[test]
    fn an_image_of_odd_size_is_whole() {
        let rgba: Vec<u8> = (0..5 * 6).flat_map(|i| [(i * 8) as u8, 100, 50, 255]).collect();
        let mut out = vec![0; size(5, 6)];
        encode_image(&rgba, 5, 6, &mut out);
        assert_eq!(out.len(), 4 * 16);
        let last = decode_block(out[48..].try_into().unwrap());
        // Texel (4, 4) of the image, then its last column again.
        assert!((last[0][0] as i32 - (4 * 5 + 4) * 8).abs() <= 2);
        assert_eq!(last[0], last[1]);
    }
}
