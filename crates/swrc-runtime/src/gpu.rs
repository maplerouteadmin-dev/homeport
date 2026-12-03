//! GPU (Maxwell GM20B) groundwork: the GPU virtual address space, syncpoints
//! and decoding of submitted command buffers into method calls.
//!
//! Submissions complete immediately (their fences are signalled). Executed:
//! macro programs (MME), semaphore releases, inline-to-memory uploads,
//! pitch-linear DMA copies, colour clears of render targets, constant-buffer
//! loads and draws, which run through the software rasteriser (`raster`,
//! with shaders interpreted by `shader`).

use crate::memory::GuestMemory;
use std::collections::BTreeMap;

/// Engine classes on Tegra X1.
pub mod class {
    pub const TWOD: u32 = 0x902D;
    pub const THREED: u32 = 0xB197;
    pub const COMPUTE: u32 = 0xB1C0;
    pub const GPFIFO: u32 = 0xB06F;
    pub const INLINE_TO_MEMORY: u32 = 0xA140;
    pub const DMA_COPY: u32 = 0xB0B5;
}

/// 3D engine methods (word indices) used for statistics.
pub mod method3d {
    /// Render target 0's registers; target i is at RT_BASE + 0x10 * i:
    /// address high, low, width, height, format, tile mode, layers, layer stride.
    pub const RT_BASE: u32 = 0x200;
    /// Clear colour R, G, B, A as f32 bits.
    pub const CLEAR_COLOR: u32 = 0x360;
    pub const CLEAR_BUFFERS: u32 = 0x674;
    pub const VERTEX_ARRAY_START: u32 = 0x35D;
    pub const VERTEX_ARRAY_COUNT: u32 = 0x35E;
    pub const VERTEX_ATTRIB: u32 = 0x458;
    pub const PROGRAM_REGION_A: u32 = 0x582;
    pub const PROGRAM_REGION_B: u32 = 0x583;
    pub const END: u32 = 0x585;
    pub const BEGIN: u32 = 0x586;
    /// Vertex stream j: format (stride, enable), address high, low, frequency; stride 4.
    pub const VERTEX_STREAM: u32 = 0x700;
    /// Pipeline stage j: shader (enable, type), program offset, -, register count, binding; stride 16.
    pub const PIPELINE: u32 = 0x800;
    pub const VIEWPORT_TRANSFORM: u32 = 0x280;
    pub const SCISSOR: u32 = 0x380;
    pub const DEPTH_TEST_ENABLE: u32 = 0x4B3;
    pub const CT_SELECT: u32 = 0x487;
    pub const BLEND_ENABLE: u32 = 0x4D8;
    pub const WINDOW_ORIGIN: u32 = 0x4EB;
    pub const INDEX_BUFFER_ADDRESS: u32 = 0x5F2;
    pub const INDEX_BUFFER_FORMAT: u32 = 0x5F6;
    pub const INDEX_BUFFER_FIRST: u32 = 0x5F7;
    pub const INDEX_BUFFER_COUNT: u32 = 0x5F8;
    pub const CULL_ENABLE: u32 = 0x646;
    pub const FRONT_FACE: u32 = 0x647;
    pub const CULL_FACE: u32 = 0x648;
    pub const CT_WRITE: u32 = 0x680;
    /// Constant-buffer selector: size, address upper, address lower.
    pub const CB_SELECTOR: u32 = 0x8E0;
    pub const LOAD_CB_OFFSET: u32 = 0x8E3;
    pub const LOAD_CB: u32 = 0x8E4;
    pub const LOAD_CB_LAST: u32 = 0x8F3;
    /// Bind group j (one per shader stage) at 0x904 + 8j: valid bit 0, slot 8:4.
    pub const BIND_GROUP_CB: u32 = 0x904;
    /// Calls into uploaded macro programs start here (pairs of methods).
    pub const MACRO_CALL_FIRST: u32 = 0xE00;
}

pub const SYNCPOINTS: usize = 192;

/// GetVARegions: small-page and big-page regions of the GPU address space.
pub const VA_SMALL_BASE: u64 = 0x0400_0000;
pub const VA_SMALL_PAGES: u64 = 0x3B_FFFF;
pub const VA_BIG_BASE: u64 = 0x04_0000_0000;
pub const VA_BIG_PAGES: u64 = 0x1B_FFFF;
const BIG_PAGE: u64 = 0x1_0000;

#[derive(Clone, Copy, Debug)]
struct Mapping {
    size: u64,
    cpu: u64,
}

/// One method call decoded from a command buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MethodCall {
    pub subchannel: u32,
    pub method: u32,
    pub arg: u32,
}

/// Decodes Maxwell command words (method headers and their arguments).
pub fn decode(words: &[u32]) -> Vec<MethodCall> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let h = words[i];
        i += 1;
        let count = ((h >> 16) & 0x1FFF) as usize;
        let subchannel = (h >> 13) & 7;
        let method = h & 0xFFF;
        match h >> 29 {
            // Incrementing: arg k goes to method + k.
            1 => {
                for k in 0..count.min(words.len() - i) {
                    out.push(MethodCall {
                        subchannel,
                        method: method + k as u32,
                        arg: words[i + k],
                    });
                }
                i += count;
            }
            // Non-incrementing: every arg goes to the same method.
            3 => {
                for k in 0..count.min(words.len() - i) {
                    out.push(MethodCall {
                        subchannel,
                        method,
                        arg: words[i + k],
                    });
                }
                i += count;
            }
            // Immediate: the 13-bit count field is the argument.
            4 => out.push(MethodCall {
                subchannel,
                method,
                arg: count as u32,
            }),
            // Increment once: first arg to method, the rest to method + 1.
            5 => {
                for k in 0..count.min(words.len() - i) {
                    out.push(MethodCall {
                        subchannel,
                        method: method + (k > 0) as u32,
                        arg: words[i + k],
                    });
                }
                i += count;
            }
            // Other opcodes (end-of-segment, old formats): ignored.
            _ => {}
        }
    }
    out
}

#[derive(Default, Clone, Debug)]
pub struct GpuStats {
    pub submissions: u64,
    pub command_words: u64,
    pub methods: u64,
    pub methods_by_class: BTreeMap<u32, u64>,
    /// Calls into GPU macro programs (deko3d/nvn issue draws through these).
    pub macro_calls: u64,
    pub draws: u64,
    /// Software rasteriser output.
    pub triangles: u64,
    pub pixels: u64,
    pub clears: u64,
    pub semaphores: u64,
    pub uploads: u64,
    pub copies: u64,
    /// Operations recognised but not performed (e.g. block-linear transfers).
    pub unsupported: u64,
    pub unmapped_reads: u64,
}

pub struct Gpu {
    mappings: BTreeMap<u64, Mapping>,
    /// Register file per (channel, class): the last value written to each method.
    registers: BTreeMap<(u32, u32), Vec<u32>>,
    /// Inline-to-memory transfers waiting for their data.
    uploads: BTreeMap<(u32, u32), InlineUpload>,
    /// Macro programs per channel, and the call being collected.
    macros: BTreeMap<u32, crate::mme::MacroEngine>,
    pending_macro: Option<(u32, usize, Vec<u32>)>,
    /// Render-target formats already reported as unsupported.
    reported_formats: std::collections::BTreeSet<u32>,
    /// `--trace-gpu`: log draws and dump shader programs.
    pub trace: bool,
    /// Lines for the runtime log (drained after each submission).
    pub log: Vec<String>,
    dumped_programs: std::collections::BTreeSet<u64>,
    /// Constant-buffer bindings per channel, and whether the next draw is indexed.
    cb_bindings: BTreeMap<u32, crate::raster::CbBindings>,
    draw_indexed: BTreeMap<u32, bool>,
    /// Draw-path limitations already reported.
    reported_notes: std::collections::BTreeSet<String>,
    epoch: std::time::Instant,
    next_small: u64,
    next_big: u64,
    syncpoints: [u32; SYNCPOINTS],
    next_syncpoint: u32,
    /// Engine class bound to each subchannel (per channel fd).
    subchannels: BTreeMap<u32, [u32; 8]>,
    pub stats: GpuStats,
}

impl Default for Gpu {
    fn default() -> Self {
        Gpu {
            mappings: BTreeMap::new(),
            registers: BTreeMap::new(),
            uploads: BTreeMap::new(),
            macros: BTreeMap::new(),
            pending_macro: None,
            reported_formats: Default::default(),
            trace: false,
            log: Vec::new(),
            dumped_programs: Default::default(),
            cb_bindings: BTreeMap::new(),
            draw_indexed: BTreeMap::new(),
            reported_notes: Default::default(),
            epoch: std::time::Instant::now(),
            next_small: VA_SMALL_BASE,
            next_big: VA_BIG_BASE,
            syncpoints: [0; SYNCPOINTS],
            next_syncpoint: 18,
            subchannels: BTreeMap::new(),
            stats: GpuStats::default(),
        }
    }
}

impl Gpu {
    /// Reserves GPU address space (ALLOC_SPACE); fixed requests keep their offset.
    pub fn alloc_space(&mut self, size: u64, page_size: u64, fixed: Option<u64>) -> u64 {
        if let Some(off) = fixed {
            return off;
        }
        let align = page_size.max(0x1000);
        let next = if page_size >= BIG_PAGE { &mut self.next_big } else { &mut self.next_small };
        let off = next.next_multiple_of(align);
        *next = off + size.next_multiple_of(align);
        off
    }

    /// Maps `size` bytes of guest memory at `cpu` to a GPU address.
    pub fn map(&mut self, cpu: u64, size: u64, fixed: Option<u64>, page_size: u64) -> u64 {
        let va = fixed.unwrap_or_else(|| self.alloc_space(size, page_size, None));
        self.mappings.insert(va, Mapping { size, cpu });
        va
    }

    pub fn unmap(&mut self, va: u64) {
        self.mappings.remove(&va);
    }

    /// Translates a GPU address to a guest address.
    pub fn translate(&self, va: u64) -> Option<u64> {
        let (&base, m) = self.mappings.range(..=va).next_back()?;
        (va - base < m.size).then(|| m.cpu + (va - base))
    }

    pub fn new_syncpoint(&mut self) -> u32 {
        let id = self.next_syncpoint;
        self.next_syncpoint = (self.next_syncpoint + 1) % SYNCPOINTS as u32;
        id
    }

    pub fn syncpoint_value(&self, id: u32) -> u32 {
        self.syncpoints.get(id as usize).copied().unwrap_or(0)
    }

    /// Increments a syncpoint (work "completes" immediately) and returns its new value.
    pub fn increment(&mut self, id: u32, by: u32) -> u32 {
        let s = &mut self.syncpoints[id as usize % SYNCPOINTS];
        *s = s.wrapping_add(by);
        *s
    }

    pub fn bind_class(&mut self, channel: u32, class: u32) {
        // Classes bind to subchannels in the order deko3d/nvn use (via SET_OBJECT);
        // remember them per channel so method calls can be attributed.
        let subs = self.subchannels.entry(channel).or_insert([0; 8]);
        if let Some(slot) = subs.iter_mut().find(|c| **c == 0) {
            *slot = class;
        }
    }

    /// Processes GPFIFO entries submitted on `channel`, executing the
    /// operations that write memory (semaphores, inline-to-memory, DMA copies).
    pub fn submit(&mut self, mem: &mut GuestMemory, channel: u32, entries: &[u64]) {
        self.stats.submissions += 1;
        for &e in entries {
            let va = e & 0xFF_FFFF_FFFC;
            let len = ((e >> 42) & 0x1F_FFFF) as usize;
            if len == 0 {
                continue;
            }
            let Some(cpu) = self.translate(va) else {
                self.stats.unmapped_reads += 1;
                continue;
            };
            let Ok(bytes) = mem.read_vec(cpu, len * 4) else {
                self.stats.unmapped_reads += 1;
                continue;
            };
            let words: Vec<u32> = bytes.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect();
            self.stats.command_words += words.len() as u64;
            for call in decode(&words) {
                self.execute(mem, channel, call);
            }
        }
        self.flush_macro(mem);
    }

    fn execute(&mut self, mem: &mut GuestMemory, channel: u32, call: MethodCall) {
        let subs = self.subchannels.entry(channel).or_insert([0; 8]);
        // Method 0 (SET_OBJECT) binds a class to the subchannel.
        if call.method == 0 {
            subs[call.subchannel as usize] = call.arg & 0xFFFF;
        }
        let class = subs[call.subchannel as usize];
        self.stats.methods += 1;
        *self.stats.methods_by_class.entry(class).or_default() += 1;
        // Macro calls: 0xE00 + 2n starts a call of macro n, 0xE01 + 2n adds parameters.
        if class == class::THREED && call.method >= method3d::MACRO_CALL_FIRST {
            let index = ((call.method - method3d::MACRO_CALL_FIRST) / 2) as usize;
            let start = call.method.is_multiple_of(2);
            match &mut self.pending_macro {
                Some((ch, idx, params)) if !start && *ch == channel && *idx == index => params.push(call.arg),
                _ => {
                    self.flush_macro(mem);
                    self.pending_macro = Some((channel, index, vec![call.arg]));
                    self.stats.macro_calls += 1;
                }
            }
            return;
        }
        self.flush_macro(mem);
        // Methods below 0x40 belong to the channel (host) itself, whatever the subchannel.
        let class = if call.method < 0x40 { class::GPFIFO } else { class };
        self.write_method(mem, channel, class, call.method, call.arg);
    }

    /// Runs the macro call collected so far, if any.
    fn flush_macro(&mut self, mem: &mut GuestMemory) {
        let Some((channel, index, params)) = self.pending_macro.take() else { return };
        let engine = self.macros.remove(&channel).unwrap_or_default();
        struct Host<'a> {
            gpu: &'a mut Gpu,
            mem: &'a mut GuestMemory,
            channel: u32,
        }
        impl crate::mme::MmeHost for Host<'_> {
            fn read(&mut self, method: u32) -> u32 {
                self.gpu
                    .registers
                    .get(&(self.channel, class::THREED))
                    .map(|r| r[method as usize & 0xFFF])
                    .unwrap_or(0)
            }
            fn send(&mut self, method: u32, value: u32) {
                self.gpu.write_method(self.mem, self.channel, class::THREED, method, value);
            }
        }
        engine.call(index, &params, &mut Host { gpu: self, mem, channel });
        self.macros.insert(channel, engine);
    }

    /// Writes an engine register and performs the method's action.
    fn write_method(&mut self, mem: &mut GuestMemory, channel: u32, class: u32, method: u32, arg: u32) {
        let regs = self.registers.entry((channel, class)).or_insert_with(|| new_registers(class));
        let m = method as usize & 0xFFF;
        let is_i2m_class = class == class::INLINE_TO_MEMORY || class == class::THREED || class == class::COMPUTE;
        if !(is_i2m_class && method == method::I2M_LOAD_INLINE_DATA) {
            regs[m] = arg;
        }
        let r = |i: u32| regs[i as usize];
        match (class, method) {
            (class::THREED, method::MME_CODE_POINTER) => self.macros.entry(channel).or_default().code_ptr = arg as usize,
            (class::THREED, method::MME_CODE) => self.macros.entry(channel).or_default().upload_code(arg),
            (class::THREED, method::MME_START_POINTER) => self.macros.entry(channel).or_default().start_ptr = arg as usize,
            (class::THREED, method::MME_START) => self.macros.entry(channel).or_default().upload_start(arg),
            (class::GPFIFO, method::SEMAPHORE_D) => {
                let addr = ((r(method::SEMAPHORE_A) as u64 & 0xFF) << 32) | r(method::SEMAPHORE_B) as u64;
                let payload = r(method::SEMAPHORE_C);
                // OPERATION bits 4:0: 2 = release; RELEASE_SIZE bit 24: 1 = 4 bytes.
                if arg & 0x1F == 2 {
                    self.release(mem, addr, payload, arg & (1 << 24) == 0);
                }
            }
            (class::THREED | class::COMPUTE, method::REPORT_SEMAPHORE_D) => {
                let addr = ((r(method::REPORT_SEMAPHORE_A) as u64 & 0xFF) << 32) | r(method::REPORT_SEMAPHORE_B) as u64;
                let payload = r(method::REPORT_SEMAPHORE_C);
                // OPERATION bits 1:0: 0 = release, 2 = report counter; STRUCTURE_SIZE bit 28: 1 = one word.
                let four_words = arg & (1 << 28) == 0;
                match arg & 3 {
                    0 => self.release(mem, addr, payload, four_words),
                    2 => self.release(mem, addr, 0, four_words),
                    _ => {}
                }
            }
            (class::INLINE_TO_MEMORY | class::THREED | class::COMPUTE, method::I2M_LAUNCH_DMA) => {
                let dst = ((r(method::I2M_OFFSET_OUT_UPPER) as u64 & 0xFF) << 32) | r(method::I2M_OFFSET_OUT) as u64;
                let job = InlineUpload {
                    dst,
                    line_length: r(method::I2M_LINE_LENGTH_IN) as usize,
                    line_count: r(method::I2M_LINE_COUNT).max(1) as usize,
                    pitch_out: r(method::I2M_PITCH_OUT) as usize,
                    pitch_layout: arg & 1 == 1,
                    data: Vec::new(),
                };
                self.uploads.insert((channel, class), job);
            }
            (class::INLINE_TO_MEMORY | class::THREED | class::COMPUTE, method::I2M_LOAD_INLINE_DATA) => {
                let done = match self.uploads.get_mut(&(channel, class)) {
                    Some(job) => {
                        job.data.extend_from_slice(&arg.to_le_bytes());
                        job.data.len() >= job.line_length * job.line_count
                    }
                    None => false,
                };
                if done && let Some(job) = self.uploads.remove(&(channel, class)) {
                    self.finish_upload(mem, job);
                }
            }
            (class::DMA_COPY, method::DMA_LAUNCH) => self.dma_copy(mem, channel, arg),
            (class::THREED, method3d::CLEAR_BUFFERS) => self.clear(mem, channel, arg),
            (class::THREED, method3d::END) => {
                self.stats.draws += 1;
                if self.trace {
                    self.trace_draw(mem, channel);
                }
                self.draw(mem, channel);
            }
            (class::THREED, method3d::VERTEX_ARRAY_COUNT) => {
                self.draw_indexed.insert(channel, false);
            }
            (class::THREED, method3d::INDEX_BUFFER_COUNT) => {
                self.draw_indexed.insert(channel, true);
            }
            (class::THREED, method3d::LOAD_CB..=method3d::LOAD_CB_LAST) => {
                let va = ((r(method3d::CB_SELECTOR + 1) as u64 & 0xFF) << 32) | r(method3d::CB_SELECTOR + 2) as u64;
                let offset = r(method3d::LOAD_CB_OFFSET);
                if let Some(cpu) = self.translate(va + offset as u64) {
                    let _ = mem.write_u32(cpu, arg);
                }
                if let Some(regs) = self.registers.get_mut(&(channel, class)) {
                    regs[method3d::LOAD_CB_OFFSET as usize] = offset.wrapping_add(4);
                }
            }
            (class::THREED, m)
                if (method3d::BIND_GROUP_CB..method3d::BIND_GROUP_CB + 8 * 5).contains(&m) && (m - method3d::BIND_GROUP_CB).is_multiple_of(8) =>
            {
                let group = ((m - method3d::BIND_GROUP_CB) / 8) as usize;
                let slot = ((arg >> 4) & 0x1F) as usize;
                let binding = (arg & 1 == 1).then(|| {
                    let va = ((r(method3d::CB_SELECTOR + 1) as u64 & 0xFF) << 32) | r(method3d::CB_SELECTOR + 2) as u64;
                    (va, r(method3d::CB_SELECTOR))
                });
                if slot < crate::raster::CB_SLOTS {
                    self.cb_bindings
                        .entry(channel)
                        .or_insert([[None; crate::raster::CB_SLOTS]; crate::raster::CB_GROUPS])[group][slot] = binding;
                }
            }
            _ => {}
        }
    }

    /// Runs a draw through the software rasteriser.
    fn draw(&mut self, mem: &mut GuestMemory, channel: u32) {
        let Some(regs) = self.registers.get(&(channel, class::THREED)) else { return };
        let none = [[None; crate::raster::CB_SLOTS]; crate::raster::CB_GROUPS];
        let draw = crate::raster::Draw {
            regs,
            translate: &|va| self.translate(va),
            cbufs: self.cb_bindings.get(&channel).unwrap_or(&none),
            indexed: self.draw_indexed.get(&channel).copied().unwrap_or(false),
        };
        let report = crate::raster::draw(mem, &draw);
        self.stats.triangles += report.triangles;
        self.stats.pixels += report.pixels;
        for n in report.notes {
            if self.reported_notes.insert(n.clone()) {
                eprintln!("swrc: gpu: {n}");
                self.log.push(format!("[gpu] {n}"));
            }
        }
    }

    fn trace_draw(&mut self, mem: &GuestMemory, channel: u32) {
        let regs = &self.registers[&(channel, class::THREED)];
        let r = |i: u32| regs[i as usize];
        let region = ((r(method3d::PROGRAM_REGION_A) as u64 & 0xFF) << 32) | r(method3d::PROGRAM_REGION_B) as u64;
        let mut lines = vec![format!(
            "[gpu] draw: begin 0x{:x}, vertices {}+{}, program region 0x{region:x}",
            r(method3d::BEGIN),
            r(method3d::VERTEX_ARRAY_START),
            r(method3d::VERTEX_ARRAY_COUNT)
        )];
        if let Some(groups) = self.cb_bindings.get(&channel) {
            for (g, slots) in groups.iter().enumerate() {
                let bound: Vec<String> = slots
                    .iter()
                    .enumerate()
                    .filter_map(|(i, b)| b.map(|(va, size)| format!("c[{i}]=0x{va:x}+0x{size:x}")))
                    .collect();
                if !bound.is_empty() {
                    lines.push(format!("[gpu]   group {g} constant buffers: {}", bound.join(" ")));
                }
            }
        }
        let mut dumps = Vec::new();
        for stage in 0..6u32 {
            let base = method3d::PIPELINE + stage * 16;
            let shader = r(base);
            if shader & 1 == 0 {
                continue;
            }
            let offset = r(base + 1);
            lines.push(format!(
                "[gpu]   stage {stage}: type {}, program +0x{offset:x}, {} registers",
                (shader >> 4) & 0xF,
                r(base + 3)
            ));
            let va = region + offset as u64;
            if !self.dumped_programs.contains(&va) {
                dumps.push((stage, va));
            }
        }
        for (stage, va) in dumps {
            self.dumped_programs.insert(va);
            if let Some(cpu) = self.translate(va)
                && let Ok(bytes) = mem.read_vec(cpu, 0x50 + 0x400)
            {
                let words: Vec<String> = bytes.as_chunks::<8>().0.iter().map(|c| format!("{:016x}", u64::from_le_bytes(*c))).collect();
                lines.push(format!("[gpu]   stage {stage} program at 0x{va:x}: {}", words.join(" ")));
            }
        }
        self.log.extend(lines);
    }

    /// CLEAR_BUFFERS: fills a colour render target with the clear colour.
    /// Every pixel gets the same value, so the whole surface span can be
    /// filled without per-pixel tiling, for linear and block-linear layouts.
    fn clear(&mut self, mem: &mut GuestMemory, channel: u32, arg: u32) {
        let regs = &self.registers[&(channel, class::THREED)];
        let r = |i: u32| regs[i as usize];
        let mask = (arg >> 2) & 0xF;
        let rt = (arg >> 6) & 0xF;
        if mask == 0 {
            // Depth/stencil-only clears: the depth buffer is not emulated yet.
            self.stats.unsupported += 1;
            return;
        }
        let base = method3d::RT_BASE + rt * 0x10;
        let va = ((r(base) as u64 & 0xFF) << 32) | r(base + 1) as u64;
        let (width, height, format, tile) = (r(base + 2), r(base + 3), r(base + 4), r(base + 5));
        let layers = r(base + 6).max(1);
        let color = [0, 1, 2, 3].map(|i| f32::from_bits(r(method3d::CLEAR_COLOR + i)));
        let Some((pixel, bpp)) = pack_color(format, color) else {
            self.stats.unsupported += 1;
            if self.reported_formats.insert(format) {
                eprintln!("swrc: gpu: clear of render-target format 0x{format:X} is not supported yet");
            }
            return;
        };
        let linear = tile & 0x1000 != 0;
        let block_height = 8u64 << ((tile >> 4) & 0xF).min(5);
        let size = if linear {
            width as u64 * height as u64
        } else {
            let row_bytes = (width as u64 * bpp as u64).next_multiple_of(64);
            row_bytes * (height as u64).next_multiple_of(block_height)
        } * layers as u64;
        let Some(cpu) = self.translate(va) else {
            self.stats.unmapped_reads += 1;
            return;
        };
        let channel_mask = channel_byte_mask(format, mask, bpp);
        let Ok(mut bytes) = mem.read_vec(cpu, size as usize) else {
            self.stats.unmapped_reads += 1;
            return;
        };
        for px in bytes.chunks_exact_mut(bpp) {
            for i in 0..bpp {
                px[i] = (px[i] & !channel_mask[i]) | (pixel[i] & channel_mask[i]);
            }
        }
        let _ = mem.write(cpu, &bytes);
        self.stats.clears += 1;
    }

    /// Semaphore release: the payload, plus a timestamp in the four-word form.
    fn release(&mut self, mem: &mut GuestMemory, va: u64, payload: u32, four_words: bool) {
        let Some(cpu) = self.translate(va) else {
            self.stats.unmapped_reads += 1;
            return;
        };
        let _ = mem.write_u32(cpu, payload);
        if four_words {
            let _ = mem.write_u32(cpu + 4, 0);
            let _ = mem.write_u64(cpu + 8, self.timestamp());
        }
        self.stats.semaphores += 1;
    }

    fn timestamp(&self) -> u64 {
        // GPU timestamps are nanoseconds.
        self.epoch.elapsed().as_nanos() as u64
    }

    fn finish_upload(&mut self, mem: &mut GuestMemory, job: InlineUpload) {
        if !job.pitch_layout && job.line_count > 1 {
            self.stats.unsupported += 1;
            return;
        }
        for line in 0..job.line_count {
            let src = &job.data[line * job.line_length..(line + 1) * job.line_length];
            let va = job.dst + (line * job.pitch_out) as u64;
            match self.translate(va) {
                Some(cpu) => {
                    let _ = mem.write(cpu, src);
                }
                None => self.stats.unmapped_reads += 1,
            }
        }
        self.stats.uploads += 1;
    }

    fn dma_copy(&mut self, mem: &mut GuestMemory, channel: u32, launch: u32) {
        let regs = &self.registers[&(channel, class::DMA_COPY)];
        let r = |i: u32| regs[i as usize];
        let src = ((r(method::DMA_OFFSET_IN_UPPER) as u64 & 0xFF) << 32) | r(method::DMA_OFFSET_IN) as u64;
        let dst = ((r(method::DMA_OFFSET_OUT_UPPER) as u64 & 0xFF) << 32) | r(method::DMA_OFFSET_OUT) as u64;
        let (pitch_in, pitch_out) = (r(method::DMA_PITCH_IN) as u64, r(method::DMA_PITCH_OUT) as u64);
        let (len, lines) = (r(method::DMA_LINE_LENGTH_IN) as u64, r(method::DMA_LINE_COUNT).max(1) as u64);
        let (sem_a, sem_b, sem_payload) = (r(method::DMA_SEMAPHORE_A), r(method::DMA_SEMAPHORE_B), r(method::DMA_SEMAPHORE_PAYLOAD));
        // LAUNCH_DMA: SRC/DST_MEMORY_LAYOUT bits 7/8 (1 = pitch), MULTI_LINE bit 9.
        let pitch = launch & (1 << 7) != 0 && launch & (1 << 8) != 0;
        let lines = if launch & (1 << 9) != 0 { lines } else { 1 };
        if pitch && len > 0 {
            for line in 0..lines {
                let (s, d) = (self.translate(src + line * pitch_in), self.translate(dst + line * pitch_out));
                match (s, d) {
                    (Some(s), Some(d)) => {
                        let _ = mem.copy(d, s, len);
                    }
                    _ => self.stats.unmapped_reads += 1,
                }
            }
            self.stats.copies += 1;
        } else if len > 0 {
            self.stats.unsupported += 1;
        }
        // SEMAPHORE_TYPE bits 4:3: 1 = release one word, 2 = release four words.
        match (launch >> 3) & 3 {
            1 | 2 => {
                let va = ((sem_a as u64 & 0xFF) << 32) | sem_b as u64;
                self.release(mem, va, sem_payload, (launch >> 3) & 3 == 2);
            }
            _ => {}
        }
    }
}

/// An inline-to-memory transfer collecting its data words.
struct InlineUpload {
    dst: u64,
    line_length: usize,
    line_count: usize,
    pitch_out: usize,
    pitch_layout: bool,
    data: Vec<u8>,
}

/// A fresh register file; 3D defaults the guest may rely on without setting.
fn new_registers(class: u32) -> Vec<u32> {
    let mut regs = vec![0; 0x1000];
    if class == class::THREED {
        // All colour channels writable; one render target (RT0).
        for i in 0..8 {
            regs[(method3d::CT_WRITE + i) as usize] = 0x1111;
        }
        regs[method3d::CT_SELECT as usize] = 1;
    }
    regs
}

/// Method numbers (word indices) of the memory-writing operations.
pub mod method {
    // 3D engine macro upload.
    pub const MME_CODE_POINTER: u32 = 0x45;
    pub const MME_CODE: u32 = 0x46;
    pub const MME_START_POINTER: u32 = 0x47;
    pub const MME_START: u32 = 0x48;
    // Host class (GPFIFO) semaphore.
    pub const SEMAPHORE_A: u32 = 0x04;
    pub const SEMAPHORE_B: u32 = 0x05;
    pub const SEMAPHORE_C: u32 = 0x06;
    pub const SEMAPHORE_D: u32 = 0x07;
    // Inline-to-memory (also present in the 3D and compute classes).
    pub const I2M_LINE_LENGTH_IN: u32 = 0x60;
    pub const I2M_LINE_COUNT: u32 = 0x61;
    pub const I2M_OFFSET_OUT_UPPER: u32 = 0x62;
    pub const I2M_OFFSET_OUT: u32 = 0x63;
    pub const I2M_PITCH_OUT: u32 = 0x64;
    pub const I2M_LAUNCH_DMA: u32 = 0x6C;
    pub const I2M_LOAD_INLINE_DATA: u32 = 0x6D;
    // 3D / compute report semaphore.
    pub const REPORT_SEMAPHORE_A: u32 = 0x6C0;
    pub const REPORT_SEMAPHORE_B: u32 = 0x6C1;
    pub const REPORT_SEMAPHORE_C: u32 = 0x6C2;
    pub const REPORT_SEMAPHORE_D: u32 = 0x6C3;
    // DMA copy engine.
    pub const DMA_LAUNCH: u32 = 0xC0;
    pub const DMA_SEMAPHORE_A: u32 = 0x90;
    pub const DMA_SEMAPHORE_B: u32 = 0x91;
    pub const DMA_SEMAPHORE_PAYLOAD: u32 = 0x92;
    pub const DMA_OFFSET_IN_UPPER: u32 = 0x100;
    pub const DMA_OFFSET_IN: u32 = 0x101;
    pub const DMA_OFFSET_OUT_UPPER: u32 = 0x102;
    pub const DMA_OFFSET_OUT: u32 = 0x103;
    pub const DMA_PITCH_IN: u32 = 0x104;
    pub const DMA_PITCH_OUT: u32 = 0x105;
    pub const DMA_LINE_LENGTH_IN: u32 = 0x106;
    pub const DMA_LINE_COUNT: u32 = 0x107;
}

/// Render-target colour formats (Maxwell RT_FORMAT values).
pub mod rt_format {
    pub const RGBA32F: u32 = 0xC0;
    pub const RGBA16F: u32 = 0xCA;
    pub const BGRA8_UNORM: u32 = 0xCF;
    pub const BGRA8_SRGB: u32 = 0xD0;
    pub const RGB10A2_UNORM: u32 = 0xD1;
    pub const RGBA8_UNORM: u32 = 0xD5;
    pub const RGBA8_SRGB: u32 = 0xD6;
    pub const B5G6R5_UNORM: u32 = 0xE8;
}

fn unorm8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn linear_to_srgb(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

fn f16_bits(v: f32) -> u16 {
    // Round-to-nearest conversion of finite values; clear colours are small.
    let b = v.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xFF) as i32 - 127 + 15;
    let man = b & 0x7F_FFFF;
    if exp <= 0 {
        return sign;
    }
    if exp >= 31 {
        return sign | 0x7C00;
    }
    sign | ((exp as u16) << 10) | ((man + 0x1000) >> 13) as u16
}

/// Packs a clear colour for a render-target format: (bytes, bytes per pixel).
pub fn pack_color(format: u32, c: [f32; 4]) -> Option<(Vec<u8>, usize)> {
    use rt_format::*;
    let [r, g, b, a] = c;
    Some(match format {
        RGBA8_UNORM => (vec![unorm8(r), unorm8(g), unorm8(b), unorm8(a)], 4),
        RGBA8_SRGB => (
            vec![unorm8(linear_to_srgb(r)), unorm8(linear_to_srgb(g)), unorm8(linear_to_srgb(b)), unorm8(a)],
            4,
        ),
        BGRA8_UNORM => (vec![unorm8(b), unorm8(g), unorm8(r), unorm8(a)], 4),
        BGRA8_SRGB => (
            vec![unorm8(linear_to_srgb(b)), unorm8(linear_to_srgb(g)), unorm8(linear_to_srgb(r)), unorm8(a)],
            4,
        ),
        RGB10A2_UNORM => {
            let q = |v: f32, max: f32| (v.clamp(0.0, 1.0) * max).round() as u32;
            let v = q(r, 1023.0) | (q(g, 1023.0) << 10) | (q(b, 1023.0) << 20) | (q(a, 3.0) << 30);
            (v.to_le_bytes().to_vec(), 4)
        }
        B5G6R5_UNORM => {
            let q = |v: f32, max: f32| (v.clamp(0.0, 1.0) * max).round() as u16;
            let v = q(b, 31.0) | (q(g, 63.0) << 5) | (q(r, 31.0) << 11);
            (v.to_le_bytes().to_vec(), 2)
        }
        RGBA16F => (c.iter().flat_map(|v| f16_bits(*v).to_le_bytes()).collect(), 8),
        RGBA32F => (c.iter().flat_map(|v| v.to_le_bytes()).collect(), 16),
        _ => return None,
    })
}

/// Byte mask of the colour channels enabled in `mask` (bit 0 = R .. bit 3 = A).
pub fn channel_byte_mask(format: u32, mask: u32, bpp: usize) -> Vec<u8> {
    use rt_format::*;
    if mask == 0xF {
        return vec![0xFF; bpp];
    }
    let on = |i: u32| mask & (1 << i) != 0;
    let byte = |b: bool| if b { 0xFF } else { 0 };
    match format {
        RGBA8_UNORM | RGBA8_SRGB => vec![byte(on(0)), byte(on(1)), byte(on(2)), byte(on(3))],
        BGRA8_UNORM | BGRA8_SRGB => vec![byte(on(2)), byte(on(1)), byte(on(0)), byte(on(3))],
        RGBA16F => (0..4).flat_map(|i| [byte(on(i)); 2]).collect(),
        RGBA32F => (0..4).flat_map(|i| [byte(on(i)); 4]).collect(),
        // Packed formats: partial masks fall back to writing every channel.
        _ => vec![0xFF; bpp],
    }
}

/// GPU characteristics for GET_CHARACTERISTICS (values from libnx's ioctl.h).
pub fn characteristics() -> Vec<u8> {
    let mut v = Vec::with_capacity(0xA0);
    let u32s = |v: &mut Vec<u8>, xs: &[u32]| xs.iter().for_each(|x| v.extend_from_slice(&x.to_le_bytes()));
    u32s(&mut v, &[0x120, 0xB, 0xA1, 0x1]);
    v.extend_from_slice(&0x40000u64.to_le_bytes());
    v.extend_from_slice(&0u64.to_le_bytes());
    u32s(&mut v, &[0x2, 0x20, 0x20000, 0x20000, 0x1B, 0x30000, 0x1, 0x503, 0x503, 0x80, 0x28, 0]);
    v.extend_from_slice(&0x55u64.to_le_bytes());
    u32s(
        &mut v,
        &[
            class::TWOD,
            class::THREED,
            class::COMPUTE,
            class::GPFIFO,
            class::INLINE_TO_MEMORY,
            class::DMA_COPY,
            0x1,
            0x0,
            0x2,
            0x1,
            0x0,
            0x1,
            0x21D70,
            0x0,
        ],
    );
    v.extend_from_slice(&0x62_3032_6D67u64.to_le_bytes());
    v.extend_from_slice(&0u64.to_le_bytes());
    v
}

/// ZCULL_GET_INFO values (from libnx's ioctl.h).
pub fn zcull_info() -> Vec<u8> {
    [0x20u32, 0x20, 0x400, 0x800, 0x20, 0x20, 0xC0, 0x20, 0x40, 0x10]
        .iter()
        .flat_map(|x| x.to_le_bytes())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_method_headers() {
        // inc: subch 1, method 0x10, two args; non-inc: method 0x20 x2;
        // immediate: method 0x30 = 5; inc-once: method 0x40, three args.
        let words = [
            (1 << 29) | (2 << 16) | (1 << 13) | 0x10,
            0xA,
            0xB,
            (3 << 29) | (2 << 16) | 0x20,
            1,
            2,
            (4 << 29) | (5 << 16) | 0x30,
            (5 << 29) | (3 << 16) | 0x40,
            7,
            8,
            9,
        ];
        let calls: Vec<(u32, u32, u32)> = decode(&words).iter().map(|c| (c.subchannel, c.method, c.arg)).collect();
        assert_eq!(
            calls,
            [
                (1, 0x10, 0xA),
                (1, 0x11, 0xB),
                (0, 0x20, 1),
                (0, 0x20, 2),
                (0, 0x30, 5),
                (0, 0x40, 7),
                (0, 0x41, 8),
                (0, 0x41, 9)
            ]
        );
    }

    #[test]
    fn characteristics_layout() {
        let c = characteristics();
        assert_eq!(c.len(), 0xA0);
        let at = |o: usize| u32::from_le_bytes(c[o..o + 4].try_into().unwrap());
        assert_eq!(at(0), 0x120);
        // threed_class sits after the u64 flags at 0x50.
        assert_eq!(at(0x5C), class::THREED);
    }

    fn header(op: u32, count: u32, subch: u32, method: u32) -> u32 {
        (op << 29) | (count << 16) | (subch << 13) | method
    }

    #[test]
    fn executes_semaphores_and_inline_uploads() {
        use crate::memory::{perm, state};
        let mut mem = GuestMemory::new().unwrap();
        let (cpu, cmd_cpu) = (0x10_0000u64, 0x20_0000u64);
        mem.map(cpu, 0x1000, state::HEAP, perm::RW).unwrap();
        mem.map(cmd_cpu, 0x1000, state::HEAP, perm::RW).unwrap();
        let mut g = Gpu::default();
        let data_va = g.map(cpu, 0x1000, None, 0x1000);
        let cmd_va = g.map(cmd_cpu, 0x1000, None, 0x1000);
        let (hi, lo) = ((data_va >> 32) as u32, data_va as u32);
        let words = [
            // subchannel 0 = 3D
            header(1, 1, 0, 0),
            class::THREED,
            // host semaphore release (4 bytes) of 0x1234 at data+0
            header(1, 4, 0, method::SEMAPHORE_A),
            hi,
            lo,
            0x1234,
            2 | (1 << 24),
            // 3D report semaphore, four words, payload 7 at data+0x10
            header(1, 4, 0, method::REPORT_SEMAPHORE_A),
            hi,
            lo + 0x10,
            7,
            0,
            // inline upload of 8 bytes to data+0x40
            header(1, 5, 0, method::I2M_LINE_LENGTH_IN),
            8,
            1,
            hi,
            lo + 0x40,
            0,
            header(4, 1, 0, method::I2M_LAUNCH_DMA),
            header(3, 2, 0, method::I2M_LOAD_INLINE_DATA),
            0xAABB_CCDD,
            0x1122_3344,
        ];
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        mem.write(cmd_cpu, &bytes).unwrap();
        g.submit(&mut mem, 1, &[cmd_va | ((words.len() as u64) << 42)]);
        assert_eq!(mem.read_u32(cpu).unwrap(), 0x1234);
        assert_eq!(mem.read_u32(cpu + 0x10).unwrap(), 7);
        assert_ne!(mem.read_u64(cpu + 0x18).unwrap(), 0, "four-word form has a timestamp");
        assert_eq!(mem.read_u32(cpu + 0x40).unwrap(), 0xAABB_CCDD);
        assert_eq!(mem.read_u32(cpu + 0x44).unwrap(), 0x1122_3344);
        assert_eq!((g.stats.semaphores, g.stats.uploads), (2, 1));
    }

    #[test]
    fn macro_call_clears_a_block_linear_render_target() {
        use crate::memory::{perm, state};
        let mut mem = GuestMemory::new().unwrap();
        let (rt_cpu, cmd_cpu) = (0x10_0000u64, 0x20_0000u64);
        mem.map(rt_cpu, 0x1000, state::HEAP, perm::RW).unwrap();
        mem.map(cmd_cpu, 0x1000, state::HEAP, perm::RW).unwrap();
        let mut g = Gpu::default();
        let rt_va = g.map(rt_cpu, 0x1000, None, 0x1000);
        let cmd_va = g.map(cmd_cpu, 0x1000, None, 0x1000);
        // Macro 0: set method CLEAR_BUFFERS, send its first parameter, exit.
        let macro_code = [
            1 | (2 << 4) | (method3d::CLEAR_BUFFERS << 14), // addi r0 + 0x674 -> MoveAndSetMethod
            (4 << 4) | (1 << 7) | (1 << 11),                // add r1 + r0 -> MoveAndSend, exit
            0x11,                                           // nop (delay slot)
        ];
        let rt = method3d::RT_BASE;
        let mut words = vec![header(1, 1, 0, 0), class::THREED];
        words.extend([header(1, 1, 0, method::MME_CODE_POINTER), 0]);
        words.push(header(3, macro_code.len() as u32, 0, method::MME_CODE));
        words.extend(macro_code);
        words.extend([header(1, 2, 0, method::MME_START_POINTER), 0, 0]);
        // RT0: 16x8 RGBA8, block-linear with one GOB of height.
        words.extend([header(1, 6, 0, rt), (rt_va >> 32) as u32, rt_va as u32, 16, 8, rt_format::RGBA8_UNORM, 0]);
        words.extend([
            header(1, 4, 0, method3d::CLEAR_COLOR),
            0.0f32.to_bits(),
            0.5f32.to_bits(),
            1.0f32.to_bits(),
            1.0f32.to_bits(),
        ]);
        // Call macro 0 with the clear argument (RGBA mask, render target 0).
        words.extend([header(1, 1, 0, method3d::MACRO_CALL_FIRST), 0xF << 2]);
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        mem.write(cmd_cpu, &bytes).unwrap();
        g.submit(&mut mem, 1, &[cmd_va | ((words.len() as u64) << 42)]);
        let out = mem.read_vec(rt_cpu, 16 * 4 * 8).unwrap();
        assert!(out.chunks(4).all(|p| p == [0, 128, 255, 255]), "{:?}", &out[..8]);
        assert_eq!(mem.read_u32(rt_cpu + 512).unwrap(), 0, "nothing written past the surface");
        assert_eq!((g.stats.macro_calls, g.stats.clears), (1, 1));
    }

    #[test]
    fn packs_clear_colours() {
        assert_eq!(pack_color(rt_format::RGBA8_UNORM, [0.125, 0.294, 0.478, 1.0]).unwrap().0, [32, 75, 122, 255]);
        assert_eq!(pack_color(rt_format::BGRA8_UNORM, [1.0, 0.0, 0.0, 1.0]).unwrap().0, [0, 0, 255, 255]);
        assert_eq!(pack_color(rt_format::B5G6R5_UNORM, [1.0, 0.0, 0.0, 1.0]).unwrap().0, 0xF800u16.to_le_bytes());
        assert_eq!(pack_color(rt_format::RGBA16F, [1.0, 0.5, 0.0, 1.0]).unwrap().0[..4], [0x00, 0x3C, 0x00, 0x38]);
        assert!(pack_color(0x12, [0.0; 4]).is_none());
    }

    #[test]
    fn address_space_translation() {
        let mut g = Gpu::default();
        let va = g.map(0x1000_0000, 0x3000, None, 0x10000);
        assert_eq!(va % 0x10000, 0);
        assert_eq!(g.translate(va + 0x10), Some(0x1000_0010));
        assert_eq!(g.translate(va + 0x3000), None);
        g.unmap(va);
        assert_eq!(g.translate(va), None);
    }
}
