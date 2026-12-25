//! Buffer updates in GPU order (nvnCommandBufferUpdateUniformBuffer) that
//! don't end the render pass.
//!
//! Unity updates its constants between draws. As vkCmdUpdateBuffer into
//! guest memory, each one ended the render pass, with a full barrier before
//! and after it: Shining Pearl made 536 passes of 555 draws. Vulkan has no
//! buffer writes inside a pass, so here an update is kept back:
//!
//! - its bytes are noted here, newest over older ones (`Deferred`);
//! - a draw whose uniform buffer meets noted bytes gets a copy of the buffer
//!   as it is at that point of the command stream, in the submission's
//!   upload memory (`Backend::updated_uniform`). Draws before the update
//!   were given guest memory or an earlier copy, and keep it;
//! - guest memory gets the newest bytes, all updates in one go outside a
//!   pass, before anything else can read or write them there
//!   (`Backend::flush_updates`): copies, dispatches, image transfers, every
//!   end of rendering with a barrier, a draw that reads the range as
//!   vertices, indices, arguments or a storage buffer, and at the latest the
//!   end of the submission, so before any fence the title waits for.
//!
//! What a partly updated uniform buffer holds outside the updates is read
//! from guest memory by the CPU, with the updates flushed before that the
//! GPU has not finished yet over it (`Landing`). Where some other GPU write
//! may still be on its way there, the updates are flushed and the buffer is
//! read in place instead.
//!
//! The barriers that used to come with every update also ordered draws that
//! write a storage buffer and draws that read it; `Backend::order_storage`
//! ends the pass for those.
//!
//! Per game (`set_kept_updates`, quirks.rs). SWRC_KEEP_UPDATES=1/0: on/off
//! for any title.

use ash::vk;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

static KEPT: AtomicBool = AtomicBool::new(false);

pub fn set_kept_updates(on: bool) {
    KEPT.store(on, Ordering::Relaxed);
}

pub fn kept_updates() -> bool {
    static FORCED: std::sync::LazyLock<Option<bool>> = std::sync::LazyLock::new(|| match crate::envs::var("SWRC_KEEP_UPDATES") {
        Some("1") => Some(true),
        Some("0") => Some(false),
        _ => None,
    });
    (*FORCED).unwrap_or_else(|| KEPT.load(Ordering::Relaxed))
}

/// Noted bytes at which they are flushed (a title updating the same ranges
/// all frame inside one pass).
pub(super) const MAX_NOTED: usize = 4 << 20;

/// A guest range with noted bytes: where they are in `Deferred::bytes`,
/// where the range is on the GPU, and the update they came with.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Noted {
    end: u64,
    at: usize,
    buffer: vk::Buffer,
    offset: u64,
    serial: u64,
}

/// Updates not yet in guest memory: disjoint ranges by address, each with
/// the newest bytes.
#[derive(Default)]
pub(super) struct Deferred {
    ranges: BTreeMap<u64, Noted>,
    bytes: Vec<u8>,
    serial: u64,
    /// Copies bound for uniform buffers, by guest range: with the newest
    /// update they hold.
    copies: crate::fasthash::FastMap<(u64, u64), Copied>,
}

/// A uniform buffer's copy: the newest update it holds, where it is, and
/// for one partly from guest memory the CPU write count when it was read.
#[derive(Clone, Copy)]
struct Copied {
    serial: u64,
    buffer: vk::Buffer,
    offset: u64,
    writes: Option<u64>,
}

/// One piece for guest memory: (buffer, offset, bytes).
pub(super) type Piece<'a> = (vk::Buffer, u64, &'a [u8]);

impl Deferred {
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub fn noted(&self) -> usize {
        self.bytes.len()
    }

    /// Notes `data` for guest `addr`, which is at `offset` in `buffer`, over
    /// what was noted there before.
    pub fn add(&mut self, addr: u64, data: &[u8], buffer: vk::Buffer, offset: u64) {
        let end = addr + data.len() as u64;
        if data.is_empty() {
            return;
        }
        // An older range starting below: its part below stays, and its part
        // above when the new one lies inside it.
        if let Some((&a, &r)) = self.ranges.range(..addr).next_back()
            && r.end > addr
        {
            self.ranges.get_mut(&a).unwrap().end = addr;
            if r.end > end {
                self.ranges.insert(end, r.from(a, end));
            }
        }
        // Those starting inside: only what reaches past the end stays.
        while let Some((&a, &r)) = self.ranges.range(addr..end).next() {
            self.ranges.remove(&a);
            if r.end > end {
                self.ranges.insert(end, r.from(a, end));
            }
        }
        self.serial += 1;
        let at = self.bytes.len();
        self.bytes.extend_from_slice(data);
        self.ranges.insert(
            addr,
            Noted {
                end,
                at,
                buffer,
                offset,
                serial: self.serial,
            },
        );
    }

    /// The ranges meeting [addr, end), in order.
    fn meeting(&self, addr: u64, end: u64) -> impl Iterator<Item = (u64, &Noted)> {
        // (They are disjoint: only the last one starting at or below `addr`
        // can reach it from below.)
        let from = self.ranges.range(..=addr).next_back().filter(|(_, r)| r.end > addr).map_or(addr, |(a, _)| *a);
        self.ranges.range(from..end.max(from)).map(|(a, r)| (*a, r))
    }

    /// Whether any noted byte is in [addr, addr + size).
    pub fn meets(&self, addr: u64, size: u64) -> bool {
        size != 0 && !self.ranges.is_empty() && self.meeting(addr, addr.saturating_add(size)).next().is_some()
    }

    /// Whether `ok` holds for each part of [addr, addr + size) without noted
    /// bytes, given as (address, size).
    pub fn gaps(&self, addr: u64, size: u64, mut ok: impl FnMut(u64, u64) -> bool) -> bool {
        let end = addr + size;
        let mut at = addr;
        for (a, r) in self.meeting(addr, end) {
            if a > at && !ok(at, a - at) {
                return false;
            }
            at = r.end;
        }
        at >= end || ok(at, end - at)
    }

    /// Writes the noted bytes in [addr, addr + out.len()) over `out`.
    pub fn over(&self, addr: u64, out: &mut [u8]) {
        let end = addr + out.len() as u64;
        for (a, r) in self.meeting(addr, end) {
            let (s, e) = (a.max(addr), r.end.min(end));
            let from = r.at + (s - a) as usize;
            let n = (e - s) as usize;
            out[(s - addr) as usize..][..n].copy_from_slice(&self.bytes[from..from + n]);
        }
    }

    /// The copy made for uniform buffer [addr, addr + size), if no update
    /// touched it since, nor the CPU what came from guest memory.
    pub fn copy(&self, addr: u64, size: u64) -> Option<(vk::Buffer, u64)> {
        let c = self.copies.get(&(addr, size))?;
        let same = self.meeting(addr, addr + size).all(|(_, r)| r.serial <= c.serial)
            && c.writes.is_none_or(|n| crate::memory::unwritten_since(addr, size, n));
        same.then_some((c.buffer, c.offset))
    }

    /// `writes`: see `Copied`.
    pub fn remember_copy(&mut self, addr: u64, size: u64, (buffer, offset): (vk::Buffer, u64), writes: Option<u64>) {
        let serial = self.serial;
        self.copies.insert((addr, size), Copied { serial, buffer, offset, writes });
    }

    /// The pieces to write to guest memory: disjoint, touching ones that are
    /// also neighbours in the notes joined.
    pub fn pieces(&self) -> Vec<Piece<'_>> {
        let mut out: Vec<(vk::Buffer, u64, usize, usize)> = Vec::with_capacity(self.ranges.len());
        for (a, r) in &self.ranges {
            let n = (r.end - a) as usize;
            match out.last_mut() {
                Some((b, o, at, len)) if *b == r.buffer && *o + *len as u64 == r.offset && *at + *len == r.at => *len += n,
                _ => out.push((r.buffer, r.offset, r.at, n)),
            }
        }
        out.into_iter().map(|(b, o, at, n)| (b, o, &self.bytes[at..at + n])).collect()
    }

    /// The guest ranges noted, as (start, end).
    pub fn guest_ranges(&self) -> impl Iterator<Item = (u64, u64)> {
        self.ranges.iter().map(|(a, r)| (*a, r.end))
    }

    /// Forgets everything (it is in guest memory now), keeping the memory.
    pub fn clear(&mut self) {
        self.ranges.clear();
        self.bytes.clear();
        self.copies.clear();
    }
}

impl Noted {
    /// The part of this range (starting at `a`) from `to` on.
    fn from(&self, a: u64, to: u64) -> Noted {
        Noted {
            at: self.at + (to - a) as usize,
            offset: self.offset + (to - a),
            ..*self
        }
    }
}

/// GPU writes to guest memory that may not have happened yet: updates
/// flushed, with their bytes, until the GPU is done with the submission they
/// are in; and where other commands write, for a few submissions.
#[derive(Default)]
pub(super) struct Landing {
    /// (The submission's timeline value, the updates), oldest first.
    flushed: std::collections::VecDeque<(u64, Deferred)>,
    spare: Vec<Deferred>,
    /// Range -> submission that last wrote it, and the longest range.
    others: BTreeMap<(u64, u64), u64>,
    longest: u64,
}

/// Submissions after which another command's write has surely happened (a
/// slot is waited for before it is used again).
const OTHERS_KEPT: u64 = super::backend::SLOTS as u64 + 1;

impl Landing {
    /// Keeps `d`, written to guest memory in submission `value`; an empty
    /// one to go on with.
    pub fn keep(&mut self, value: u64, d: Deferred) -> Deferred {
        self.flushed.push_back((value, d));
        self.spare.pop().unwrap_or_default()
    }

    /// The GPU has finished submission `value`: what it wrote is read from
    /// guest memory from now on (the CPU may have written there since).
    pub fn done(&mut self, value: u64) {
        while self.flushed.front().is_some_and(|(v, _)| *v <= value) {
            let (_, mut d) = self.flushed.pop_front().unwrap();
            d.clear();
            if self.spare.len() < 16 {
                self.spare.push(d);
            }
        }
    }

    /// How many flushes are still on their way.
    pub fn kept(&self) -> usize {
        self.flushed.len()
    }

    /// Whether an update still on its way meets [addr, addr + size).
    pub fn meets(&self, addr: u64, size: u64) -> bool {
        self.flushed.iter().any(|(_, d)| d.meets(addr, size))
    }

    /// The updates still on their way over `out`, guest memory at `addr`.
    pub fn over(&self, addr: u64, out: &mut [u8]) {
        for (_, d) in &self.flushed {
            d.over(addr, out);
        }
    }

    /// Submission `submit` writes [addr, addr + size) by another command.
    pub fn other(&mut self, addr: u64, size: u64, submit: u64) {
        if self.others.len() >= 4096 {
            self.others.retain(|_, s| *s + OTHERS_KEPT > submit);
            self.longest = self.others.keys().map(|k| k.1).max().unwrap_or(0);
        }
        self.others.insert((addr, size), submit);
        self.longest = self.longest.max(size);
    }

    /// Whether such a write may still be on its way at submission `submit`.
    pub fn other_pending(&self, addr: u64, size: u64, submit: u64) -> bool {
        let end = addr + size;
        self.others
            .range((addr.saturating_sub(self.longest), 0)..(end, 0))
            .any(|(&(a, n), &s)| a + n > addr && s + OTHERS_KEPT > submit)
    }
}

/// Why render passes ended (SWRC_PASSLOG=1): the place in the code that
/// ended them, with a count, and what became of buffer updates.
#[derive(Default)]
pub struct PassLog {
    pub ends: std::collections::HashMap<(&'static str, u32), u64>,
    /// Updates that came, their bytes; flushes, and pieces written by them.
    pub updates: u64,
    pub update_bytes: u64,
    pub flushes: u64,
    pub pieces: u64,
    /// Uniform buffers bound as copies: made whole from updates, partly from
    /// guest memory, and found again.
    pub whole: u64,
    pub partial: u64,
    pub again: u64,
    /// Flushes a draw asked for, reading noted bytes: as a storage buffer,
    /// as geometry or arguments, or next to a GPU write still on its way.
    pub storage: u64,
    pub geometry: u64,
    pub unsure: u64,
    /// Draws that write a storage buffer, and draws the pass ended for to
    /// keep the order around one (`Backend::order_storage`).
    pub writers: u64,
    pub ordered: u64,
}

pub fn pass_log() -> bool {
    crate::env_flag!("SWRC_PASSLOG")
}

impl PassLog {
    pub fn end(&mut self, at: &'static std::panic::Location<'static>) {
        *self.ends.entry((at.file(), at.line())).or_default() += 1;
    }

    /// The counts since the last call, per frame.
    pub fn report(&mut self, frames: u64) -> String {
        let l = std::mem::take(self);
        let per = |n: u64| n as f64 / frames as f64;
        let mut ends: Vec<_> = l.ends.into_iter().collect();
        ends.sort_by_key(|e| std::cmp::Reverse(e.1));
        let ends: Vec<String> = ends
            .iter()
            .take(12)
            .map(|((f, n), c)| format!("{}:{n} {:.1}", f.rsplit(['/', '\\']).next().unwrap_or(f), per(*c)))
            .collect();
        format!(
            "pass ends per frame by place: {}; buffer updates {:.1} ({:.0} bytes), flushes {:.1} ({:.1} pieces); uniform copies {:.1} whole, {:.1} partial, {:.1} found again; draws flushing for storage {:.1}, geometry {:.1}, GPU writes nearby {:.1}; draws writing storage {:.2}, passes ended for their order {:.2}",
            ends.join(", "),
            per(l.updates),
            per(l.update_bytes),
            per(l.flushes),
            per(l.pieces),
            per(l.whole),
            per(l.partial),
            per(l.again),
            per(l.storage),
            per(l.geometry),
            per(l.unsure),
            per(l.writers),
            per(l.ordered)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash::vk::Handle;

    const BASE: u64 = 0x1000;

    fn buf(n: u64) -> vk::Buffer {
        vk::Buffer::from_raw(n)
    }

    fn add(d: &mut Deferred, addr: u64, data: &[u8]) {
        d.add(addr, data, buf(1), addr - BASE);
    }

    fn read(d: &Deferred, addr: u64, n: usize) -> Vec<u8> {
        let mut out = vec![0xEE; n];
        d.over(addr, &mut out);
        out
    }

    #[test]
    fn the_newest_bytes_win() {
        let mut d = Deferred::default();
        add(&mut d, BASE + 8, &[1; 16]);
        // Inside, over the start, over the end.
        add(&mut d, BASE + 12, &[2; 4]);
        add(&mut d, BASE + 4, &[3; 8]);
        add(&mut d, BASE + 20, &[4; 8]);
        let e = 0xEE;
        assert_eq!(
            read(&d, BASE, 32),
            [e, e, e, e, 3, 3, 3, 3, 3, 3, 3, 3, 2, 2, 2, 2, 1, 1, 1, 1, 4, 4, 4, 4, 4, 4, 4, 4, e, e, e, e]
        );
        // One over everything.
        add(&mut d, BASE, &[9; 32]);
        assert_eq!(read(&d, BASE, 32), [9; 32]);
        assert_eq!(d.pieces().len(), 1);
    }

    #[test]
    fn ranges_that_touch_do_not_meet() {
        let mut d = Deferred::default();
        add(&mut d, BASE + 0x100, &[1; 0x100]);
        assert!(!d.meets(BASE, 0x100));
        assert!(!d.meets(BASE + 0x200, 0x100));
        assert!(!d.meets(BASE + 0x180, 0));
        assert!(d.meets(BASE, 0x101));
        assert!(d.meets(BASE + 0x1FF, 1));
        assert!(d.meets(BASE, 0x1000));
    }

    #[test]
    fn gaps_are_what_no_update_covers() {
        let mut d = Deferred::default();
        add(&mut d, BASE + 0x10, &[1; 0x10]);
        add(&mut d, BASE + 0x30, &[1; 0x10]);
        let mut gaps = Vec::new();
        assert!(d.gaps(BASE, 0x50, |a, n| {
            gaps.push((a - BASE, n));
            true
        }));
        assert_eq!(gaps, [(0, 0x10), (0x20, 0x10), (0x40, 0x10)]);
        assert!(d.gaps(BASE + 0x14, 8, |_, _| false));
        assert!(!d.gaps(BASE + 0x14, 0x20, |_, _| false));
    }

    /// A draw's copy is used again until an update touches its range.
    #[test]
    fn copies_last_until_the_next_update_there() {
        let mut d = Deferred::default();
        add(&mut d, BASE, &[1; 0x100]);
        assert_eq!(d.copy(BASE, 0x80), None);
        d.remember_copy(BASE, 0x80, (buf(7), 0x40), None);
        add(&mut d, BASE + 0x80, &[2; 0x80]);
        add(&mut d, BASE + 0x1000, &[2; 0x80]);
        assert_eq!(d.copy(BASE, 0x80), Some((buf(7), 0x40)));
        add(&mut d, BASE + 0x7C, &[3; 4]);
        assert_eq!(d.copy(BASE, 0x80), None);
        d.clear();
        assert!(d.is_empty() && d.copy(BASE, 0x80).is_none());
    }

    /// Pieces keep to one buffer, and to the bytes as they are laid out.
    #[test]
    fn pieces_join_only_neighbours() {
        let mut d = Deferred::default();
        d.add(0x1000, &[1; 8], buf(1), 0);
        d.add(0x1008, &[2; 8], buf(1), 8);
        d.add(0x1010, &[3; 8], buf(2), 0);
        let p = d.pieces();
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].0, p[0].1, p[0].2.len()), (buf(1), 0, 16));
        assert_eq!((p[1].0, p[1].1, p[1].2), (buf(2), 0, &[3u8; 8][..]));
    }

    /// Updates on their way cover guest memory in the order they were made,
    /// until their submission is done.
    #[test]
    fn updates_on_their_way_are_known_until_they_land() {
        let mut l = Landing::default();
        for (value, addr, byte) in [(1, BASE, 1u8), (2, BASE + 8, 2), (2, BASE + 12, 3)] {
            let mut d = Deferred::default();
            add(&mut d, addr, &[byte; 8]);
            assert!(l.keep(value, d).is_empty());
        }
        let read = |l: &Landing| {
            let mut out = [0u8; 24];
            l.over(BASE, &mut out);
            out
        };
        assert_eq!(read(&l), [1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 0, 0, 0, 0]);
        l.done(1);
        assert!(!l.meets(BASE, 8) && l.meets(BASE, 9));
        assert_eq!(read(&l)[..9], [0, 0, 0, 0, 0, 0, 0, 0, 2]);
        l.done(2);
        assert!(!l.meets(BASE, 24));
    }

    #[test]
    fn other_gpu_writes_are_waited_for_a_few_submissions() {
        let mut l = Landing::default();
        l.other(0x1000, 0x1000, 10);
        l.other(0x4000, 0x10, 10);
        assert!(l.other_pending(0x1FFF, 1, 10) && l.other_pending(0x1800, 4, 9 + OTHERS_KEPT));
        assert!(!l.other_pending(0x1800, 4, 10 + OTHERS_KEPT));
        assert!(!l.other_pending(0x2000, 0x2000, 10));
        for i in 0..5000u64 {
            l.other(0x10_0000 + i * 0x10, 0x10, 100);
        }
        assert!(l.others.keys().all(|k| k.0 >= 0x10_0000));
    }

    /// Random updates against plain memory: what a read sees through the
    /// notes, and what guest memory holds after a flush, are the bytes
    /// written in order.
    #[test]
    fn random_updates_read_as_if_written_at_once() {
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let size = 0x400u64;
        let mut guest = vec![0u8; size as usize];
        let mut truth = guest.clone();
        let mut d = Deferred::default();
        for i in 0..20_000u32 {
            let a = next(size / 4) * 4;
            let n = (next(32) + 1) * 4;
            let n = n.min(size - a);
            match next(20) {
                0 => {
                    let mut to: Vec<(u64, u64)> = Vec::new();
                    for (b, o, data) in d.pieces() {
                        assert_eq!(b, buf(1));
                        assert!(to.iter().all(|&(s, e)| o >= e || o + data.len() as u64 <= s));
                        to.push((o, o + data.len() as u64));
                        guest[o as usize..][..data.len()].copy_from_slice(data);
                    }
                    d.clear();
                    assert_eq!(guest, truth);
                }
                1..12 => {
                    let data: Vec<u8> = (0..n).map(|k| (i as u8).wrapping_mul(31).wrapping_add(k as u8)).collect();
                    truth[a as usize..][..n as usize].copy_from_slice(&data);
                    add(&mut d, BASE + a, &data);
                }
                _ => {
                    let mut seen = guest[a as usize..][..n as usize].to_vec();
                    d.over(BASE + a, &mut seen);
                    assert_eq!(seen, truth[a as usize..][..n as usize]);
                    if !d.meets(BASE + a, n) {
                        assert_eq!(guest[a as usize..][..n as usize], truth[a as usize..][..n as usize]);
                    }
                    let mut covered = vec![true; n as usize];
                    d.gaps(BASE + a, n, |s, len| {
                        covered[(s - BASE - a) as usize..][..len as usize].fill(false);
                        true
                    });
                    let mut mask = vec![0u8; n as usize];
                    let mut other = vec![0xFFu8; n as usize];
                    d.over(BASE + a, &mut mask);
                    d.over(BASE + a, &mut other);
                    let byte: Vec<bool> = mask.iter().zip(&other).map(|(a, b)| a == b).collect();
                    assert_eq!(covered, byte);
                }
            }
        }
    }
}
