//! The game's memory image (swrc_image.bin), whole or packed.
//!
//! `swrc recomp` writes the image as the bytes the program is loaded from.
//! A program with gigabytes of zero-filled memory in its middle (Super Mario
//! Galaxy: 3 GB between its code and its libraries) gets a packed file
//! instead: the pieces that hold something, each with its place. Its zero
//! pages are never read, copied or touched: memory the game maps is zero
//! already.
//!
//! Packed file: "SWRCIMG\x01", the image's size, the number of pieces, then
//! for each piece its offset and length (all u64, little endian), then the
//! pieces' bytes in the same order. Anything else is a whole image.

/// What a packed image file starts with (not valid ARM64 code, which a whole
/// image starts with).
pub const PACKED_MAGIC: &[u8; 8] = b"SWRCIMG\x01";

pub struct Image {
    size: u64,
    /// Offset in the image and bytes, in order, not overlapping.
    parts: Vec<(u64, Vec<u8>)>,
}

impl Image {
    /// From the file's bytes. A whole image is kept as it is (no copy).
    pub fn parse(bytes: Vec<u8>) -> Result<Image, String> {
        if !bytes.starts_with(PACKED_MAGIC) {
            return Ok(Image { size: bytes.len() as u64, parts: vec![(0, bytes)] });
        }
        let bad = || "swrc_image.bin is damaged (prepare the game again)".to_string();
        let u = |at: usize| bytes.get(at..at + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).ok_or_else(bad);
        let (size, count) = (u(8)?, u(16)? as usize);
        let mut data = count.checked_mul(16).and_then(|n| n.checked_add(24)).filter(|n| *n <= bytes.len()).ok_or_else(bad)?;
        let mut parts = Vec::with_capacity(count);
        let mut end = 0;
        for i in 0..count {
            let (off, len) = (u(24 + i * 16)?, u(32 + i * 16)? as usize);
            let stop = off.checked_add(len as u64).filter(|s| off >= end && *s <= size).ok_or_else(bad)?;
            let piece = data.checked_add(len).and_then(|e| bytes.get(data..e)).ok_or_else(bad)?;
            parts.push((off, piece.to_vec()));
            (data, end) = (data + len, stop);
        }
        Ok(Image { size, parts })
    }

    /// The image's size in memory.
    pub fn len(&self) -> u64 {
        self.size
    }

    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    /// The whole image's bytes, when the file held it whole.
    pub fn whole(&self) -> Option<&[u8]> {
        match self.parts.as_slice() {
            [(0, b)] if b.len() as u64 == self.size => Some(b),
            _ => None,
        }
    }

    /// The bytes the image holds in `[from, to)`: each run with its offset.
    /// What lies between the runs is zero.
    pub fn runs(&self, from: u64, to: u64) -> impl Iterator<Item = (u64, &[u8])> {
        self.parts.iter().filter_map(move |(off, b)| {
            let (lo, hi) = ((*off).max(from), (off + b.len() as u64).min(to));
            (lo < hi).then(|| (lo, &b[(lo - off) as usize..(hi - off) as usize]))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packed(size: u64, parts: &[(u64, &[u8])]) -> Vec<u8> {
        let mut f = PACKED_MAGIC.to_vec();
        f.extend(size.to_le_bytes());
        f.extend((parts.len() as u64).to_le_bytes());
        for (off, b) in parts {
            f.extend(off.to_le_bytes());
            f.extend((b.len() as u64).to_le_bytes());
        }
        for (_, b) in parts {
            f.extend(*b);
        }
        f
    }

    #[test]
    fn a_whole_image_is_one_run() {
        let i = Image::parse(vec![1, 2, 3, 4, 5]).unwrap();
        assert_eq!(i.len(), 5);
        assert_eq!(i.whole(), Some(&[1u8, 2, 3, 4, 5][..]));
        assert_eq!(i.runs(1, 4).collect::<Vec<_>>(), [(1, &[2u8, 3, 4][..])]);
        assert_eq!(i.runs(5, 9).count(), 0);
    }

    #[test]
    fn a_packed_image_gives_its_pieces_where_they_lie() {
        let i = Image::parse(packed(0x3000, &[(0, &[1, 2, 3, 4]), (0x2000, &[9, 8, 7])])).unwrap();
        assert_eq!(i.len(), 0x3000);
        assert_eq!(i.whole(), None);
        assert_eq!(i.runs(0, 0x3000).collect::<Vec<_>>(), [(0, &[1u8, 2, 3, 4][..]), (0x2000, &[9u8, 8, 7][..])]);
        // A range is cut to the pieces inside it; the zero pages between give nothing.
        assert_eq!(i.runs(2, 0x2001).collect::<Vec<_>>(), [(2, &[3u8, 4][..]), (0x2000, &[9u8][..])]);
        assert_eq!(i.runs(0x1000, 0x2000).count(), 0);
    }

    #[test]
    fn a_damaged_packed_image_is_refused() {
        // A piece past the image's size, pieces out of order, a file cut short.
        assert!(Image::parse(packed(0x1000, &[(0xFFF, &[1, 2])])).is_err());
        assert!(Image::parse(packed(0x1000, &[(8, &[1, 2]), (4, &[3])])).is_err());
        let mut cut = packed(0x1000, &[(0, &[1, 2, 3, 4])]);
        cut.truncate(cut.len() - 2);
        assert!(Image::parse(cut).is_err());
        assert!(Image::parse(PACKED_MAGIC.to_vec()).is_err());
    }
}
