//! Finds the NRO that Mario Golf: Super Rush carries packed inside its own
//! `main` executable.
//!
//! The game's archive doesn't hold its code: `nnMain` unpacks an NRO from
//! three pieces in `main`'s data, one per thread, hands it to `nn::ro` and is
//! done. The RomFS only has the NRR that registers the NRO's SHA-256, which
//! is how a find is checked here.
//!
//! A piece is read backwards, from its end towards lower addresses:
//!
//! - Every byte is XORed with the (still masked) byte read before it, rotated
//!   right by one, with a counter that grows by the piece's step, and in the
//!   last piece with the output of a Mersenne Twister.
//! - Four unused bytes, then the unpacked size, big-endian.
//! - Groups of eight items, behind a byte whose negated bits (highest first)
//!   say what each is: 0 a literal byte, 1 a copy of earlier output.
//! - A copy is `a`, `b`: distance `a >> 4 | b << 4` (0 ends the piece) and
//!   length `a & 15`. Length 0 means one more byte plus 16; length 1 a
//!   little-endian u16 plus 0x110.
//!
//! The pieces' addresses aren't in any table (the code loads them), so they
//! are searched for: the first unpacks to an NRO header, which tells the
//! whole size; the others' sizes must add up to it.

use sha2::{Digest, Sha256};

/// The counter's step, and the Mersenne Twister's seed where one is used.
#[derive(Clone, Copy)]
struct Mask {
    step: u8,
    seed: Option<u32>,
}

/// The three pieces' masks, in the order they make up the NRO.
const PIECES: [Mask; 3] = [
    Mask { step: 13, seed: None },
    Mask { step: 14, seed: None },
    Mask { step: 15, seed: Some(0x76) },
];
/// Bytes before a piece's first item: four unused ones and its size.
const HEAD: usize = 8;
const NRO_HEADER: usize = 0x80;
const MAX_NRO: usize = 256 << 20;

/// The NRO packed in `data` (a segment of `main`) whose SHA-256 `registered`
/// has, or None.
pub fn find(data: &[u8], registered: impl Fn(&[u8; 32]) -> bool) -> Option<Vec<u8>> {
    let first = PIECES[0];
    for end in HEAD..=data.len() {
        let Some(size) = unpacked_size(data, end, first, &[0; HEAD]) else { continue };
        if !(NRO_HEADER..=MAX_NRO).contains(&size) {
            continue;
        }
        let Some(head) = unpack(data, end, first, 0x20) else { continue };
        if head.get(0x10..0x14) != Some(b"NRO0") {
            continue;
        }
        let total = u32::from_le_bytes(head[0x18..0x1c].try_into().unwrap()) as usize;
        if !(size..=MAX_NRO).contains(&total) {
            continue;
        }
        let Some(nro) = unpack(data, end, first, usize::MAX) else { continue };
        if let Some(nro) = join(data, nro, total, &PIECES[1..], &registered) {
            return Some(nro);
        }
    }
    None
}

/// `nro` continued with the pieces of `masks`, when they make it `total`
/// bytes long with a registered hash.
fn join(data: &[u8], nro: Vec<u8>, total: usize, masks: &[Mask], registered: &impl Fn(&[u8; 32]) -> bool) -> Option<Vec<u8>> {
    let Some((&mask, rest)) = masks.split_first() else {
        return (nro.len() == total && registered(&Sha256::digest(&nro).into())).then_some(nro);
    };
    let left = total.checked_sub(nro.len())?;
    let mut twister = [0; HEAD];
    if let Some(seed) = mask.seed {
        let mut t = Twister::new(seed);
        twister.fill_with(|| t.next());
    }
    for end in HEAD..=data.len() {
        // The last piece makes up all that's missing, the others a part.
        match unpacked_size(data, end, mask, &twister) {
            Some(size) if size == left || (size != 0 && size < left && !rest.is_empty()) => {}
            _ => continue,
        }
        let Some(piece) = unpack(data, end, mask, usize::MAX) else { continue };
        let joined = [nro.as_slice(), &piece].concat();
        if let Some(nro) = join(data, joined, total, rest, registered) {
            return Some(nro);
        }
    }
    None
}

/// The unpacked size a piece ending at `end` would have; `twister` is what
/// its first bytes are masked with besides.
fn unpacked_size(data: &[u8], end: usize, mask: Mask, twister: &[u8; HEAD]) -> Option<usize> {
    let b = data.get(end.checked_sub(HEAD)?..end)?;
    let mut size = 0;
    for i in 4..HEAD {
        let plain = b[HEAD - 1 - i] ^ b[HEAD - i].rotate_right(1) ^ mask.step.wrapping_mul(i as u8) ^ twister[i];
        size = size << 8 | plain as usize;
    }
    Some(size)
}

/// Unpacks the piece that ends at `end`, or (at least) its first `enough`
/// bytes. None if it isn't a whole piece.
fn unpack(data: &[u8], end: usize, mask: Mask, enough: usize) -> Option<Vec<u8>> {
    let mut r = Reader::new(data, end, mask);
    for _ in 0..4 {
        r.next()?;
    }
    let mut size = 0;
    for _ in 0..4 {
        size = size << 8 | r.next()? as usize;
    }
    let mut out = Vec::new();
    loop {
        let mut copies = r.next()?.wrapping_neg();
        for _ in 0..8 {
            if out.len() >= enough {
                return Some(out);
            }
            let copy = copies & 0x80 != 0;
            copies <<= 1;
            if !copy {
                out.push(r.next()?);
            } else {
                let (a, b) = (r.next()? as usize, r.next()? as usize);
                let distance = a >> 4 | b << 4;
                if distance == 0 {
                    return (out.len() == size).then_some(out);
                }
                let length = match a & 15 {
                    0 => r.next()? as usize + 0x10,
                    1 => r.next()? as usize + ((r.next()? as usize) << 8) + 0x110,
                    n => n,
                };
                let from = out.len().checked_sub(distance)?;
                for i in from..from + length {
                    out.push(out[i]);
                }
            }
            if out.len() > size {
                return None;
            }
        }
    }
}

/// Reads a piece's bytes, unmasked.
struct Reader<'a> {
    left: &'a [u8],
    previous: u8,
    counter: u8,
    step: u8,
    twister: Option<Twister>,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8], end: usize, mask: Mask) -> Self {
        Reader {
            left: &data[..end],
            previous: 0,
            counter: 0,
            step: mask.step,
            twister: mask.seed.map(Twister::new),
        }
    }

    fn next(&mut self) -> Option<u8> {
        let (&byte, left) = self.left.split_last()?;
        self.left = left;
        let mut plain = byte ^ self.previous.rotate_right(1) ^ self.counter;
        if let Some(t) = &mut self.twister {
            plain ^= t.next();
        }
        self.previous = byte;
        self.counter = self.counter.wrapping_add(self.step);
        Some(plain)
    }
}

/// MT19937, of whose numbers only the low bytes are used.
struct Twister {
    state: [u32; 624],
    at: usize,
}

impl Twister {
    fn new(seed: u32) -> Self {
        let mut state = [seed; 624];
        for i in 1..state.len() {
            let p = state[i - 1];
            state[i] = (p ^ p >> 30).wrapping_mul(1_812_433_253).wrapping_add(i as u32);
        }
        Twister { state, at: 0 }
    }

    fn next(&mut self) -> u8 {
        let (i, s) = (self.at, &mut self.state);
        let y = s[i] & 0x8000_0000 | s[(i + 1) % 624] & 0x7fff_ffff;
        s[i] = s[(i + 397) % 624] ^ y >> 1 ^ (y & 1) * 0x9908_b0df;
        self.at = (i + 1) % 624;
        let mut y = s[i];
        y ^= y >> 11;
        y ^= y << 7 & 0x9d2c_5680;
        y ^= y << 15 & 0xefc6_0000;
        (y ^ y >> 18) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One item of a piece: a literal byte, or a copy (distance, length).
    enum Item {
        Byte(u8),
        Copy(usize, usize),
    }

    /// The piece (lowest address first) that unpacks to `items`.
    fn pack(items: &[Item], mask: Mask) -> Vec<u8> {
        let mut size = 0;
        let mut coded: Vec<(bool, Vec<u8>)> = Vec::new();
        for item in items {
            match *item {
                Item::Byte(b) => {
                    size += 1;
                    coded.push((false, vec![b]));
                }
                Item::Copy(distance, length) => {
                    size += length;
                    let mut c = vec![(distance << 4) as u8, (distance >> 4) as u8];
                    match length {
                        2..=15 => c[0] |= length as u8,
                        16..=271 => c.push((length - 16) as u8),
                        _ => {
                            c[0] |= 1;
                            c.extend(((length - 0x110) as u16).to_le_bytes());
                        }
                    }
                    coded.push((true, c));
                }
            }
        }
        coded.push((true, vec![0, 0]));
        let mut plain = vec![9, 9, 9, 9];
        plain.extend((size as u32).to_be_bytes());
        for group in coded.chunks(8) {
            let bits = group.iter().enumerate().fold(0u8, |b, (i, (copy, _))| b | (*copy as u8) << (7 - i));
            plain.push(bits.wrapping_neg());
            plain.extend(group.iter().flat_map(|(_, c)| c));
        }
        let mut twister = mask.seed.map(Twister::new);
        let (mut previous, mut counter) = (0u8, 0u8);
        let mut out: Vec<u8> = plain
            .into_iter()
            .map(|p| {
                previous = p ^ previous.rotate_right(1) ^ counter ^ twister.as_mut().map_or(0, Twister::next);
                counter = counter.wrapping_add(mask.step);
                previous
            })
            .collect();
        out.reverse();
        out
    }

    fn bytes(b: &[u8]) -> Vec<Item> {
        b.iter().map(|b| Item::Byte(*b)).collect()
    }

    /// Made-up data with a packed NRO in it, and that NRO.
    fn sample() -> (Vec<u8>, Vec<u8>) {
        // 0x100 bytes of header and code, a 600-byte copy of them, 5 and 40
        // bytes more.
        let mut nro: Vec<u8> = (0..0x100u32).map(|i| (i * 7) as u8).collect();
        nro[0x10..0x14].copy_from_slice(b"NRO0");
        nro[0x18..0x1c].copy_from_slice(&(0x100 + 600 + 5 + 40u32).to_le_bytes());
        let first = bytes(&nro);
        let mut second = bytes(&nro[..0x30]);
        second.push(Item::Copy(0x30, 600 - 0x30));
        let mut third = bytes(b"abc");
        third.extend([Item::Copy(3, 2), Item::Copy(5, 40)]);
        for i in 0..600 {
            nro.push(nro[i % 0x30]);
        }
        nro.extend((0..45).map(|i| b"abcab"[i % 5]));

        let mut data: Vec<u8> = (0..500u32).map(|i| (i * i >> 3) as u8).collect();
        for (items, mask) in [(first, PIECES[0]), (second, PIECES[1]), (third, PIECES[2])] {
            data.extend(pack(&items, mask));
        }
        data.extend([0x55; 100]);
        (data, nro)
    }

    #[test]
    fn twister_is_mt19937() {
        // The reference generator's first numbers for its default seed, 5489:
        // 3499211612, 581869302, 3890346734, 3586334585.
        let mut t = Twister::new(5489);
        let got: Vec<u8> = (0..4).map(|_| t.next()).collect();
        assert_eq!(got, [3499211612u32, 581869302, 3890346734, 3586334585].map(|v| v as u8));
    }

    #[test]
    fn finds_and_joins_the_pieces() {
        let (data, nro) = sample();
        let hash: [u8; 32] = Sha256::digest(&nro).into();
        assert_eq!(find(&data, |h| *h == hash).unwrap(), nro);
    }

    #[test]
    fn rejects_unregistered_and_damaged_data() {
        let (mut data, nro) = sample();
        assert!(find(&data, |_| false).is_none());
        let hash: [u8; 32] = Sha256::digest(&nro).into();
        data[600] ^= 1;
        assert!(find(&data, |h| *h == hash).is_none());
        assert!(find(&[], |_| true).is_none());
    }

    #[test]
    fn copies_before_the_start_and_cut_pieces_are_errors() {
        let mask = PIECES[2];
        let bad = pack(&[Item::Byte(1), Item::Copy(2, 4)], mask);
        assert!(unpack(&bad, bad.len(), mask, usize::MAX).is_none());
        let good = pack(&[Item::Byte(1), Item::Copy(1, 300)], mask);
        assert_eq!(unpack(&good, good.len(), mask, usize::MAX).unwrap(), [1; 301]);
        assert!(unpack(&good[1..], good.len() - 1, mask, usize::MAX).is_none());
    }
}
