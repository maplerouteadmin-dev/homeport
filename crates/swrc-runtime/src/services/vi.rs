//! `vi:u` display services and the binder buffer queue (Android
//! IGraphicBufferProducer as used on Switch, see libnx display/*.c).

use super::{Ctx, Reply, Service, System, inline_keyboard, unknown, write_out};
use crate::display::{self, PixelFormat, Surface};
use crate::ipc::Request;
use crate::kernel::{Event, Object};
use std::sync::{Arc, Mutex};

/// The display's vsync events (GetDisplayVsyncEvent), signalled 60 times a
/// second by a clock thread. They used to stay signalled: a title that
/// waits on one in a loop (Link's Awakening forwards each vsync to a
/// light event) then spun through hundreds of "vsyncs" a frame, and its
/// title screen, counting them, never settled to take a button.
static VSYNC_EVENTS: Mutex<Vec<std::sync::Weak<Event>>> = Mutex::new(Vec::new());

fn vsync_event() -> Arc<Event> {
    let e = Arc::new(Event::default());
    let mut list = VSYNC_EVENTS.lock().unwrap_or_else(|e| e.into_inner());
    list.retain(|w| w.strong_count() > 0);
    list.push(Arc::downgrade(&e));
    static CLOCK: std::sync::Once = std::sync::Once::new();
    CLOCK.call_once(|| {
        std::thread::Builder::new()
            .name("vsync-event".into())
            .spawn(|| {
                let period = std::time::Duration::from_nanos(16_666_667);
                let mut next = std::time::Instant::now() + period;
                loop {
                    std::thread::sleep(next.saturating_duration_since(std::time::Instant::now()));
                    // Missed ticks (a sleeping machine) are not made up.
                    next = (next + period).max(std::time::Instant::now() - period);
                    for e in VSYNC_EVENTS.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                        if let Some(e) = e.upgrade() {
                            e.signal();
                        }
                    }
                    crate::host::wake();
                }
            })
            .ok();
    });
    e
}

/// Binder object id of the default layer's buffer producer.
pub const BINDER_ID: u32 = 1;
const DISPLAY_ID: u64 = 1;
const MAX_SLOTS: usize = 64;

mod code {
    pub const REQUEST_BUFFER: u32 = 1;
    pub const SET_BUFFER_COUNT: u32 = 2;
    pub const DEQUEUE_BUFFER: u32 = 3;
    pub const DETACH_BUFFER: u32 = 4;
    pub const QUEUE_BUFFER: u32 = 7;
    pub const CANCEL_BUFFER: u32 = 8;
    pub const QUERY: u32 = 9;
    pub const CONNECT: u32 = 10;
    pub const DISCONNECT: u32 = 11;
    pub const ALLOCATE_BUFFERS: u32 = 13;
    pub const SET_PREALLOCATED_BUFFER: u32 = 14;
    pub const GET_BUFFER_HISTORY: u32 = 17;
}
/// Android status codes (negated errno).
const BAD_VALUE: i32 = -22;
const INVALID_OPERATION: i32 = -38;

/// A preallocated buffer for one slot.
#[derive(Clone)]
struct SlotBuffer {
    /// The flattened GraphicBuffer as received (returned by REQUEST_BUFFER).
    flattened: Vec<u8>,
    nvmap_id: u32,
    offset: u32,
    surface: Surface,
}

#[derive(Default)]
pub struct BufferQueue {
    slots: Vec<Option<SlotBuffer>>,
    /// Slot handed out by the most recent dequeue.
    next: usize,
    connected: bool,
}

/// Reads parcels: header, then 4-byte aligned payload.
struct ParcelReader<'a> {
    payload: &'a [u8],
    pos: usize,
}

impl<'a> ParcelReader<'a> {
    fn new(raw: &'a [u8]) -> Option<Self> {
        let rd = |o: usize| raw.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()) as usize);
        let (size, off) = (rd(0)?, rd(4)?);
        Some(ParcelReader {
            payload: raw.get(off..off.checked_add(size)?)?,
            pos: 0,
        })
    }
    fn i32(&mut self) -> i32 {
        let v = self
            .payload
            .get(self.pos..self.pos + 4)
            .map(|s| i32::from_le_bytes(s.try_into().unwrap()))
            .unwrap_or(0);
        self.pos += 4;
        v
    }
    fn bytes(&mut self, n: usize) -> &'a [u8] {
        let s = self.payload.get(self.pos..(self.pos + n).min(self.payload.len())).unwrap_or(&[]);
        self.pos += n.next_multiple_of(4);
        s
    }
    /// Skips the interface token: strict-mode policy and a String16 name.
    fn interface_token(&mut self) {
        self.i32();
        let len = self.i32().max(0) as usize;
        self.bytes((len + 1) * 2);
    }
    fn flattened(&mut self) -> &'a [u8] {
        let len = self.i32().max(0) as usize;
        let _fds = self.i32();
        self.bytes(len)
    }
}

#[derive(Default)]
struct ParcelWriter {
    payload: Vec<u8>,
    /// Offsets of binder objects in the payload (Android's object table,
    /// 4 bytes per entry as the SDK reads it).
    objects: Vec<u32>,
}

impl ParcelWriter {
    fn i32(&mut self, v: i32) -> &mut Self {
        self.payload.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn data(&mut self, d: &[u8]) -> &mut Self {
        self.payload.extend_from_slice(d);
        while !self.payload.len().is_multiple_of(4) {
            self.payload.push(0);
        }
        self
    }
    fn flattened(&mut self, d: &[u8]) -> &mut Self {
        self.i32(d.len() as i32).i32(0).data(d)
    }
    /// Marks a binder object starting at the current payload position.
    fn object_here(&mut self) -> &mut Self {
        self.objects.push(self.payload.len() as u32);
        self
    }
    /// Header {data size, data offset, objects size, objects offset}, the
    /// payload, then the object table.
    fn finish(&self) -> Vec<u8> {
        let objects_size = 4 * self.objects.len() as u32;
        let mut out = Vec::with_capacity(16 + self.payload.len() + objects_size as usize);
        for v in [self.payload.len() as u32, 16, objects_size, 16 + self.payload.len() as u32] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&self.payload);
        for o in &self.objects {
            out.extend_from_slice(&o.to_le_bytes());
        }
        out
    }
}

/// BqBufferOutput {width, height, transformHint, numPendingBuffers}.
fn buffer_output() -> [u8; 16] {
    let mut b = [0u8; 16];
    b[0..4].copy_from_slice(&display::WIDTH.to_le_bytes());
    b[4..8].copy_from_slice(&display::HEIGHT.to_le_bytes());
    b
}

/// Parses the flattened GraphicBuffer libnx sends with SET_PREALLOCATED_BUFFER:
/// 10 header words (magic GBFR ...), then the NvGraphicBuffer after its
/// 12-byte NativeHandle header, so NvGraphicBuffer offset `o` is at `40 + o - 12`.
fn parse_graphic_buffer(flat: &[u8]) -> Option<SlotBuffer> {
    let rd = |o: usize| flat.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()));
    if rd(0)? != 0x4742_4652 {
        return None;
    }
    let nvgb = |o: usize| rd(40 + o - 12);
    let (width, height, format) = (rd(4)?, rd(8)?, rd(16)?);
    let nvmap_id = nvgb(16)?;
    // planes[0] begins at NvGraphicBuffer offset 64.
    let pitch = nvgb(64 + 20)?;
    let offset = nvgb(64 + 28)?;
    let layout = nvgb(64 + 16)?;
    let block_height_log2 = nvgb(64 + 36)?;
    Some(SlotBuffer {
        flattened: flat.to_vec(),
        nvmap_id,
        offset,
        surface: Surface {
            width,
            height,
            pitch,
            format: PixelFormat::from_android(format),
            block_linear: layout == 3,
            block_height_log2: block_height_log2.min(5),
        },
    })
}

impl BufferQueue {
    fn transact(&mut self, sys: &System, ctx: &mut Ctx, code: u32, input: &[u8]) -> Vec<u8> {
        if self.slots.len() < MAX_SLOTS {
            self.slots.resize(MAX_SLOTS, None);
        }
        let mut w = ParcelWriter::default();
        let Some(mut r) = ParcelReader::new(input) else {
            w.i32(BAD_VALUE);
            return w.finish();
        };
        r.interface_token();
        match code {
            code::REQUEST_BUFFER => {
                let slot = r.i32() as usize;
                match self.slots.get(slot).and_then(|s| s.as_ref()) {
                    Some(b) => {
                        let flat = b.flattened.clone();
                        w.i32(1).flattened(&flat).i32(0);
                    }
                    None => {
                        w.i32(0).i32(BAD_VALUE);
                    }
                }
            }
            code::SET_BUFFER_COUNT | code::DETACH_BUFFER | code::DISCONNECT | code::ALLOCATE_BUFFERS => {
                if code == code::DISCONNECT {
                    self.connected = false;
                }
                w.i32(0);
            }
            code::DEQUEUE_BUFFER => {
                let configured: Vec<usize> = (0..MAX_SLOTS).filter(|i| self.slots[*i].is_some()).collect();
                if configured.is_empty() {
                    w.i32(-1).i32(0).i32(INVALID_OPERATION);
                } else {
                    // Round-robin over configured slots, like a consumer that is never behind.
                    let pos = configured.iter().position(|s| *s >= self.next).unwrap_or(0);
                    let slot = configured[pos];
                    self.next = slot + 1;
                    // An empty NvMultiFence (num_fences = 0).
                    w.i32(slot as i32).i32(1).flattened(&[0u8; 0x24]).i32(0);
                }
            }
            code::QUEUE_BUFFER => {
                let slot = r.i32() as usize;
                let crop = queue_crop(r.flattened());
                if let Some(b) = self.slots.get(slot).and_then(|s| s.clone()) {
                    present(sys, ctx, &b, crop);
                }
                w.data(&buffer_output()).i32(0);
            }
            code::CANCEL_BUFFER => {}
            code::SET_PREALLOCATED_BUFFER => {
                let slot = r.i32() as usize;
                let has_input = r.i32() != 0;
                if slot < MAX_SLOTS {
                    self.slots[slot] = if has_input { parse_graphic_buffer(r.flattened()) } else { None };
                    if has_input && self.slots[slot].is_none() {
                        ctx.log.push(format!("[swrc] vi: could not parse the graphic buffer for slot {slot}"));
                    }
                }
            }
            code::QUERY => {
                let v = match r.i32() {
                    0 => display::WIDTH as i32,
                    1 => display::HEIGHT as i32,
                    2 => 1,
                    _ => 0,
                };
                w.i32(v).i32(0);
            }
            code::CONNECT => {
                self.connected = true;
                w.data(&buffer_output()).i32(0);
            }
            // nn::vi::ListFrameHistory (an Unreal Engine 5 title,
            // 0100606026F12000, aborts when it fails). Status first, then
            // the count and the BufferInfo entries (0x1C bytes each), as
            // Ryujinx's IGraphicBufferProducer writes them: no history kept.
            code::GET_BUFFER_HISTORY => {
                w.i32(0).i32(0);
            }
            c => {
                ctx.log.push(format!("[swrc] vi: unimplemented buffer queue transaction {c}"));
                w.i32(INVALID_OPERATION);
            }
        }
        w.finish()
    }
}

/// The crop rectangle of a QueueBufferInput (after its timestamp and
/// auto-timestamp flag: left, top, right, bottom), when it is set.
fn queue_crop(input: &[u8]) -> Option<[i32; 4]> {
    let rd = |o: usize| input.get(o..o + 4).map(|s| i32::from_le_bytes(s.try_into().unwrap()));
    let c = [rd(12)?, rd(16)?, rd(20)?, rd(24)?];
    (c[2] > c[0] && c[3] > c[1] && c[0] >= 0 && c[1] >= 0).then_some(c)
}

/// The part of the frame a queued buffer's crop shows (a game drawing
/// 1280x720 into a 1920x1080 buffer shows only that corner).
fn crop_to(frame: display::Frame, crop: Option<[i32; 4]>) -> display::Frame {
    let Some([l, t, r, b]) = crop else { return frame };
    let (w, h) = (frame.width as i32, frame.height as i32);
    let (r, b) = (r.min(w), b.min(h));
    if (l, t, r, b) == (0, 0, w, h) || l >= r || t >= b || w == 0 || h == 0 {
        return frame;
    }
    let (fw, fh) = (w as f32, h as f32);
    let rect = [l as f32 / fw, t as f32 / fh, (r - l) as f32 / fw, (b - t) as f32 / fh];
    crate::nvn::crop_frame(frame, Some(rect), false)
}

fn present(sys: &System, ctx: &mut Ctx, b: &SlotBuffer, crop: Option<[i32; 4]>) {
    let base = sys.nv.lock().unwrap_or_else(|e| e.into_inner()).address_of_id(b.nvmap_id);
    let Some(base) = base else {
        ctx.log.push(format!("[swrc] vi: queued buffer uses unknown nvmap id {}", b.nvmap_id));
        return;
    };
    if sys.display.frames.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        let s = &b.surface;
        ctx.log.push(format!(
            "[swrc] vi: first frame {}x{} {:?} pitch {} {} (block height {}) from 0x{:x}",
            s.width,
            s.height,
            s.format,
            s.pitch,
            if s.block_linear { "block-linear" } else { "pitch-linear" },
            1u32 << s.block_height_log2,
            base + b.offset as u64
        ));
    }
    match ctx.mem.read_vec(base + b.offset as u64, b.surface.byte_size()) {
        Ok(bytes) => sys.display.present(crop_to(display::decode(&b.surface, &bytes), crop)),
        Err(e) => ctx
            .log
            .push(format!("[swrc] vi: cannot read frame at 0x{:x} (0x{e:x})", base + b.offset as u64)),
    }
}

pub struct ViRoot {
    sys: Arc<System>,
    queue: Arc<Mutex<BufferQueue>>,
}

impl ViRoot {
    pub fn new(sys: Arc<System>, queue: Arc<Mutex<BufferQueue>>) -> Self {
        ViRoot { sys, queue }
    }
}

impl Service for ViRoot {
    fn name(&self) -> &str {
        "vi:u"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // GetDisplayService
            0..=2 => Reply::ok().move_service(Box::new(DisplayService {
                sys: self.sys.clone(),
                queue: self.queue.clone(),
            })),
            c => unknown(ctx, "vi:u", c),
        }
    }
}

struct DisplayService {
    sys: Arc<System>,
    queue: Arc<Mutex<BufferQueue>>,
}

/// The native window parcel returned by OpenLayer/CreateStrayLayer, laid out
/// as on the console (0x28 bytes): magic 2, process id, the 64-bit binder id,
/// two padding words, "dispdrv\0", two padding words. libnx reads the binder
/// id from payload word 2.
fn native_window() -> Vec<u8> {
    let mut w = ParcelWriter::default();
    w.object_here()
        .i32(2)
        .i32(1)
        .i32(BINDER_ID as i32)
        .i32(0)
        .i32(0)
        .i32(0)
        .data(b"dispdrv\0")
        .i32(0)
        .i32(0);
    w.finish()
}

impl Service for DisplayService {
    fn name(&self) -> &str {
        "IApplicationDisplayService"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        let vsync = || {
            let mut r = Reply::ok();
            r.copy.push(Object::Event(vsync_event()));
            r
        };
        match req.cmd {
            // GetSystemDisplayService / GetManagerDisplayService
            101 => Reply::ok().move_service(Box::new(ViSubService { name: "ISystemDisplayService" })),
            102 => Reply::ok().move_service(Box::new(ViSubService {
                name: "IManagerDisplayService",
            })),
            // GetRelayService / GetIndirectDisplayTransactionService
            100 | 103 => Reply::ok().move_service(Box::new(BinderDriver {
                sys: self.sys.clone(),
                queue: self.queue.clone(),
            })),
            // ListDisplays -> count (one "Default" display)
            1000 => {
                let mut info = vec![0u8; 0x60];
                info[..7].copy_from_slice(b"Default");
                info[0x40] = 1;
                info[0x48..0x50].copy_from_slice(&1u64.to_le_bytes());
                info[0x50..0x58].copy_from_slice(&(display::WIDTH as u64).to_le_bytes());
                info[0x58..0x60].copy_from_slice(&(display::HEIGHT as u64).to_le_bytes());
                let n = write_out(ctx, req, 0, &info).unwrap_or(0);
                Reply::ok().u64((n / 0x60) as u64)
            }
            // OpenDisplay(name) / OpenDefaultDisplay -> display id
            1010 | 1011 => Reply::ok().u64(DISPLAY_ID),
            1020 | 1101 => Reply::ok(),
            // GetDisplayResolution -> (s64 width, s64 height)
            1102 if crate::graphics::handheld() => Reply::ok().u64(1280).u64(720),
            1102 => Reply::ok().u64(display::WIDTH as u64).u64(display::HEIGHT as u64),
            // OpenLayer(name, layer id, aruid) -> native window size + parcel
            2020 => {
                let nw = native_window();
                match write_out(ctx, req, 0, &nw) {
                    Ok(_) => Reply::ok().u64(nw.len() as u64),
                    Err(e) => Reply::err(e),
                }
            }
            // CloseLayer / DestroyStrayLayer / SetLayerScalingMode
            2021 | 2031 | 2101 => Reply::ok(),
            // CreateStrayLayer -> (layer id, native window size) + parcel
            2030 => {
                let nw = native_window();
                match write_out(ctx, req, 0, &nw) {
                    Ok(_) => Reply::ok().u64(1).u64(nw.len() as u64),
                    Err(e) => Reply::err(e),
                }
            }
            // ConvertScalingMode -> same value
            2102 => Reply::ok().u64(req.arg_u64(0)),
            // GetIndirectLayerImageMap(width, height, consumer handle) ->
            // (size, stride) and the picture: the inline keyboard's, clear
            // (Homeport shows its own keyboard over the window).
            2450 if inline_keyboard::on() => {
                let (w, h) = (req.arg_u64(0).min(1920), req.arg_u64(8).min(1080));
                let (size, _) = inline_keyboard::image_memory(w, h);
                match write_out(ctx, req, 0, &vec![0u8; size as usize]) {
                    Ok(_) => Reply::ok().u64(size).u64(w * 4),
                    Err(e) => Reply::err(e),
                }
            }
            // GetIndirectLayerImageRequiredMemoryInfo(width, height) ->
            // (size, alignment)
            2460 if inline_keyboard::on() => {
                let (size, align) = inline_keyboard::image_memory(req.arg_u64(0).min(1920), req.arg_u64(8).min(1080));
                Reply::ok().u64(size).u64(align)
            }
            // 2103 (21.0.0+; the SDK's nn::vi::GetDefaultDisplayPanelIdentifier):
            // the connected TV's identity. Rhythm Heaven Groove keeps its TV
            // timing calibration per TV and compares this on every start:
            // left unanswered, the caller read whatever the message buffer
            // held, a "new TV" each time, and the calibration came back at
            // every start. One fixed TV, in the raw data and in an output
            // buffer if one is given.
            2103 => {
                let id = panel_identifier();
                static LOGGED: std::sync::Once = std::sync::Once::new();
                LOGGED.call_once(|| {
                    let bufs: Vec<String> = req.b.iter().chain(req.c.iter()).chain(req.w.iter()).map(|b| format!("{:#x}", b.size)).collect();
                    ctx.log.push(format!("[swrc] vi: panel identifier asked (args {:02x?}, out buffers {bufs:?})", req.args));
                });
                if req.out_buffer(0).is_some() {
                    let _ = write_out(ctx, req, 0, &id);
                }
                let mut r = Reply::ok();
                for w in id.chunks(8) {
                    r = r.u64(u64::from_le_bytes(w.try_into().unwrap()));
                }
                r
            }
            // GetDisplayVsyncEvent / GetDisplayVsyncEventForDebug
            5202 | 5203 => vsync(),
            c => unknown(ctx, "IApplicationDisplayService", c),
        }
    }
}

struct BinderDriver {
    sys: Arc<System>,
    queue: Arc<Mutex<BufferQueue>>,
}

impl Service for BinderDriver {
    fn name(&self) -> &str {
        "IHOSBinderDriver"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // TransactParcel / TransactParcelAuto (id, code, flags; in parcel; out parcel)
            0 | 3 => {
                let (id, code) = (req.arg_u32(0), req.arg_u32(4));
                let input = match req.in_buffer(0) {
                    Some(b) => match ctx.mem.read_vec(b.addr, b.size as usize) {
                        Ok(v) => v,
                        Err(e) => return Reply::err(e),
                    },
                    None => Vec::new(),
                };
                if id != BINDER_ID {
                    ctx.log.push(format!("[swrc] vi: transaction for unknown binder {id}"));
                }
                let reply = self.queue.lock().unwrap_or_else(|e| e.into_inner()).transact(&self.sys, ctx, code, &input);
                match write_out(ctx, req, 0, &reply) {
                    Ok(_) => Reply::ok(),
                    Err(e) => Reply::err(e),
                }
            }
            // AdjustRefcount
            1 => Reply::ok(),
            // GetNativeHandle -> "buffer available" event
            2 => {
                let mut r = Reply::ok();
                r.copy.push(Object::Event(Arc::new(Event::sticky())));
                r
            }
            c => unknown(ctx, "IHOSBinderDriver", c),
        }
    }
}

/// ISystemDisplayService / IManagerDisplayService: the commands programs use
/// to create their managed layer (the one layer, id 1) and arrange layers.
/// Setters succeed; queries read zero.
struct ViSubService {
    name: &'static str,
}

impl Service for ViSubService {
    fn name(&self) -> &str {
        self.name
    }
    fn call(&mut self, _ctx: &mut Ctx, req: &Request) -> Reply {
        match (self.name, req.cmd) {
            // CreateManagedLayer(flags, display, aruid) -> layer id
            ("IManagerDisplayService", 2010) => Reply::ok().u64(1),
            // ISystemDisplayService::GetZOrderCountMax
            ("ISystemDisplayService", 1202) => Reply::ok().u64(255),
            // GetDisplayMode -> (width, height, refresh rate, mode)
            ("ISystemDisplayService", 3200) => Reply::ok().u32(display::WIDTH).u32(display::HEIGHT).with_data(&60.0f32.to_le_bytes()).u32(0),
            _ => Reply::ok().u64(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_crop_shows_the_corner() {
        // QueueBufferInput: timestamp, auto flag, crop 0,0,4,2.
        let mut input = vec![0u8; 0x54];
        for (i, v) in [0i32, 0, 4, 2].iter().enumerate() {
            input[12 + 4 * i..16 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
        let crop = queue_crop(&input);
        assert_eq!(crop, Some([0, 0, 4, 2]));
        // A 6x4 frame, top row first, each pixel's red = its row.
        let rgba: Vec<u8> = (0..4u8).flat_map(|y| (0..6).flat_map(move |_| [y, 0, 0, 255])).collect();
        let f = crop_to(display::Frame { width: 6, height: 4, rgba }, crop);
        assert_eq!((f.width, f.height), (4, 2));
        assert_eq!((f.rgba[0], f.rgba[4 * 4]), (0, 1));
        // No crop (all zero) or the whole buffer: unchanged.
        assert_eq!(queue_crop(&[0u8; 0x54]), None);
        let rgba = vec![0u8; 6 * 4 * 4];
        assert_eq!(crop_to(display::Frame { width: 6, height: 4, rgba }, Some([0, 0, 6, 4])).width, 6);
    }

    #[test]
    fn parcel_roundtrip_and_token() {
        // Interface token for "ab": 0x100, len 2, "a\\0b\\0\\0\\0" padded, then an int.
        let mut w = ParcelWriter::default();
        w.i32(0x100).i32(2).data(&[b'a', 0, b'b', 0, 0, 0]).i32(7);
        let raw = w.finish();
        let mut r = ParcelReader::new(&raw).unwrap();
        r.interface_token();
        assert_eq!(r.i32(), 7);
    }

    #[test]
    fn graphic_buffer_fields() {
        let mut flat = vec![0u8; 40 + 0x120];
        let put = |f: &mut Vec<u8>, o: usize, v: u32| f[o..o + 4].copy_from_slice(&v.to_le_bytes());
        put(&mut flat, 0, 0x4742_4652);
        put(&mut flat, 4, 1280);
        put(&mut flat, 8, 720);
        put(&mut flat, 16, 1);
        let nv = |o: usize| 40 + o - 12;
        put(&mut flat, nv(16), 0x1001);
        put(&mut flat, nv(64 + 16), 3);
        put(&mut flat, nv(64 + 20), 5120);
        put(&mut flat, nv(64 + 28), 0x38_4000);
        put(&mut flat, nv(64 + 36), 4);
        let b = parse_graphic_buffer(&flat).unwrap();
        assert_eq!(b.nvmap_id, 0x1001);
        assert_eq!(b.offset, 0x38_4000);
        assert_eq!(b.surface.pitch, 5120);
        assert!(b.surface.block_linear);
        assert_eq!(b.surface.block_height_log2, 4);
        assert_eq!(b.surface.format, PixelFormat::Rgba8888);
    }
}

/// The TV's identity (vi 2103): fixed, the same at every start (a title
/// keeping settings per TV finds its own again).
fn panel_identifier() -> [u8; 0x20] {
    let mut id = [0u8; 0x20];
    id[..16].copy_from_slice(b"HOMEPORT-TV-0001");
    id
}
