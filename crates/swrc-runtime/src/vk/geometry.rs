//! Copies of vertex and index data kept from one submission to the next,
//! where guest memory is copied to the GPU rather than imported (AMD on
//! Linux).
//!
//! Every submission copied each mesh it draws again, because nothing said
//! whether the title had written it since: outdoors in Breath of the Wild
//! that was a quarter of the queue thread's time on a Steam Deck. The kernel
//! can say (memory.rs `texture_pages_written`): the pages of kept meshes are
//! asked about once per submission, when the first one near them is drawn
//! there, and a copy is used for as long as none of its pages was written.
//! Within a submission a copy stands whatever the title writes directly, as
//! before (what a submission draws was written before it was queued).
//!
//! A mesh is kept from its second submission on; one found written is
//! copied as before for a while, longer each time, so data the title
//! animates costs no more than it did. SWRC_NO_GEOMETRY_CACHE=1: off.

use super::backend::{Backend, SLOTS};
use crate::memory::GuestMemory;
use ash::vk;

/// Kept meshes' pages are asked about together, this much memory at a time.
const BLOCK: u64 = 2 << 20;

const ARENA: u64 = 16 << 20;
/// Memory for kept copies at most.
const MAX_BYTES: u64 = 384 << 20;
/// Submissions after which a mesh not drawn is forgotten.
const FORGET: u64 = 2048;

/// Meshes asked about, found unwritten, copied to keep, and found written
/// (SWRC_OPPROF).
pub static STATS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

struct Arena {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    ptr: *mut u8,
    size: u64,
    used: u64,
    /// Bytes of copies still in use, and the submission that freed the last.
    live: u64,
    freed: u64,
}

struct Mesh {
    /// Arena and offset of its copy.
    at: Option<(u32, u64)>,
    /// The submission it was last asked about in, and the count of the
    /// runtime's own writes then.
    checked: u64,
    writes: u64,
    /// The page watch's state when last asked (count, epoch).
    seen: Option<(u64, u64)>,
    /// Copied every time until this submission.
    skip_until: u64,
    changes: u32,
    used: u64,
}

/// The page runs of the meshes in a block of guest memory, and the
/// submission they were last asked about in.
#[derive(Default)]
struct Block {
    scanned: u64,
    runs: Vec<(u64, u64)>,
}

impl Block {
    fn holds(&self, start: u64, end: u64) -> bool {
        self.runs.iter().any(|&(s, e)| s <= start && end <= e)
    }

    /// Adds a run of pages, joined to those it touches.
    fn add(&mut self, mut start: u64, mut end: u64) {
        self.runs.retain(|&(s, e)| {
            let apart = e < start || s > end;
            if !apart {
                start = start.min(s);
                end = end.max(e);
            }
            apart
        });
        self.runs.push((start, end));
    }

    /// Asks (`scan`) about the block's runs. One that can't be answered is
    /// let go (part of it is memory the watch no longer covers: a pool moved
    /// into the GPU's memory): the rest are asked about all the same, and
    /// its meshes one by one when they are next drawn.
    fn scan(&mut self, scan: &mut impl FnMut(u64, u64) -> bool) {
        self.runs.retain(|&(s, e)| scan(s, e - s));
    }
}

/// Asks about the pages of [addr, addr + size), with those of every other
/// mesh in the same blocks the first time in submission `submit`. False: not
/// known.
fn ask(blocks: &mut crate::fasthash::FastMap<u64, Block>, addr: u64, size: u64, submit: u64, scan: &mut impl FnMut(u64, u64) -> bool) -> bool {
    let page = crate::memory::PAGE;
    let (start, end) = (addr & !(page - 1), (addr + size).next_multiple_of(page));
    for n in start / BLOCK..=(end - 1) / BLOCK {
        let (s, e) = (start.max(n * BLOCK), end.min((n + 1) * BLOCK));
        let b = blocks.entry(n).or_default();
        if b.scanned != submit {
            b.scanned = submit;
            b.scan(scan);
        }
        if !b.holds(s, e) {
            if !scan(s, e - s) {
                return false;
            }
            b.add(s, e);
        }
    }
    true
}

/// A kept copy found in this submission, beside the big table (whose every
/// look-up misses the CPU's caches; most meshes are drawn again soon, for
/// the next pass or the next material).
#[derive(Clone, Copy, Default)]
struct Recent {
    addr: u64,
    size: u64,
    submit: u64,
    writes: u64,
    buffer: vk::Buffer,
    off: u64,
}

const RECENT: usize = 1024;

pub struct GeometryCache {
    recent: Box<[Recent; RECENT]>,
    blocks: crate::fasthash::FastMap<u64, Block>,
    meshes: crate::fasthash::FastMap<(u64, u64), Mesh>,
    arenas: Vec<Arena>,
    current: usize,
    bytes: u64,
    swept: u64,
}

impl Default for GeometryCache {
    fn default() -> GeometryCache {
        GeometryCache {
            recent: Box::new([Recent::default(); RECENT]),
            blocks: Default::default(),
            meshes: Default::default(),
            arenas: Vec::new(),
            current: 0,
            bytes: 0,
            swept: 0,
        }
    }
}

impl GeometryCache {
    fn free(&mut self, at: Option<(u32, u64)>, size: u64, submit: u64) {
        if let Some((a, _)) = at {
            let a = &mut self.arenas[a as usize];
            a.live -= size;
            a.freed = submit;
        }
    }

    /// Room for `size` bytes: (arena, offset).
    fn room(&mut self, dev: &super::Device, size: u64, submit: u64) -> Option<(u32, u64)> {
        let fits = |a: &Arena| a.used.next_multiple_of(256) + size <= a.size;
        if !self.arenas.get(self.current).is_some_and(fits) {
            // One nothing uses any more (the GPU included), or a new one.
            let free = self
                .arenas
                .iter()
                .position(|a| a.live == 0 && a.size >= size && submit > a.freed + SLOTS as u64 + 1);
            self.current = match free {
                Some(i) => {
                    self.arenas[i].used = 0;
                    i
                }
                None => {
                    let want = ARENA.max(size);
                    if self.bytes + want > MAX_BYTES {
                        return None;
                    }
                    let (buffer, memory, ptr) = super::draw::Resources::host_buffer(dev, want, super::draw::Resources::USAGE).ok()?;
                    self.bytes += want;
                    self.arenas.push(Arena {
                        buffer,
                        memory,
                        ptr,
                        size: want,
                        used: 0,
                        live: 0,
                        freed: 0,
                    });
                    self.arenas.len() - 1
                }
            };
        }
        let a = &mut self.arenas[self.current];
        let off = a.used.next_multiple_of(256);
        a.used = off + size;
        a.live += size;
        Some((self.current as u32, off))
    }

    fn sweep(&mut self, submit: u64) {
        self.swept = submit;
        self.blocks.clear();
        let mut gone = Vec::new();
        self.meshes.retain(|&(_, size), m| {
            let keep = m.used + FORGET > submit;
            if !keep {
                gone.push((m.at, size));
            }
            keep
        });
        for (at, size) in gone {
            self.free(at, size, submit);
        }
    }

    /// The GPU must be idle.
    pub fn destroy(&mut self, d: &ash::Device) {
        for a in self.arenas.drain(..) {
            unsafe {
                d.destroy_buffer(a.buffer, None);
                d.free_memory(a.memory, None);
            }
        }
        self.meshes.clear();
    }
}

impl Backend {
    /// The kept copy of guest range [addr, addr + size), if there is one to
    /// use; None: copy it for this submission.
    pub fn kept_geometry(&mut self, mem: &GuestMemory, addr: u64, size: u64) -> Option<(vk::Buffer, u64)> {
        // (0 is "never asked".)
        let submit = self.stats.submits + 1;
        let i = ((addr >> 4) ^ (addr >> 14) ^ size) as usize % RECENT;
        let r = &self.geo.recent[i];
        if (r.addr, r.size, r.submit) == (addr, size, submit) && crate::memory::unwritten_since(addr, size, r.writes) {
            return Some((r.buffer, r.off));
        }
        // (The count comes back with it: a second look in the big table
        // missed the caches again.)
        let (buffer, off, writes) = self.look_up(mem, addr, size, submit)?;
        self.geo.recent[i] = Recent {
            addr,
            size,
            submit,
            writes,
            buffer,
            off,
        };
        Some((buffer, off))
    }

    fn look_up(&mut self, mem: &GuestMemory, addr: u64, size: u64, submit: u64) -> Option<(vk::Buffer, u64, u64)> {
        use std::sync::atomic::Ordering::Relaxed;
        let g = &mut self.geo;
        if submit > g.swept + 512 {
            g.sweep(submit);
        }
        let m = g.meshes.entry((addr, size)).or_insert(Mesh {
            at: None,
            checked: 0,
            writes: 0,
            seen: None,
            skip_until: 0,
            changes: 0,
            used: 0,
        });
        m.used = submit;
        if m.checked == submit {
            let (a, off) = m.at?;
            if crate::memory::unwritten_since(addr, size, m.writes) {
                return Some((g.arenas[a as usize].buffer, off, m.writes));
            }
        }
        if submit < m.skip_until {
            return None;
        }
        let writes = crate::memory::write_count();
        STATS[0].fetch_add(1, Relaxed);
        let watch = &mut self.watch;
        if !ask(&mut g.blocks, addr, size, submit, &mut |a, n| watch.scan(mem, a, n).is_some()) {
            // Whether the title wrote it is not known: its copy goes (it was
            // used for the submission's other draws, however old).
            let m = g.meshes.get_mut(&(addr, size))?;
            m.seen = None;
            m.changes += 1;
            m.skip_until = submit + (16u64 << m.changes.min(7));
            let at = m.at.take();
            g.free(at, size, submit);
            return None;
        }
        let m = g.meshes.get_mut(&(addr, size))?;
        m.checked = submit;
        m.writes = writes;
        let before = m.seen;
        let (unwritten, now) = self.watch.cpu_unwritten(addr, size, before);
        m.seen = Some(now);
        if unwritten {
            STATS[1].fetch_add(1, Relaxed);
            if let Some((a, off)) = m.at {
                return Some((g.arenas[a as usize].buffer, off, writes));
            }
            // Read after the pages were asked about: a write during the
            // copy shows the next time.
            let (a, off) = g.room(&self.dev, size, submit)?;
            let arena = &mut g.arenas[a as usize];
            let to = unsafe { std::slice::from_raw_parts_mut(arena.ptr.add(off as usize), size as usize) };
            if mem.read(addr, to).is_err() {
                g.free(Some((a, off)), size, submit);
                return None;
            }
            let buffer = arena.buffer;
            g.meshes.get_mut(&(addr, size))?.at = Some((a, off));
            STATS[2].fetch_add(1, Relaxed);
            return Some((buffer, off, writes));
        }
        let at = m.at.take();
        // (A new epoch says nothing about this mesh.)
        if before.is_some_and(|b| b.1 == now.1) {
            m.changes += 1;
            m.skip_until = submit + (16u64 << m.changes.min(7));
            STATS[3].fetch_add(1, Relaxed);
            // Its pages are no longer asked about with the others'.
            for n in addr / BLOCK..=(addr + size - 1) / BLOCK {
                g.blocks.remove(&n);
            }
        }
        g.free(at, size, submit);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pool moved into the GPU's memory can't be asked about any more: the
    /// meshes beside it in its block still must be, or their old copies are
    /// drawn (animated meshes standing still after a load, on a Steam Deck).
    #[test]
    fn a_run_that_cannot_be_asked_about_hides_no_other() {
        let mut blocks = Default::default();
        let (moved, a, b) = (0x1000u64, 0x10_000u64, 0x20_000u64);
        for m in [moved, a, b] {
            assert!(ask(&mut blocks, m, 0x800, 1, &mut |_, _| true));
        }
        let mut asked = Vec::new();
        let mut scan = |s: u64, n: u64| {
            asked.push((s, n));
            s != moved
        };
        // The next submission, one mesh after the other.
        assert!(ask(&mut blocks, a, 0x800, 2, &mut scan));
        assert!(ask(&mut blocks, b, 0x800, 2, &mut scan));
        assert!(asked.contains(&(a, 0x1000)) && asked.contains(&(b, 0x1000)), "{asked:x?}");
        // The moved one is not known, the first time and the next.
        for _ in 0..2 {
            assert!(!ask(&mut blocks, moved, 0x800, 2, &mut |s, _| s != moved));
        }
        // And is asked about with the others no more.
        let mut asked = Vec::new();
        assert!(ask(&mut blocks, a, 0x800, 3, &mut |s, _| {
            asked.push(s);
            s != moved
        }));
        asked.sort();
        assert_eq!(asked, [a, b]);
    }

    /// Meshes that touch are asked about in one run: with a part of it moved,
    /// each is asked about by itself.
    #[test]
    fn a_run_partly_moved_is_split() {
        let mut blocks = Default::default();
        for m in [0x1000u64, 0x2000] {
            assert!(ask(&mut blocks, m, 0x1000, 1, &mut |_, _| true));
        }
        let mut works = |s: u64, n: u64| !(s < 0x2000 && s + n > 0x1000);
        assert!(ask(&mut blocks, 0x2000, 0x1000, 2, &mut works));
        assert!(!ask(&mut blocks, 0x1000, 0x1000, 2, &mut works));
        assert!(blocks[&0].holds(0x2000, 0x3000) && !blocks[&0].holds(0x1000, 0x2000));
    }

    /// The same with real memory and the kernel's answers: a pool's pages
    /// replaced, then the mesh next to it written.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_write_beside_a_moved_pool_is_seen() {
        use crate::memory::{GuestMemory, moved, perm, state};
        use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
        let mut mem = GuestMemory::new().unwrap();
        mem.map(0x20_0000, 0x10_0000, state::HEAP, perm::RW).unwrap();
        if mem.texture_pages_written(0x20_0000, 0x1000).is_none() {
            eprintln!("no write watching here: nothing to test");
            return;
        }
        let (moved_mesh, mesh) = (0x20_1000u64, 0x20_8000u64);
        let mut watch = super::super::backend::TexWatch::new();
        let mut blocks = Default::default();
        let mut look = |watch: &mut super::super::backend::TexWatch, a: u64, submit: u64| ask(&mut blocks, a, 0x800, submit, &mut |a, n| watch.scan(&mem, a, n).is_some());
        assert!(look(&mut watch, moved_mesh, 1));
        assert!(look(&mut watch, mesh, 1));
        let (_, seen) = watch.cpu_unwritten(mesh, 0x800, None);
        let fd = unsafe { OwnedFd::from_raw_fd(libc::memfd_create(c"moved".as_ptr(), 0)) };
        assert_eq!(unsafe { libc::ftruncate(fd.as_raw_fd(), 0x2000) }, 0);
        // (mapped_now looks at the memory made last: other tests make some.)
        if moved::replace(&mem, 0x20_1000, 0x2000, fd.as_fd()).is_err() {
            eprintln!("not moved: nothing to test");
            return;
        }
        assert!(mem.texture_pages_written(moved_mesh, 0x800).is_none(), "moved memory is not watched");
        // The title's own store, then the next submission draws both.
        unsafe { *mem.host_base().add(mesh as usize + 0x10) = 7 };
        assert!(!look(&mut watch, moved_mesh, 2));
        assert!(look(&mut watch, mesh, 2));
        assert!(!watch.cpu_unwritten(mesh, 0x800, Some(seen)).0, "the old copy would be drawn");
    }
}
