//! The last draws and dispatches recorded, told when the GPU is lost
//! (SWRC_GPU_TRAIL=1): each with its pipeline's shaders, buffers and
//! descriptors. Where the GPU has VK_AMD_buffer_marker, each writes its
//! number into host memory as it starts and as it ends, so the report says
//! which ones the GPU had started and not finished. (Breath of the Wild lost
//! an RX 9070 XT with a page fault at 0xbeefdeadb000: a buffer descriptor
//! read from unwritten memory; the trail says whose.)

use ash::vk;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Draws kept.
const KEPT: usize = 1024;

static ON: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicU32 = AtomicU32::new(1);

struct State {
    notes: Vec<(u32, String)>,
    names: HashMap<u64, String>,
    marker: Option<ash::amd::buffer_marker::Device>,
    /// Host-visible buffer of two u32: last started, last finished.
    buffer: vk::Buffer,
    ptr: usize,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

thread_local! {
    static DESCRIPTORS: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Whether the trail was asked for.
pub fn wanted() -> bool {
    crate::env_flag!("SWRC_GPU_TRAIL")
}

/// Whether draws are noted.
#[inline]
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Starts the trail (once the device is made). `marker`: the device has
/// VK_AMD_buffer_marker on.
pub fn init(dev: &super::Device, marker: Option<ash::amd::buffer_marker::Device>) {
    if !wanted() {
        return;
    }
    let (buffer, ptr) = if marker.is_some() {
        match super::draw::Resources::host_buffer(dev, 256, vk::BufferUsageFlags::TRANSFER_DST) {
            Ok((b, _m, p)) => {
                unsafe { std::ptr::write_bytes(p, 0, 256) };
                (b, p as usize)
            }
            Err(_) => (vk::Buffer::null(), 0),
        }
    } else {
        (vk::Buffer::null(), 0)
    };
    let marker = marker.filter(|_| ptr != 0);
    eprintln!(
        "[vk] GPU trail on: the last {KEPT} draws are told if the GPU is lost{}",
        if marker.is_some() { " (with AMD buffer markers)" } else { "" }
    );
    *STATE.lock().unwrap() = Some(State { notes: Vec::with_capacity(KEPT), names: HashMap::new(), marker, buffer, ptr });
    ON.store(true, Ordering::Relaxed);
}

/// What `pipeline` is made of (its shaders).
pub fn name(pipeline: vk::Pipeline, what: impl FnOnce() -> String) {
    if !on() {
        return;
    }
    let raw = vk::Handle::as_raw(pipeline);
    if let Some(s) = STATE.lock().unwrap().as_mut()
        && !s.names.contains_key(&raw)
    {
        s.names.insert(raw, what());
    }
}

/// The descriptors the next draw or dispatch on this thread binds.
pub fn descriptors(buffers: &[vk::DescriptorBufferInfo], images: &[vk::DescriptorImageInfo], spans: &[(u32, vk::DescriptorType, bool, usize, usize)]) {
    use std::fmt::Write;
    DESCRIPTORS.with(|d| {
        let mut d = d.borrow_mut();
        d.clear();
        for &(binding, ty, buffer, start, n) in spans {
            let _ = write!(d, " b{binding}:{}", short(ty));
            for i in start..start + n {
                if buffer {
                    let b = buffers[i];
                    let _ = write!(d, "[{:x}+{:x}/{:x}]", vk::Handle::as_raw(b.buffer), b.offset, b.range);
                } else {
                    let b = images[i];
                    let _ = write!(d, "[v{:x} s{:x} l{}]", vk::Handle::as_raw(b.image_view), vk::Handle::as_raw(b.sampler), b.image_layout.as_raw());
                }
            }
        }
    });
}

/// The next draw binds the descriptors pushed before (not pushed again).
pub fn same_descriptors() {
    DESCRIPTORS.with(|d| {
        let mut d = d.borrow_mut();
        d.clear();
        d.push_str(" (descriptors as pushed before)");
    });
}

fn short(ty: vk::DescriptorType) -> &'static str {
    match ty {
        vk::DescriptorType::UNIFORM_BUFFER => "ubo",
        vk::DescriptorType::STORAGE_BUFFER => "ssbo",
        vk::DescriptorType::COMBINED_IMAGE_SAMPLER => "tex",
        vk::DescriptorType::SAMPLED_IMAGE => "img",
        vk::DescriptorType::SAMPLER => "smp",
        vk::DescriptorType::STORAGE_IMAGE => "simg",
        vk::DescriptorType::UNIFORM_TEXEL_BUFFER => "utb",
        vk::DescriptorType::STORAGE_TEXEL_BUFFER => "stb",
        _ => "?",
    }
}

/// Notes a draw or dispatch about to be recorded in `cb` and marks its
/// start; returns its number for `end`.
pub fn begin(d: &ash::Device, cb: vk::CommandBuffer, pipeline: vk::Pipeline, what: impl FnOnce() -> String) -> u32 {
    let _ = d;
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let desc = DESCRIPTORS.with(|x| std::mem::take(&mut *x.borrow_mut()));
    let mut g = STATE.lock().unwrap();
    let Some(s) = g.as_mut() else { return n };
    let note = format!("p{:x} {}{desc}", vk::Handle::as_raw(pipeline), what());
    if s.notes.len() < KEPT {
        s.notes.push((n, note));
    } else {
        s.notes[n as usize % KEPT] = (n, note);
    }
    if let Some(m) = &s.marker {
        unsafe { m.cmd_write_buffer_marker(cb, vk::PipelineStageFlags::TOP_OF_PIPE, s.buffer, 0, n) };
    }
    n
}

/// Marks the end of draw `n`.
pub fn end(cb: vk::CommandBuffer, n: u32) {
    let g = STATE.lock().unwrap();
    if let Some(s) = g.as_ref()
        && let Some(m) = &s.marker
    {
        unsafe { m.cmd_write_buffer_marker(cb, vk::PipelineStageFlags::BOTTOM_OF_PIPE, s.buffer, 4, n) };
    }
}

/// Prints the trail (the GPU is lost).
pub fn report() {
    let g = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let Some(s) = g.as_ref() else { return };
    let (started, finished) = if s.ptr != 0 {
        let p = s.ptr as *const u32;
        unsafe { (std::ptr::read_volatile(p), std::ptr::read_volatile(p.add(1))) }
    } else {
        (0, 0)
    };
    let mut notes: Vec<&(u32, String)> = s.notes.iter().collect();
    notes.sort_by_key(|n| n.0);
    let last = notes.last().map_or(0, |n| n.0);
    if s.ptr != 0 {
        eprintln!("[trail] GPU markers: last draw started {started}, last finished {finished} (last recorded {last})");
    }
    // Around the markers (or the last ones recorded).
    let centre = if s.ptr != 0 && started != 0 { started } else { last };
    let shown: Vec<&&(u32, String)> = notes.iter().filter(|n| n.0 + 40 >= centre && n.0 <= centre + 8).collect();
    let mut seen = std::collections::HashSet::new();
    for (n, note) in shown.iter().map(|x| (x.0, &x.1)) {
        let mark = if s.ptr != 0 && n > finished && n <= started { " <- started, not finished" } else { "" };
        eprintln!("[trail] #{n}{mark}: {note}");
        if let Some(p) = note.split_whitespace().next().and_then(|p| u64::from_str_radix(p.trim_start_matches('p'), 16).ok()) {
            seen.insert(p);
        }
    }
    for p in seen {
        if let Some(name) = s.names.get(&p) {
            eprintln!("[trail] p{p:x} = {name}");
        }
    }
}
