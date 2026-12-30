//! GPU-side writes (`super::super::gpu_side_writes`, Pikmin 4 on Windows).
//!
//! Where guest memory is imported (a PC), a shader's stores, buffer copies
//! and fills normally land straight in the game's own memory, which the GPU
//! reaches over PCIe. Here a guest range the GPU writes as a storage or
//! texel buffer gets a copy in GPU memory instead. Every later GPU access
//! that lies inside it (storage, texel, uniform, vertex, index and indirect
//! reads, copies, fills, image copies) uses the copy; one that only partly
//! overlaps it first has the copy's writes put back. At the end of every
//! submission that wrote a copy, its writes go back into guest memory
//! before the submission's fence: only the 32-bit words the GPU changed
//! (a compute shader compares the copy with a snapshot taken when the copy
//! was last brought up to date), so words the CPU wrote meanwhile keep its
//! values. The CPU's writes are seen by the write watch: a copy whose pages
//! the CPU wrote is brought up to date before its next use.
//!
//! The model is Pluckomp's (MIT, Copyright (c) 2026 Pluckomp contributors;
//! runtime/vk_memory.c "VRAM mirror of buffer-bound pools" and
//! runtime/shaders/wb_merge.comp, both from TotK Recomp, MIT, Copyright (c)
//! 2026 Valiantsin Dzerakh; licences in LICENSE.side_writes): a Pikmin 4 2.0.1
//! recompilation that plays long sessions on the same NVIDIA drivers on
//! which this runtime's Pikmin 4 sessions ended in blue screens (0x133).
//! The merge shader below is a WGSL rewrite of wb_merge.comp, one range
//! per dispatch.

use super::{Backend, SLOTS};
use crate::memory::GuestMemory;
use ash::vk;

/// Copies start and end on this alignment (storage and texel buffer
/// offsets within them keep the guest's alignment).
const ALIGN: u64 = 256;
/// At most this many copies, and this much GPU memory for them (copy and
/// snapshot); past it a buffer stays in guest memory.
const MAX_COPIES: usize = 768;
const MAX_BYTES: u64 = 1536 << 20;

pub(super) struct Side {
    end: u64,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    /// What the copy and guest memory last agreed on (the merge's base).
    snap: vk::Buffer,
    snap_memory: vk::DeviceMemory,
    /// GPU memory of both.
    bytes: u64,
    /// Guest memory is newer (made, or the CPU wrote it): copied in at its
    /// next use outside a render pass; until then guest memory is used.
    stale: bool,
    /// The GPU wrote the copy since its writes last went back.
    written: bool,
}

#[derive(Default, Clone, Copy)]
pub(super) struct SideStats {
    pub made: u64,
    pub copy_ins: u64,
    pub copy_in_bytes: u64,
    pub backs: u64,
    pub back_bytes: u64,
    /// Accesses that only partly overlapped a copy (its writes put back first).
    pub settles: u64,
    /// Copies refused (no import around them, limits, allocation).
    pub refused: u64,
    /// Accesses in a render pass that could not be fixed up (guest memory used).
    pub in_pass: u64,
}

struct Merge {
    _set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
}

#[derive(Default)]
pub(super) struct SideWrites {
    pub(super) on: Option<bool>,
    map: std::collections::BTreeMap<u64, Side>,
    longest: u64,
    bytes: u64,
    /// Retired copies and the submission count after which they're free.
    dead: Vec<(u64, [vk::Buffer; 2], [vk::DeviceMemory; 2])>,
    merge: Option<Merge>,
    merge_tried: bool,
    pub stats: SideStats,
}

const MERGE: &str = r#"
struct Push { words: u32, row: u32 }
var<push_constant> pc: Push;
@group(0) @binding(0) var<storage, read> post: array<u32>;
@group(0) @binding(1) var<storage, read> pre: array<u32>;
@group(0) @binding(2) var<storage, read_write> dst: array<u32>;

@compute @workgroup_size(64)
fn merge(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * pc.row;
    if (i >= pc.words) {
        return;
    }
    let v = post[i];
    if (v != pre[i]) {
        dst[i] = v;
    }
}
"#;

fn merge_spirv() -> Result<Vec<u32>, String> {
    let module = naga::front::wgsl::parse_str(MERGE).map_err(|e| e.emit_to_string(MERGE))?;
    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::PUSH_CONSTANT)
        .validate(&module)
        .map_err(|e| format!("write-back merge shader: {e:?}"))?;
    naga::back::spv::write_vec(&module, &info, &naga::back::spv::Options::default(), None).map_err(|e| format!("write-back merge shader: {e}"))
}

impl Merge {
    fn new(dev: &super::super::Device) -> Result<Merge, String> {
        if dev.push.is_none() {
            return Err("needs VK_KHR_push_descriptor".into());
        }
        let words = merge_spirv()?;
        let d = &dev.device;
        unsafe {
            let module = d
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
                .map_err(|e| format!("merge shader module: {e}"))?;
            let bindings: Vec<_> = (0..3)
                .map(|b| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(b)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .descriptor_count(1)
                        .stage_flags(vk::ShaderStageFlags::COMPUTE)
                })
                .collect();
            let set_layout = d
                .create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default()
                        .flags(vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR)
                        .bindings(&bindings),
                    None,
                )
                .map_err(|e| format!("merge set layout: {e}"))?;
            let layouts = [set_layout];
            let ranges = [vk::PushConstantRange::default().stage_flags(vk::ShaderStageFlags::COMPUTE).offset(0).size(8)];
            let layout = d
                .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts).push_constant_ranges(&ranges), None)
                .map_err(|e| format!("merge layout: {e}"))?;
            let stage = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::COMPUTE)
                .module(module)
                .name(c"merge");
            let pipeline = d
                .create_compute_pipelines(vk::PipelineCache::null(), &[vk::ComputePipelineCreateInfo::default().stage(stage).layout(layout)], None)
                .map(|p| p[0])
                .map_err(|(_, e)| format!("merge pipeline: {e}"));
            d.destroy_shader_module(module, None);
            Ok(Merge {
                _set_layout: set_layout,
                layout,
                pipeline: pipeline?,
            })
        }
    }
}

impl Backend {
    /// GPU-side writes are on (decided at the first ask).
    pub(crate) fn side_on(&mut self) -> bool {
        if let Some(on) = self.side.on {
            return on;
        }
        let on = self.dev.import_all && super::super::gpu_side_writes() && crate::memory::tracks_writes() && !super::super::record::tails();
        if on {
            eprintln!(
                "[vk] GPU-side writes: buffers the GPU writes are kept in GPU memory, written back to guest memory at the end of each submission (as Pluckomp; SWRC_NO_GPU_SIDE_WRITES=1: off)"
            );
        }
        self.side.on = Some(on);
        on
    }

    /// The copy holding [addr, end), by its start.
    fn side_holding(&self, addr: u64, end: u64) -> Option<u64> {
        let (&s, e) = self.side.map.range(..=addr).next_back()?;
        (end <= e.end).then_some(s)
    }

    /// The copies overlapping [addr, end) (copies never overlap each other).
    fn side_meeting(&self, addr: u64, end: u64) -> Vec<u64> {
        let from = addr.saturating_sub(self.side.longest);
        self.side.map.range(from..end).filter(|(_, e)| e.end > addr).map(|(s, _)| *s).collect()
    }

    /// Whether any copy overlaps [addr, addr + size).
    pub(crate) fn side_meets(&self, addr: u64, size: u64) -> bool {
        !self.side.map.is_empty() && size != 0 && !self.side_meeting(addr, addr + size).is_empty()
    }

    /// Before a GPU access in command order (a copy or fill) that partly
    /// meets a copy: out of any render pass, so the copy can be settled.
    pub(crate) fn side_prepare(&mut self, addr: u64, size: u64) {
        if self.side_meets(addr, size) {
            self.end_rendering();
        }
    }

    /// The CPU writes guest range [addr, addr + size) in command order
    /// (an update made by the caller): copies meeting it have their writes
    /// put back and are brought up to date after it. False: none meets it.
    pub(crate) fn side_cpu_write(&mut self, mem: &GuestMemory, addr: u64, size: u64) -> bool {
        if !self.side_meets(addr, size) {
            return false;
        }
        self.end_rendering();
        let keys = self.side_meeting(addr, addr + size);
        self.side_settle(mem, &keys, true);
        true
    }

    /// The GPU copy to use for a GPU access to guest range [addr, addr +
    /// size): `write`, the access writes it; `make`, a copy is made for it
    /// if there is none (a buffer a shader writes). None: use guest memory
    /// (copies it only partly overlaps had their writes put back first, and
    /// are brought up to date again later if this access writes).
    pub(crate) fn side_buffer(&mut self, mem: &GuestMemory, addr: u64, size: u64, write: bool, make: bool) -> Option<(vk::Buffer, u64)> {
        if size == 0 || (self.side.map.is_empty() && !make) || !self.side_on() {
            return None;
        }
        let end = addr + size;
        let key = match self.side_holding(addr, end) {
            Some(k) => k,
            None => {
                let meeting = self.side_meeting(addr, end);
                if !make {
                    if !meeting.is_empty() {
                        self.side_settle(mem, &meeting, write);
                    }
                    return None;
                }
                if self.rendering && !meeting.is_empty() {
                    self.side.stats.in_pass += 1;
                    return None;
                }
                let (mut s, mut e) = (addr / ALIGN * ALIGN, end.div_ceil(ALIGN) * ALIGN);
                for k in &meeting {
                    s = s.min(*k);
                    e = e.max(self.side.map[k].end);
                }
                // Only where the whole copy lies in one imported buffer (its
                // writes go back there).
                if self.res.guest_in_place(&self.dev, mem, s, e - s).is_none() {
                    self.side.stats.refused += 1;
                    if !meeting.is_empty() {
                        self.side_settle(mem, &meeting, write);
                    }
                    return None;
                }
                // The copies it replaces: their writes back first (before
                // the new one is copied in), then retired.
                let back: Vec<u64> = meeting.iter().copied().filter(|k| self.side.map[k].written).collect();
                if !back.is_empty() {
                    self.side_back(mem, &back);
                }
                for k in meeting {
                    let old = self.side.map.remove(&k).unwrap();
                    self.side.bytes -= old.bytes;
                    self.side.dead.push((self.stats.submits, [old.buffer, old.snap], [old.memory, old.snap_memory]));
                }
                if !self.side_make(s, e) {
                    // (Guest memory has everything the old ones held.)
                    self.side.stats.refused += 1;
                    return None;
                }
                s
            }
        };
        if self.side.map[&key].stale {
            if self.rendering {
                // Guest memory has it all; this access uses it (and the
                // copy stays stale, to be copied in after it).
                self.side.stats.in_pass += 1;
                return None;
            }
            if !self.side_copy_in(mem, key) {
                return None;
            }
        }
        let e = self.side.map.get_mut(&key).unwrap();
        if write {
            e.written = true;
        }
        Some((e.buffer, addr - key))
    }

    /// A new copy over [s, e), stale (copied in at its first use).
    fn side_make(&mut self, s: u64, e: u64) -> bool {
        let size = e - s;
        if self.side.map.len() >= MAX_COPIES || self.side.bytes + 2 * size > MAX_BYTES {
            return false;
        }
        let d = &self.dev.device;
        let usage = vk::BufferUsageFlags::STORAGE_BUFFER
            | vk::BufferUsageFlags::UNIFORM_BUFFER
            | vk::BufferUsageFlags::UNIFORM_TEXEL_BUFFER
            | vk::BufferUsageFlags::STORAGE_TEXEL_BUFFER
            | vk::BufferUsageFlags::VERTEX_BUFFER
            | vk::BufferUsageFlags::INDEX_BUFFER
            | vk::BufferUsageFlags::INDIRECT_BUFFER
            | vk::BufferUsageFlags::TRANSFER_SRC
            | vk::BufferUsageFlags::TRANSFER_DST;
        let make = |usage: vk::BufferUsageFlags| -> Option<(vk::Buffer, vk::DeviceMemory, u64)> {
            let buffer = unsafe { d.create_buffer(&vk::BufferCreateInfo::default().size(size).usage(usage), None) }.ok()?;
            let req = unsafe { d.get_buffer_memory_requirements(buffer) };
            let fail = || {
                unsafe { d.destroy_buffer(buffer, None) };
                None
            };
            let Some(mt) = self.dev.memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL) else {
                return fail();
            };
            if super::super::room::check(req.size).is_err() {
                return fail();
            }
            let Ok(memory) = (unsafe { d.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mt), None) }) else {
                return fail();
            };
            if unsafe { d.bind_buffer_memory(buffer, memory, 0) }.is_err() {
                unsafe {
                    d.destroy_buffer(buffer, None);
                    d.free_memory(memory, None);
                }
                return None;
            }
            Some((buffer, memory, req.size))
        };
        let Some((buffer, memory, b1)) = make(usage) else { return false };
        let Some((snap, snap_memory, b2)) = make(vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST) else {
            unsafe {
                d.destroy_buffer(buffer, None);
                d.free_memory(memory, None);
            }
            return false;
        };
        if self.side.stats.made == 0 {
            eprintln!("[vk] GPU-side writes: first copy 0x{s:x}+0x{size:x}");
        }
        self.side.stats.made += 1;
        self.side.bytes += b1 + b2;
        self.side.longest = self.side.longest.max(size);
        self.side.map.insert(
            s,
            Side {
                end: e,
                buffer,
                memory,
                snap,
                snap_memory,
                bytes: b1 + b2,
                stale: true,
                written: false,
            },
        );
        true
    }

    /// Copies guest memory into copy `key` and its snapshot (outside a
    /// render pass). False: guest memory isn't imported there any more.
    fn side_copy_in(&mut self, mem: &GuestMemory, key: u64) -> bool {
        let size = self.side.map[&key].end - key;
        let Some((guest, off)) = self.res.guest_in_place(&self.dev, mem, key, size) else {
            return false;
        };
        self.barrier();
        let cb = self.cmd();
        let e = self.side.map.get_mut(&key).unwrap();
        let region = [vk::BufferCopy { src_offset: off, dst_offset: 0, size }];
        unsafe {
            self.dev.device.cmd_copy_buffer(cb, guest, e.buffer, &region);
            self.dev.device.cmd_copy_buffer(cb, guest, e.snap, &region);
        }
        e.stale = false;
        e.written = false;
        self.side.stats.copy_ins += 1;
        self.side.stats.copy_in_bytes += size;
        self.barrier();
        true
    }

    /// An access that only partly overlaps copies `keys`: their writes go
    /// back now; `write`: they are brought up to date again later.
    fn side_settle(&mut self, mem: &GuestMemory, keys: &[u64], write: bool) {
        if self.rendering {
            self.side.stats.in_pass += 1;
            return;
        }
        self.side.stats.settles += 1;
        let back: Vec<u64> = keys.iter().copied().filter(|k| self.side.map[k].written).collect();
        if !back.is_empty() {
            self.side_back(mem, &back);
        }
        if write {
            for k in keys {
                self.side.map.get_mut(k).unwrap().stale = true;
            }
        }
    }

    /// Records the writes of copies `keys` going back into guest memory:
    /// the words that differ from the snapshot, then the snapshot updated
    /// (outside a render pass; with barriers before and after).
    fn side_back(&mut self, mem: &GuestMemory, keys: &[u64]) {
        if !self.side.merge_tried {
            self.side.merge_tried = true;
            match Merge::new(&self.dev) {
                Ok(m) => self.side.merge = Some(m),
                Err(e) => eprintln!("[vk] GPU-side writes: no write-back merge ({e}): whole copies go back"),
            }
        }
        let align = self.dev.limits.min_storage_buffer_offset_alignment.max(4);
        let limit = self.dev.limits.max_storage_buffer_range as u64;
        let mut jobs = Vec::new();
        for &k in keys {
            let size = self.side.map[&k].end - k;
            // (Not imported there any more: nothing to write back into.)
            if let Some((guest, off)) = self.res.guest_in_place(&self.dev, mem, k, size) {
                jobs.push((k, size, guest, off));
            }
            let e = self.side.map.get_mut(&k).unwrap();
            e.written = false;
        }
        if jobs.is_empty() {
            return;
        }
        self.barrier();
        let cb = self.cmd();
        let d = &self.dev.device;
        let mut merged = false;
        for &(k, size, guest, off) in &jobs {
            let e = &self.side.map[&k];
            self.side.stats.backs += 1;
            self.side.stats.back_bytes += size;
            match &self.side.merge {
                Some(m) if off.is_multiple_of(align) && size <= limit => {
                    let infos = [
                        vk::DescriptorBufferInfo { buffer: e.buffer, offset: 0, range: size },
                        vk::DescriptorBufferInfo { buffer: e.snap, offset: 0, range: size },
                        vk::DescriptorBufferInfo { buffer: guest, offset: off, range: size },
                    ];
                    let writes: Vec<_> = (0..3)
                        .map(|b| {
                            vk::WriteDescriptorSet::default()
                                .dst_binding(b as u32)
                                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                                .buffer_info(std::slice::from_ref(&infos[b]))
                        })
                        .collect();
                    let words = (size / 4) as u32;
                    let groups = words.div_ceil(64);
                    let (gx, gy) = (groups.min(65535), groups.div_ceil(65535));
                    let push = [words, gx * 64];
                    let bytes: Vec<u8> = push.iter().flat_map(|w| w.to_le_bytes()).collect();
                    unsafe {
                        d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, m.pipeline);
                        self.dev.push.as_ref().unwrap().cmd_push_descriptor_set(cb, vk::PipelineBindPoint::COMPUTE, m.layout, 0, &writes);
                        d.cmd_push_constants(cb, m.layout, vk::ShaderStageFlags::COMPUTE, 0, &bytes);
                        d.cmd_dispatch(cb, gx, gy, 1);
                    }
                    merged = true;
                }
                _ => unsafe { d.cmd_copy_buffer(cb, e.buffer, guest, &[vk::BufferCopy { src_offset: 0, dst_offset: off, size }]) },
            }
        }
        // The snapshots agree with the copies again.
        if merged {
            super::super::record::full_barrier(d, cb);
            for &(k, size, _, _) in &jobs {
                let e = &self.side.map[&k];
                unsafe { d.cmd_copy_buffer(cb, e.buffer, e.snap, &[vk::BufferCopy { src_offset: 0, dst_offset: 0, size }]) };
            }
        }
        // (The game's compute state is bound again by its next dispatch.)
        self.barrier();
    }

    /// At the end of a submission: the copies the GPU wrote go back into
    /// guest memory (before the fence); retired copies the GPU is done
    /// with are freed.
    pub(crate) fn side_flush(&mut self) {
        if self.side.map.is_empty() && self.side.dead.is_empty() {
            return;
        }
        let now = self.stats.submits;
        let d = &self.dev.device;
        self.side.dead.retain(|(at, b, m)| {
            if now > at + SLOTS as u64 + 1 {
                unsafe {
                    for i in 0..2 {
                        d.destroy_buffer(b[i], None);
                        d.free_memory(m[i], None);
                    }
                }
                false
            } else {
                true
            }
        });
        let keys: Vec<u64> = self.side.map.iter().filter(|(_, e)| e.written).map(|(k, _)| *k).collect();
        if keys.is_empty() {
            return;
        }
        let Some(mem) = self.mem_view.take() else { return };
        self.end_rendering();
        self.side_back(&mem, &keys);
        self.mem_view = Some(mem);
    }

    /// The write watch polls the copies too (the CPU's writes to them).
    pub(crate) fn side_spans(&self, spans: &mut Vec<(u64, u64)>) {
        let page = crate::memory::PAGE;
        for (&s, e) in &self.side.map {
            spans.push((s / page * page, e.end.div_ceil(page) * page));
        }
    }

    /// The pages the CPU wrote (sorted ranges): copies holding any are
    /// copied in again at their next use.
    pub(crate) fn side_written(&mut self, ranges: &[(u64, u64)]) {
        if self.side.map.is_empty() {
            return;
        }
        for (&s, e) in self.side.map.iter_mut() {
            let i = ranges.partition_point(|(_, re)| *re <= s);
            if ranges.get(i).is_some_and(|(rs, _)| *rs < e.end) {
                // (Written ones went back at the end of the last submission.)
                e.stale = true;
            }
        }
    }

    /// For the memory log line (totals since the start).
    pub(crate) fn side_summary(&self) -> Option<String> {
        if self.side.on != Some(true) {
            return None;
        }
        let s = self.side.stats;
        Some(format!(
            "side copies {} ({} MB); in all: made {}, copied in {} ({} MB), written back {} ({} MB), partly met {}, refused {}, in a pass {}",
            self.side.map.len(),
            self.side.bytes >> 20,
            s.made,
            s.copy_ins,
            s.copy_in_bytes >> 20,
            s.backs,
            s.back_bytes >> 20,
            s.settles,
            s.refused,
            s.in_pass
        ))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn merge_shader_compiles() {
        assert!(!super::merge_spirv().unwrap().is_empty());
    }
}
