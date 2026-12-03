//! `nvdrv`: NVIDIA driver devices. Implements `/dev/nvmap` (memory handles
//! backed by guest memory) and accepts `/dev/nvhost-ctrl` (fences are never
//! pending, so waits complete immediately). GPU command submission is not
//! emulated.

use super::{Ctx, Reply, Service, System, unknown};
use crate::ipc::Request;
use crate::kernel::{Event, Object};
use std::collections::BTreeMap;
use std::sync::Arc;

/// nvdrv error codes returned in the reply (not as IPC results).
pub mod nverr {
    pub const SUCCESS: u32 = 0;
    pub const NOT_IMPLEMENTED: u32 = 1;
    pub const BAD_PARAMETER: u32 = 4;
}

const ID_BASE: u32 = 0x1000;

#[derive(Clone, Copy, Debug, Default)]
pub struct NvMapObject {
    pub size: u32,
    pub addr: u64,
    pub align: u32,
    pub kind: u8,
    pub id: u32,
}

#[derive(Default)]
pub struct NvState {
    fds: BTreeMap<u32, String>,
    next_fd: u32,
    handles: BTreeMap<u32, NvMapObject>,
    next_handle: u32,
    /// GPU address space, syncpoints and command decoding.
    pub gpu: crate::gpu::Gpu,
    /// Syncpoint id of each GPU channel fd.
    channel_syncpt: BTreeMap<u32, u32>,
}

impl NvState {
    /// Guest address of the nvmap object with this id (as used by graphic buffers).
    pub fn address_of_id(&self, id: u32) -> Option<u64> {
        self.handles.values().find(|o| o.id == id).map(|o| o.addr)
    }
}

pub struct NvDrv {
    sys: Arc<System>,
}

impl NvDrv {
    pub fn new(sys: Arc<System>) -> Self {
        NvDrv { sys }
    }
}

fn rd32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap())).unwrap_or(0)
}
fn rd64(b: &[u8], o: usize) -> u64 {
    b.get(o..o + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap())).unwrap_or(0)
}
fn wr32(b: &mut [u8], o: usize, v: u32) {
    if let Some(s) = b.get_mut(o..o + 4) {
        s.copy_from_slice(&v.to_le_bytes());
    }
}
fn wr64(b: &mut [u8], o: usize, v: u64) {
    if let Some(s) = b.get_mut(o..o + 8) {
        s.copy_from_slice(&v.to_le_bytes());
    }
}

impl NvDrv {
    fn ioctl(&self, ctx: &mut Ctx, req: &Request) -> Reply {
        let fd = req.arg_u32(0);
        let request = req.arg_u32(4);
        let size = ((request >> 16) & 0x3fff) as usize;
        let dir = request >> 30;
        let (ty, nr) = ((request >> 8) & 0xff, request & 0xff);
        let mut data = vec![0u8; size];
        if dir & 1 != 0
            && let Some(b) = req.in_buffer(0)
            && let Ok(v) = ctx.mem.read_vec(b.addr, size.min(b.size as usize))
        {
            data[..v.len()].copy_from_slice(&v);
        }
        // Ioctl2 (cmd 11) carries an extra input buffer (KICKOFF_PB entries).
        let extra = if req.cmd == 11 {
            req.in_buffer(1)
                .and_then(|b| ctx.mem.read_vec(b.addr, b.size as usize).ok())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut nv = self.sys.nv.lock().unwrap_or_else(|e| e.into_inner());
        let dev = nv.fds.get(&fd).cloned();
        if ctx.trace {
            let name = dev.as_deref().unwrap_or("(unknown fd)");
            ctx.log.push(format!("[nv] fd {fd} {name} ioctl 0x{request:08x} (type 0x{ty:x}, nr 0x{nr:x})"));
        }
        let Some(dev) = dev else {
            return Reply::ok().u32(nverr::BAD_PARAMETER);
        };
        if let Some(err) = gpu_ioctl(&mut nv, ctx, fd, &dev, (ty, nr), &mut data, &extra) {
            drop(nv);
            return finish(ctx, req, dir, size, &data, err);
        }
        let err = match (dev.as_str(), ty, nr) {
            ("/dev/nvmap", 1, 1) => {
                // CREATE {size, out handle}
                nv.next_handle += 1;
                let h = nv.next_handle;
                let obj = NvMapObject {
                    size: rd32(&data, 0),
                    id: ID_BASE + h,
                    ..Default::default()
                };
                nv.handles.insert(h, obj);
                wr32(&mut data, 4, h);
                nverr::SUCCESS
            }
            ("/dev/nvmap", 1, 3) => {
                // FROM_ID {id, out handle}
                let id = rd32(&data, 0);
                match nv.handles.iter().find(|(_, o)| o.id == id).map(|(h, _)| *h) {
                    Some(h) => {
                        wr32(&mut data, 4, h);
                        nverr::SUCCESS
                    }
                    None => nverr::BAD_PARAMETER,
                }
            }
            ("/dev/nvmap", 1, 4) => {
                // ALLOC {handle, heapmask, flags, align, kind, pad, addr}
                match nv.handles.get_mut(&rd32(&data, 0)) {
                    Some(o) => {
                        o.align = rd32(&data, 12);
                        o.kind = data.get(16).copied().unwrap_or(0);
                        o.addr = rd64(&data, 24);
                        nverr::SUCCESS
                    }
                    None => nverr::BAD_PARAMETER,
                }
            }
            ("/dev/nvmap", 1, 5) => {
                // FREE {handle, pad, out refcount, out size, out flags}
                match nv.handles.remove(&rd32(&data, 0)) {
                    Some(o) => {
                        wr64(&mut data, 8, o.addr);
                        wr32(&mut data, 16, o.size);
                        wr32(&mut data, 20, 0);
                        nverr::SUCCESS
                    }
                    None => nverr::BAD_PARAMETER,
                }
            }
            ("/dev/nvmap", 1, 9) => {
                // PARAM {handle, param, out result}
                match nv.handles.get(&rd32(&data, 0)) {
                    Some(o) => {
                        let v = match rd32(&data, 4) {
                            1 => o.size,
                            2 => o.align,
                            3 => o.addr as u32,
                            4 => 0x4000_0000,
                            5 => o.kind as u32,
                            _ => 0,
                        };
                        wr32(&mut data, 8, v);
                        nverr::SUCCESS
                    }
                    None => nverr::BAD_PARAMETER,
                }
            }
            ("/dev/nvmap", 1, 0xE) => {
                // GET_ID {out id, handle}
                match nv.handles.get(&rd32(&data, 4)) {
                    Some(o) => {
                        wr32(&mut data, 0, o.id);
                        nverr::SUCCESS
                    }
                    None => nverr::BAD_PARAMETER,
                }
            }
            // nvhost-ctrl: event register/unregister/signal/wait succeed; fences never pend.
            ("/dev/nvhost-ctrl", 0, 0x1C..=0x20) => nverr::SUCCESS,
            // nvhost-ctrl GET_CONFIG: no such setting.
            ("/dev/nvhost-ctrl", 0, 0x1B) => nverr::BAD_PARAMETER,
            _ => {
                ctx.log.push(format!(
                    "[swrc] nvdrv: unimplemented ioctl 0x{request:08x} on {dev} (type 0x{ty:x}, nr 0x{nr:x})"
                ));
                if ctx.lenient { nverr::SUCCESS } else { nverr::NOT_IMPLEMENTED }
            }
        };
        drop(nv);
        finish(ctx, req, dir, size, &data, err)
    }
}

fn finish(ctx: &mut Ctx, req: &Request, dir: u32, size: usize, data: &[u8], err: u32) -> Reply {
    if dir & 2 != 0
        && let Some(b) = req.out_buffer(0)
    {
        let n = size.min(b.size as usize);
        if let Err(e) = ctx.mem.write(b.addr, &data[..n]) {
            return Reply::err(e);
        }
    }
    Reply::ok().u32(err)
}

fn entries_of(bytes: &[u8], count: usize) -> Vec<u64> {
    bytes.as_chunks::<8>().0.iter().take(count).map(|c| u64::from_le_bytes(*c)).collect()
}

/// The multimedia engines' channels.
fn is_media(dev: &str) -> bool {
    matches!(dev, "/dev/nvhost-nvdec" | "/dev/nvhost-vic" | "/dev/nvhost-nvjpg")
}

/// GPU devices: nvhost-ctrl-gpu, nvhost-as-gpu and nvhost-gpu (channels).
/// Returns None for ioctls handled elsewhere.
fn gpu_ioctl(nv: &mut NvState, ctx: &mut Ctx, fd: u32, dev: &str, (ty, nr): (u32, u32), data: &mut [u8], extra: &[u8]) -> Option<u32> {
    use crate::gpu;
    let ok = nverr::SUCCESS;
    Some(match (dev, ty, nr) {
        // --- nvhost-ctrl-gpu ---
        ("/dev/nvhost-ctrl-gpu", 0x47, 0x01) => {
            wr32(data, 0, 0x4E00);
            ok
        }
        ("/dev/nvhost-ctrl-gpu", 0x47, 0x02) => {
            let z = gpu::zcull_info();
            let n = z.len().min(data.len());
            data[..n].copy_from_slice(&z[..n]);
            ok
        }
        ("/dev/nvhost-ctrl-gpu", 0x47, 0x03 | 0x04) => ok,
        ("/dev/nvhost-ctrl-gpu", 0x47, 0x05) => {
            let c = gpu::characteristics();
            wr64(data, 0, c.len() as u64);
            if let Some(d) = data.get_mut(16..16 + c.len()) {
                d.copy_from_slice(&c);
            }
            ok
        }
        ("/dev/nvhost-ctrl-gpu", 0x47, 0x06) => {
            wr32(data, 16, 0x3);
            ok
        }
        ("/dev/nvhost-ctrl-gpu", 0x47, 0x14) => {
            wr32(data, 0, 7);
            wr32(data, 4, 0);
            ok
        }
        ("/dev/nvhost-ctrl-gpu", 0x47, 0x1C) => {
            let ns = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0);
            wr64(data, 0, ns);
            ok
        }
        // --- nvhost-as-gpu ---
        ("/dev/nvhost-as-gpu", 0x41, 0x01 | 0x03 | 0x09) => ok,
        ("/dev/nvhost-as-gpu", 0x41, 0x02) => {
            let (pages, page_size, flags) = (rd32(data, 0) as u64, rd32(data, 4) as u64, rd32(data, 8));
            let fixed = (flags & 1 != 0).then(|| rd64(data, 16));
            let off = nv.gpu.alloc_space(pages * page_size, page_size, fixed);
            wr64(data, 16, off);
            ok
        }
        ("/dev/nvhost-as-gpu", 0x41, 0x05) => {
            nv.gpu.unmap(rd64(data, 0));
            ok
        }
        ("/dev/nvhost-as-gpu", 0x41, 0x06) => {
            let (flags, handle, page_size) = (rd32(data, 0), rd32(data, 8), rd32(data, 12) as u64);
            let (buffer_offset, mapping_size) = (rd64(data, 16), rd64(data, 24));
            // Handle 0 / MODIFY (0x100): change an existing mapping's kind; nothing to do.
            if handle == 0 || flags & 0x100 != 0 {
                return Some(ok);
            }
            let Some(obj) = nv.handles.get(&handle).copied() else {
                ctx.log.push(format!("[swrc] nvhost-as-gpu: map of unknown nvmap handle {handle}"));
                return Some(nverr::BAD_PARAMETER);
            };
            let size = if mapping_size == 0 {
                (obj.size as u64).saturating_sub(buffer_offset)
            } else {
                mapping_size
            };
            let fixed = (flags & 1 != 0).then(|| rd64(data, 32));
            let va = nv
                .gpu
                .map(obj.addr + buffer_offset, size, fixed, if page_size == 0 { 0x10000 } else { page_size });
            wr64(data, 32, va);
            ok
        }
        ("/dev/nvhost-as-gpu", 0x41, 0x08) => {
            wr32(data, 8, 0x30);
            let regions = [
                (gpu::VA_SMALL_BASE, 0x1000u32, gpu::VA_SMALL_PAGES),
                (gpu::VA_BIG_BASE, 0x10000u32, gpu::VA_BIG_PAGES),
            ];
            for (i, (off, ps, pages)) in regions.iter().enumerate() {
                let o = 16 + i * 24;
                wr64(data, o, *off);
                wr32(data, o + 8, *ps);
                wr64(data, o + 16, *pages);
            }
            ok
        }
        // --- nvhost-gpu (channel) ---
        // SET_NVMAP_FD, SET_TIMEOUT, ZCULL_BIND, SET_ERROR_NOTIFIER, SET_PRIORITY,
        // ..., SET_TIMESLICE (0x1D): settings that need no state here.
        ("/dev/nvhost-gpu", 0x48, 0x01 | 0x03 | 0x0B | 0x0C | 0x0D | 0x16 | 0x17 | 0x1D)
        | ("/dev/nvhost-gpu", 0x47, 0x14)
        | ("/dev/nvhost-gpu", 0x00, 0x07) => ok,
        ("/dev/nvhost-gpu", 0x48, 0x09) => {
            let class = rd32(data, 0);
            nv.gpu.bind_class(fd, class);
            wr64(data, 8, class as u64);
            ok
        }
        ("/dev/nvhost-gpu", 0x48, 0x1A) => {
            let id = nv.gpu.new_syncpoint();
            nv.channel_syncpt.insert(fd, id);
            wr32(data, 12, id);
            wr32(data, 16, nv.gpu.syncpoint_value(id));
            ok
        }
        ("/dev/nvhost-gpu", 0x48, 0x08 | 0x1B) => {
            let count = rd32(data, 8) as usize;
            let entries = if nr == 0x08 {
                entries_of(data.get(24..).unwrap_or(&[]), count)
            } else {
                entries_of(extra, count)
            };
            let first = nv.gpu.stats.submissions == 0;
            nv.gpu.trace = ctx.trace_gpu;
            nv.gpu.submit(ctx.mem, fd, &entries);
            ctx.log.append(&mut nv.gpu.log);
            if first {
                let st = &nv.gpu.stats;
                ctx.log.push(format!(
                    "[swrc] gpu: first submission: {} command words, {} methods",
                    st.command_words, st.methods
                ));
            }
            let id = *nv.channel_syncpt.entry(fd).or_insert(0);
            let value = nv.gpu.increment(id, 1);
            wr32(data, 16, id);
            wr32(data, 20, value);
            ok
        }
        // --- multimedia channels (nvhost-nvdec, -vic, -nvjpg): the movie
        // decoder (Animal Crossing's opening). No decoding engine: buffers
        // map, and submitted work completes at once (its syncpoints advance
        // and the fences are reached), so playback runs with no picture.
        (d, 0x48, 0x01) | (d, 0x00, 0x07 | 0x0A) if is_media(d) => ok,
        // GET_SYNCPOINT {param, out value}: one syncpoint per channel.
        (d, 0x00, 0x02) if is_media(d) => {
            let id = match nv.channel_syncpt.get(&fd) {
                Some(id) => *id,
                None => {
                    let id = nv.gpu.new_syncpoint();
                    nv.channel_syncpt.insert(fd, id);
                    id
                }
            };
            wr32(data, 4, id);
            ok
        }
        // GET_WAITBASE {param, out value}
        (d, 0x00, 0x03) if is_media(d) => {
            wr32(data, 4, 0);
            ok
        }
        // MAP_BUFFER {count, data address, attach, {handle, out address}...}
        (d, 0x00, 0x09) if is_media(d) => {
            let count = rd32(data, 0) as usize;
            for i in 0..count {
                let o = 0xC + 8 * i;
                let addr = nv.handles.get(&rd32(data, o)).map_or(0, |h| h.addr as u32);
                wr32(data, o + 4, addr);
            }
            ok
        }
        // SUBMIT {command buffers, relocations, syncpoint increments, fences
        // (counts)}, then the arrays: buffers (12 bytes), relocations (16),
        // relocation shifts (4), increments {id, count} (8), fence values (4).
        (d, 0x00, 0x01) if is_media(d) => {
            let (bufs, relocs, incs, fences) = (rd32(data, 0) as usize, rd32(data, 4) as usize, rd32(data, 8) as usize, rd32(data, 12) as usize);
            let inc_at = 0x10 + 12 * bufs + 16 * relocs + 4 * relocs;
            let fence_at = inc_at + 8 * incs;
            for i in 0..incs {
                let (id, n) = (rd32(data, inc_at + 8 * i), rd32(data, inc_at + 8 * i + 4));
                let value = nv.gpu.increment(id, n);
                if i < fences {
                    wr32(data, fence_at + 4 * i, value);
                }
            }
            ok
        }
        // --- nvhost-ctrl syncpoints (work completes immediately, so every
        // threshold handed out has been reached) ---
        ("/dev/nvhost-ctrl", 0, 0x14) => {
            let v = nv.gpu.syncpoint_value(rd32(data, 0));
            wr32(data, 4, v);
            ok
        }
        ("/dev/nvhost-ctrl", 0, 0x15) => {
            nv.gpu.increment(rd32(data, 0), 1);
            ok
        }
        // SYNCPT_WAIT {id, threshold, timeout}
        ("/dev/nvhost-ctrl", 0, 0x16) => ok,
        // SYNCPT_WAIT_EX {id, threshold, timeout, out value}
        ("/dev/nvhost-ctrl", 0, 0x19) => {
            let v = nv.gpu.syncpoint_value(rd32(data, 0));
            wr32(data, 12, v);
            ok
        }
        // EVENT_WAIT / EVENT_WAIT_ASYNC {id, threshold, timeout, inout value}:
        // reached already, so report the current value.
        ("/dev/nvhost-ctrl", 0, 0x1D | 0x1E) => {
            let v = nv.gpu.syncpoint_value(rd32(data, 0));
            wr32(data, 12, v);
            ok
        }
        _ => return None,
    })
}

impl Service for NvDrv {
    fn name(&self) -> &str {
        "nvdrv"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // Open(path) -> {fd, error}
            0 => {
                let path = req
                    .in_buffer(0)
                    .and_then(|b| ctx.mem.read_vec(b.addr, (b.size as usize).min(0x100)).ok())
                    .map(|v| String::from_utf8_lossy(&v).trim_end_matches('\0').to_string())
                    .unwrap_or_default();
                let mut nv = self.sys.nv.lock().unwrap_or_else(|e| e.into_inner());
                nv.next_fd += 1;
                let fd = nv.next_fd;
                nv.fds.insert(fd, path);
                Reply::ok().u32(fd).u32(nverr::SUCCESS)
            }
            // Ioctl / Ioctl2 / Ioctl3
            1 | 11 | 12 => self.ioctl(ctx, req),
            // Close(fd)
            2 => {
                self.sys.nv.lock().unwrap_or_else(|e| e.into_inner()).fds.remove(&req.arg_u32(0));
                Reply::ok().u32(nverr::SUCCESS)
            }
            // Initialize(transfer memory) / SetClientPID / SetGraphicsFirmwareMemoryMarginEnabled
            3 | 8 | 13 => Reply::ok().u32(nverr::SUCCESS),
            // QueryEvent(fd, event id) -> error, event
            4 => {
                let mut r = Reply::ok().u32(nverr::SUCCESS);
                r.copy.push(Object::Event(Arc::new(Event::default())));
                r
            }
            c => unknown(ctx, "nvdrv", c),
        }
    }
}
