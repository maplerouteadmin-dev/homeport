//! Free ranges of one block of GPU memory, for buffers placed side by side
//! in it (`Backend::make_mirror`): a driver allocation per pool copy cost
//! ~0.4 ms each on a PC (1 ms on two cores), and a scene load makes about
//! a hundred of them in one frame (Skyward Sword HD's file select).

/// First fit over sorted free ranges, merged again when freed.
pub struct Ranges {
    free: Vec<(u64, u64)>,
}

impl Ranges {
    pub fn new(size: u64) -> Self {
        Ranges { free: vec![(0, size)] }
    }

    /// The offset of `size` free bytes at a multiple of `align` (a power
    /// of two), taken out of the free ranges.
    pub fn alloc(&mut self, size: u64, align: u64) -> Option<u64> {
        let align = align.max(1);
        for i in 0..self.free.len() {
            let (s, n) = self.free[i];
            let at = s.next_multiple_of(align);
            if at + size > s + n {
                continue;
            }
            let (before, after) = (at - s, s + n - (at + size));
            match (before, after) {
                (0, 0) => {
                    self.free.remove(i);
                }
                (0, _) => self.free[i] = (at + size, after),
                (_, 0) => self.free[i] = (s, before),
                _ => {
                    self.free[i] = (s, before);
                    self.free.insert(i + 1, (at + size, after));
                }
            }
            return Some(at);
        }
        None
    }

    /// Gives [offset, offset + size) back.
    pub fn free(&mut self, offset: u64, size: u64) {
        let i = self.free.partition_point(|&(s, _)| s < offset);
        self.free.insert(i, (offset, size));
        // Merge with the next, then with the previous.
        if i + 1 < self.free.len() && offset + size == self.free[i + 1].0 {
            self.free[i].1 += self.free[i + 1].1;
            self.free.remove(i + 1);
        }
        if i > 0 && self.free[i - 1].0 + self.free[i - 1].1 == offset {
            self.free[i - 1].1 += self.free[i].1;
            self.free.remove(i);
        }
    }

    /// Bytes free in all.
    #[cfg(test)]
    pub fn free_bytes(&self) -> u64 {
        self.free.iter().map(|r| r.1).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::Ranges;

    #[test]
    fn alloc_align_free_merge() {
        let mut r = Ranges::new(1024);
        let a = r.alloc(100, 1).unwrap();
        assert_eq!(a, 0);
        let b = r.alloc(100, 256).unwrap();
        assert_eq!(b, 256);
        let c = r.alloc(156, 1).unwrap();
        assert_eq!(c, 100);
        assert_eq!(r.free_bytes(), 1024 - 356);
        assert!(r.alloc(1024, 1).is_none());
        r.free(b, 100);
        r.free(a, 100);
        r.free(c, 156);
        assert_eq!(r.free.len(), 1);
        assert_eq!(r.alloc(1024, 1), Some(0));
        assert_eq!(r.alloc(1, 1), None);
    }

    #[test]
    fn fills_gaps() {
        let mut r = Ranges::new(4096);
        let xs: Vec<u64> = (0..16).map(|_| r.alloc(256, 256).unwrap()).collect();
        assert!(r.alloc(1, 1).is_none());
        for x in xs.iter().step_by(2) {
            r.free(*x, 256);
        }
        assert_eq!(r.free.len(), 8);
        assert!(r.alloc(512, 1).is_none());
        for x in xs.iter().skip(1).step_by(2) {
            r.free(*x, 256);
        }
        assert_eq!(r.free, vec![(0, 4096)]);
    }
}
