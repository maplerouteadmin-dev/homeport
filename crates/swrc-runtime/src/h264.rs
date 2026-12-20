//! H.264 decoding through decoders supplied by the host operating system.

const MAX_DIM: i32 = 4096;
const START: &[u8] = &[0, 0, 0, 1];

/// A host H.264 decoder. It is intended to be created and used on one thread.
pub struct H264 {
    inner: platform::Decoder,
}

impl H264 {
    /// Creates a decoder from Android-style codec-specific data.
    pub fn new(csd: &[&[u8]]) -> Option<H264> {
        platform::Decoder::new(csd).map(|inner| H264 { inner })
    }

    /// Decodes one access unit and returns tightly packed NV12 pictures.
    pub fn decode(&mut self, data: &[u8], pts_us: i64) -> Vec<(i32, i32, Vec<u8>)> {
        self.inner.decode(data, pts_us)
    }

    /// Drains delayed pictures at end of stream.
    pub fn drain(&mut self) -> Vec<(i32, i32, Vec<u8>)> {
        self.inner.drain()
    }

    /// Discards queued pictures while retaining the parameter sets.
    pub fn flush(&mut self) {
        self.inner.flush()
    }

    /// Returns the name of the selected host decoder.
    pub fn backend(&self) -> &'static str {
        self.inner.backend()
    }
}

fn annex_b(data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() {
        return Some(Vec::new());
    }
    if data.starts_with(&[0, 0, 1]) || data.starts_with(START) {
        return Some(data.to_vec());
    }
    let mut out = Vec::with_capacity(data.len().saturating_add(16));
    let mut p = 0usize;
    while p < data.len() {
        let n = usize::try_from(u32::from_be_bytes(data.get(p..p + 4)?.try_into().ok()?)).ok()?;
        p = p.checked_add(4)?;
        let end = p.checked_add(n)?;
        if n == 0 || end > data.len() {
            return None;
        }
        out.extend_from_slice(START);
        out.extend_from_slice(&data[p..end]);
        p = end;
    }
    Some(out)
}

fn codec_data(csd: &[&[u8]]) -> (Vec<u8>, Option<(i32, i32)>) {
    let mut out = Vec::new();
    let mut visible = None;
    for (i, data) in csd.iter().enumerate() {
        if data.is_empty() {
            continue;
        }
        if i == 0 && data.first() == Some(&1) {
            if let Some(nals) = avcc_nals(data) {
                for nal in nals {
                    if nal.first().map(|b| b & 31) == Some(7) {
                        visible = sps_size(nal);
                    }
                    out.extend_from_slice(START);
                    out.extend_from_slice(nal);
                }
            }
        } else if let Some(a) = annex_b(data) {
            for nal in split_annex_b(&a) {
                if nal.first().map(|b| b & 31) == Some(7) {
                    visible = sps_size(nal);
                }
            }
            out.extend_from_slice(&a);
        }
    }
    (out, visible)
}

fn avcc_nals(data: &[u8]) -> Option<Vec<&[u8]>> {
    if data.len() < 7 {
        return None;
    }
    let mut p = 6usize;
    let mut out = Vec::new();
    let sps = usize::from(data[5] & 31);
    for _ in 0..sps {
        let n = usize::from(u16::from_be_bytes(data.get(p..p + 2)?.try_into().ok()?));
        p += 2;
        out.push(data.get(p..p.checked_add(n)?)?);
        p += n;
    }
    let pps = usize::from(*data.get(p)?);
    p += 1;
    for _ in 0..pps {
        let n = usize::from(u16::from_be_bytes(data.get(p..p + 2)?.try_into().ok()?));
        p += 2;
        out.push(data.get(p..p.checked_add(n)?)?);
        p += n;
    }
    Some(out)
}

fn split_annex_b(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        let n = if data.get(i..i + 4) == Some(START) {
            4
        } else if data.get(i..i + 3) == Some(&[0, 0, 1]) {
            3
        } else {
            i += 1;
            continue;
        };
        starts.push(i + n);
        i += n;
    }
    starts
        .iter()
        .enumerate()
        .filter_map(|(j, &s)| {
            let mut e = starts.get(j + 1).copied().unwrap_or(data.len());
            while e > s && data[e - 1] == 0 {
                e -= 1;
            }
            (e > s).then_some(&data[s..e])
        })
        .collect()
}

struct Bits {
    data: Vec<u8>,
    bit: usize,
}
impl Bits {
    fn new(nal: &[u8]) -> Self {
        let mut data = Vec::new();
        let mut zeros = 0;
        for &b in nal.get(1..).unwrap_or_default() {
            if zeros >= 2 && b == 3 {
                zeros = 0;
                continue;
            }
            data.push(b);
            zeros = if b == 0 { zeros + 1 } else { 0 };
        }
        Self { data, bit: 0 }
    }
    fn one(&mut self) -> Option<u32> {
        let b = *self.data.get(self.bit / 8)?;
        let v = u32::from((b >> (7 - self.bit % 8)) & 1);
        self.bit += 1;
        Some(v)
    }
    fn get(&mut self, n: usize) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | self.one()?;
        }
        Some(v)
    }
    fn ue(&mut self) -> Option<u32> {
        let mut n = 0;
        while self.one()? == 0 {
            n += 1;
            if n > 31 {
                return None;
            }
        }
        Some((1u32.checked_shl(n)? - 1) + self.get(n as usize)?)
    }
    fn se(&mut self) -> Option<i32> {
        let v = self.ue()?;
        Some(if v & 1 != 0 { ((v + 1) / 2) as i32 } else { -(v as i32 / 2) })
    }
}

fn skip_scaling(b: &mut Bits, n: usize) -> Option<()> {
    let mut last = 8i32;
    let mut next = 8i32;
    for _ in 0..n {
        if next != 0 {
            next = (last + b.se()? + 256) % 256;
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

fn sps_size(nal: &[u8]) -> Option<(i32, i32)> {
    let mut b = Bits::new(nal);
    let profile = b.get(8)?;
    b.get(16)?;
    b.ue()?;
    let mut chroma = 1;
    if matches!(profile, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
        chroma = b.ue()?;
        if chroma == 3 {
            b.one()?;
        }
        b.ue()?;
        b.ue()?;
        b.one()?;
        if b.one()? != 0 {
            for i in 0..if chroma != 3 { 8 } else { 12 } {
                if b.one()? != 0 {
                    skip_scaling(&mut b, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    b.ue()?;
    let poc = b.ue()?;
    if poc == 0 {
        b.ue()?;
    } else if poc == 1 {
        b.one()?;
        b.se()?;
        b.se()?;
        for _ in 0..b.ue()? {
            b.se()?;
        }
    }
    b.ue()?;
    b.one()?;
    let mb_w = b.ue()?.checked_add(1)?;
    let map_h = b.ue()?.checked_add(1)?;
    let frame_mbs = b.one()?;
    if frame_mbs == 0 {
        b.one()?; // mb_adaptive_frame_field_flag
    }
    b.one()?; // direct_8x8_inference_flag
    let (mut l, mut r, mut t, mut d) = (0, 0, 0, 0);
    // frame_cropping_flag
    if b.one()? != 0 {
        l = b.ue()?;
        r = b.ue()?;
        t = b.ue()?;
        d = b.ue()?;
    }
    let sub_w = if chroma == 1 || chroma == 2 { 2 } else { 1 };
    let sub_h = if chroma == 1 { 2 } else { 1 };
    let crop_x = sub_w;
    let crop_y = sub_h * (2 - frame_mbs);
    let w = mb_w.checked_mul(16)?.checked_sub((l + r).checked_mul(crop_x)?)? as i32 & !1;
    let h = map_h.checked_mul(16)?.checked_mul(2 - frame_mbs)?.checked_sub((t + d).checked_mul(crop_y)?)? as i32 & !1;
    (w > 0 && h > 0 && w <= MAX_DIM && h <= MAX_DIM).then_some((w, h))
}

/// Copies `rows` rows of `width` bytes from an FFmpeg plane into `dst`,
/// packed. Row `y` is at `src + y * stride` whatever the stride's sign
/// (FFmpeg's linesize: a negative one means the rows go up in memory from
/// `src`, which is still the top row).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
unsafe fn plane(src: *const u8, stride: i32, rows: usize, width: usize, dst: &mut [u8]) -> bool {
    if src.is_null() || stride == i32::MIN || (stride.unsigned_abs() as usize) < width || dst.len() < rows.saturating_mul(width) {
        return false;
    }
    for y in 0..rows {
        let p = unsafe { src.offset((y as isize).saturating_mul(stride as isize)) };
        unsafe {
            std::ptr::copy_nonoverlapping(p, dst.as_mut_ptr().add(y * width), width);
        }
    }
    true
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use libloading::Library;
    use std::ffi::{c_int, c_void};
    use std::ptr::{null, null_mut};

    #[repr(C)]
    struct AVPacket {
        buf: *mut c_void,
        pts: i64,
        dts: i64,
        data: *mut u8,
        size: c_int,
    }
    #[repr(C)]
    struct AVFrame {
        data: [*mut u8; 8],
        linesize: [c_int; 8],
        extended_data: *mut *mut u8,
        width: c_int,
        height: c_int,
        nb_samples: c_int,
        format: c_int,
    }
    type Find = unsafe extern "C" fn(c_int) -> *const c_void;
    type AllocCtx = unsafe extern "C" fn(*const c_void) -> *mut c_void;
    type Open = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void) -> c_int;
    type Send = unsafe extern "C" fn(*mut c_void, *const AVPacket) -> c_int;
    type Receive = unsafe extern "C" fn(*mut c_void, *mut AVFrame) -> c_int;
    type Flush = unsafe extern "C" fn(*mut c_void);
    type FreeCtx = unsafe extern "C" fn(*mut *mut c_void);
    type PacketAlloc = unsafe extern "C" fn() -> *mut AVPacket;
    type PacketFree = unsafe extern "C" fn(*mut *mut AVPacket);
    type FrameAlloc = unsafe extern "C" fn() -> *mut AVFrame;
    type FrameFree = unsafe extern "C" fn(*mut *mut AVFrame);

    pub struct Decoder {
        codec_lib: Library,
        util_lib: Library,
        ctx: *mut c_void,
        packet: *mut AVPacket,
        frame: *mut AVFrame,
        send: Send,
        receive: Receive,
        flush_fn: Flush,
        free_ctx: FreeCtx,
        packet_free: PacketFree,
        frame_free: FrameFree,
        prefix: Vec<u8>,
        prefix_pending: bool,
        visible: Option<(i32, i32)>,
        name: &'static str,
    }
    // The context and its libraries stay on the dedicated decode thread.
    unsafe impl std::marker::Send for Decoder {}

    impl Decoder {
        pub fn new(csd: &[&[u8]]) -> Option<Self> {
            unsafe {
                let choices = [
                    ("libavcodec.so.62", "libavutil.so.60", "libavcodec 62"),
                    ("libavcodec.so.61", "libavutil.so.59", "libavcodec 61"),
                    ("libavcodec.so.60", "libavutil.so.58", "libavcodec 60"),
                    ("libavcodec.so.59", "libavutil.so.57", "libavcodec 59"),
                    ("libavcodec.so.58", "libavutil.so.56", "libavcodec 58"),
                ];
                let (codec_lib, util_lib, name) = choices
                    .into_iter()
                    .find_map(|(c, u, n)| Some((Library::new(c).ok()?, Library::new(u).ok()?, n)))
                    .or_else(|| Some((Library::new("libavcodec.so").ok()?, Library::new("libavutil.so").ok()?, "libavcodec")))?;
                macro_rules! sym {
                    ($l:expr, $n:literal, $t:ty) => {
                        *$l.get::<$t>(concat!($n, "\0").as_bytes()).ok()?
                    };
                }
                let find = sym!(codec_lib, "avcodec_find_decoder", Find);
                let alloc = sym!(codec_lib, "avcodec_alloc_context3", AllocCtx);
                let open = sym!(codec_lib, "avcodec_open2", Open);
                let send = sym!(codec_lib, "avcodec_send_packet", Send);
                let receive = sym!(codec_lib, "avcodec_receive_frame", Receive);
                let flush_fn = sym!(codec_lib, "avcodec_flush_buffers", Flush);
                let free_ctx = sym!(codec_lib, "avcodec_free_context", FreeCtx);
                let packet_alloc = sym!(codec_lib, "av_packet_alloc", PacketAlloc);
                let packet_free = sym!(codec_lib, "av_packet_free", PacketFree);
                let frame_alloc = sym!(util_lib, "av_frame_alloc", FrameAlloc);
                let frame_free = sym!(util_lib, "av_frame_free", FrameFree);
                let codec = find(27);
                if codec.is_null() {
                    return None;
                }
                let ctx = alloc(codec);
                if ctx.is_null() {
                    return None;
                }
                // Pictures out as soon as they are decoded: nn::movie's
                // caller hands back no more input until it has a picture.
                type OptSet = unsafe extern "C" fn(*mut c_void, *const u8, *const u8, c_int) -> c_int;
                if let Ok(opt_set) = util_lib.get::<OptSet>(b"av_opt_set\0") {
                    opt_set(ctx, b"flags\0".as_ptr(), b"low_delay\0".as_ptr(), 0);
                }
                if open(ctx, codec, null_mut()) < 0 {
                    let mut c = ctx;
                    free_ctx(&mut c);
                    return None;
                }
                let packet = packet_alloc();
                let frame = frame_alloc();
                if packet.is_null() || frame.is_null() {
                    let mut c = ctx;
                    free_ctx(&mut c);
                    let mut p = packet;
                    if !p.is_null() {
                        packet_free(&mut p);
                    }
                    let mut f = frame;
                    if !f.is_null() {
                        frame_free(&mut f);
                    }
                    return None;
                }
                let (prefix, visible) = codec_data(csd);
                Some(Self { codec_lib, util_lib, ctx, packet, frame, send, receive, flush_fn, free_ctx, packet_free, frame_free, prefix, prefix_pending: true, visible, name })
            }
        }

        pub fn decode(&mut self, data: &[u8], _pts_us: i64) -> Vec<(i32, i32, Vec<u8>)> {
            let Some(mut packet_data) = annex_b(data) else { return Vec::new() };
            if packet_data.is_empty() {
                return Vec::new();
            }
            if self.prefix_pending {
                let mut joined = Vec::with_capacity(self.prefix.len().saturating_add(packet_data.len()));
                joined.extend_from_slice(&self.prefix);
                joined.append(&mut packet_data);
                packet_data = joined;
            }
            if packet_data.len() > c_int::MAX as usize {
                return Vec::new();
            }
            unsafe {
                (*self.packet).data = packet_data.as_mut_ptr();
                (*self.packet).size = packet_data.len() as c_int;
            }
            let mut pictures = Vec::new();
            loop {
                let sent = unsafe { (self.send)(self.ctx, self.packet) };
                if sent == -libc::EAGAIN {
                    // The packet was not accepted. Make room by receiving
                    // pending pictures, then retry this same packet.
                    pictures.extend(self.receive_all());
                    continue;
                }
                unsafe {
                    (*self.packet).data = null_mut();
                    (*self.packet).size = 0;
                }
                if sent < 0 {
                    return pictures;
                }
                self.prefix_pending = false;
                pictures.extend(self.receive_all());
                return pictures;
            }
        }

        pub fn drain(&mut self) -> Vec<(i32, i32, Vec<u8>)> {
            unsafe {
                (self.send)(self.ctx, null());
            }
            self.receive_all()
        }
        pub fn flush(&mut self) {
            unsafe { (self.flush_fn)(self.ctx) };
            self.prefix_pending = true;
        }
        pub fn backend(&self) -> &'static str {
            self.name
        }

        fn receive_all(&mut self) -> Vec<(i32, i32, Vec<u8>)> {
            let mut out = Vec::new();
            loop {
                let r = unsafe { (self.receive)(self.ctx, self.frame) };
                if r < 0 {
                    break;
                }
                if let Some(pic) = unsafe { copy_frame(&*self.frame, self.visible) } {
                    out.push(pic);
                }
            }
            out
        }
    }

    impl Drop for Decoder {
        fn drop(&mut self) {
            unsafe {
                let mut f = self.frame;
                (self.frame_free)(&mut f);
                let mut p = self.packet;
                (self.packet_free)(&mut p);
                let mut c = self.ctx;
                (self.free_ctx)(&mut c);
            }
            let _ = (&self.codec_lib, &self.util_lib);
        }
    }

    use super::plane;

    unsafe fn copy_frame(f: &AVFrame, visible: Option<(i32, i32)>) -> Option<(i32, i32, Vec<u8>)> {
        // FFmpeg 4-7 keep this public AVFrame prefix ABI: data[8], linesize[8],
        // extended_data, width, height, nb_samples, format. Only these fields are read.
        let (mut w, mut h) = visible.unwrap_or((f.width, f.height));
        w = w.min(f.width) & !1;
        h = h.min(f.height) & !1;
        if w <= 0 || h <= 0 || w > MAX_DIM || h > MAX_DIM {
            return None;
        }
        let (wu, hu) = (w as usize, h as usize);
        let y_len = wu.checked_mul(hu)?;
        let mut out = vec![0; y_len.checked_mul(3)?.checked_div(2)?];
        if unsafe { !plane(f.data[0], f.linesize[0], hu, wu, &mut out[..y_len]) } {
            return None;
        }
        match f.format {
            0 | 12 => {
                let mut u = vec![0; y_len / 4];
                let mut v = vec![0; y_len / 4];
                if unsafe { !plane(f.data[1], f.linesize[1], hu / 2, wu / 2, &mut u) || !plane(f.data[2], f.linesize[2], hu / 2, wu / 2, &mut v) } {
                    return None;
                }
                for i in 0..u.len() {
                    out[y_len + i * 2] = u[i];
                    out[y_len + i * 2 + 1] = v[i];
                }
            }
            23 => {
                if unsafe { !plane(f.data[1], f.linesize[1], hu / 2, wu, &mut out[y_len..]) } {
                    return None;
                }
            }
            _ => return None,
        }
        Some((w, h, out))
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::mem::ManuallyDrop;
    use std::sync::OnceLock;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
    use windows::core::Interface;

    static MF: OnceLock<bool> = OnceLock::new();

    pub struct Decoder {
        mft: IMFTransform,
        prefix: Vec<u8>,
        prefix_pending: bool,
        output: Option<IMFMediaType>,
        width: i32,
        height: i32,
        stride: i32,
        plane_height: i32,
        crop_x: i32,
        crop_y: i32,
    }
    // COM initialization and all MFT calls happen on the thread owning this value.
    unsafe impl Send for Decoder {}

    impl Decoder {
        pub fn new(csd: &[&[u8]]) -> Option<Self> {
            unsafe {
                let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
                if hr.is_err() && hr.0 != 0x80010106u32 as i32 {
                    return None;
                }
                if !*MF.get_or_init(|| MFStartup(MF_VERSION, MFSTARTUP_LITE).is_ok()) {
                    return None;
                }
                let mft: IMFTransform = CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER).ok()?;
                // Pictures out as soon as they are decoded (no reorder
                // delay): nn::movie's caller hands back no more input until
                // it has a picture, and waited for ever on the first.
                if let Ok(a) = mft.GetAttributes() {
                    let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
                }
                let input = MFCreateMediaType().ok()?;
                input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).ok()?;
                input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).ok()?;
                mft.SetInputType(0, &input, 0).ok()?;
                let (prefix, visible) = codec_data(csd);
                if let Some((w, h)) = visible {
                    input.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u32 as u64).ok()?;
                }
                let mut d = Self { mft, prefix, prefix_pending: true, output: None, width: 0, height: 0, stride: 0, plane_height: 0, crop_x: 0, crop_y: 0 };
                d.pick_output()?;
                d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).ok()?;
                d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).ok()?;
                Some(d)
            }
        }

        fn pick_output(&mut self) -> Option<()> {
            unsafe {
                for i in 0..64 {
                    let Ok(t) = self.mft.GetOutputAvailableType(0, i) else { break };
                    if t.GetGUID(&MF_MT_SUBTYPE).ok() != Some(MFVideoFormat_NV12) {
                        continue;
                    }
                    if self.mft.SetOutputType(0, &t, 0).is_err() {
                        continue;
                    }
                    let size = t.GetUINT64(&MF_MT_FRAME_SIZE).ok()?;
                    self.width = (size >> 32) as i32;
                    self.height = size as u32 as i32;
                    if self.width <= 0 || self.height <= 0 || self.width > MAX_DIM || self.height > MAX_DIM {
                        return None;
                    }
                    self.stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|v| v as i32).unwrap_or(self.width);
                    self.crop_x = 0;
                    self.crop_y = 0;
                    if let Ok(n) = t.GetBlobSize(&MF_MT_MINIMUM_DISPLAY_APERTURE) {
                        if n as usize >= std::mem::size_of::<MFVideoArea>() {
                            let mut blob = vec![0; n as usize];
                            if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut blob, None).is_ok() {
                                let a = std::ptr::read_unaligned(blob.as_ptr().cast::<MFVideoArea>());
                                if a.Area.cx > 0 && a.Area.cy > 0 {
                                    self.crop_x = i32::from(a.OffsetX.value);
                                    self.crop_y = i32::from(a.OffsetY.value);
                                    self.width = a.Area.cx;
                                    self.height = a.Area.cy;
                                }
                            }
                        }
                    }
                    self.width &= !1;
                    self.height &= !1;
                    self.plane_height = (self.height + 15) & !15;
                    self.output = Some(t);
                    return Some(());
                }
                None
            }
        }

        pub fn decode(&mut self, data: &[u8], pts_us: i64) -> Vec<(i32, i32, Vec<u8>)> {
            let Some(mut bytes) = annex_b(data) else { return Vec::new() };
            if bytes.is_empty() {
                return Vec::new();
            }
            if self.prefix_pending {
                let mut all = Vec::with_capacity(self.prefix.len().saturating_add(bytes.len()));
                all.extend_from_slice(&self.prefix);
                all.append(&mut bytes);
                bytes = all;
            }
            if bytes.len() > u32::MAX as usize {
                return Vec::new();
            }
            if unsafe { self.input(&bytes, pts_us).is_none() } {
                return Vec::new();
            }
            self.prefix_pending = false;
            self.outputs()
        }

        unsafe fn input(&self, bytes: &[u8], pts_us: i64) -> Option<()> {
            let buffer = unsafe { MFCreateMemoryBuffer(bytes.len() as u32).ok()? };
            let mut p = std::ptr::null_mut();
            unsafe {
                buffer.Lock(&mut p, None, None).ok()?;
            }
            if p.is_null() {
                let _ = unsafe { buffer.Unlock() };
                return None;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            }
            if unsafe { buffer.Unlock().is_err() || buffer.SetCurrentLength(bytes.len() as u32).is_err() } {
                return None;
            }
            let sample = unsafe { MFCreateSample().ok()? };
            unsafe {
                sample.AddBuffer(&buffer).ok()?;
                sample.SetSampleTime(pts_us.saturating_mul(10)).ok()?;
                self.mft.ProcessInput(0, &sample, 0).ok()?;
            }
            Some(())
        }

        fn outputs(&mut self) -> Vec<(i32, i32, Vec<u8>)> {
            let mut pictures = Vec::new();
            for _ in 0..64 {
                let info = match unsafe { self.mft.GetOutputStreamInfo(0) } {
                    Ok(v) => v,
                    Err(_) => break,
                };
                let provides = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
                let sample = if provides {
                    None
                } else {
                    let Ok(s) = (unsafe { MFCreateSample() }) else { break };
                    let size = info.cbSize.max(1);
                    let Ok(b) = (unsafe { MFCreateMemoryBuffer(size) }) else { break };
                    if unsafe { s.AddBuffer(&b) }.is_err() {
                        break;
                    }
                    Some(s)
                };
                let mut ob = MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(sample), dwStatus: 0, pEvents: ManuallyDrop::new(None) };
                let mut status = 0;
                let result = unsafe { self.mft.ProcessOutput(0, std::slice::from_mut(&mut ob), &mut status) };
                let returned = unsafe { ManuallyDrop::take(&mut ob.pSample) };
                let _events = unsafe { ManuallyDrop::take(&mut ob.pEvents) };
                match result {
                    Ok(()) => {
                        if let Some(s) = returned
                            && let Some(pic) = self.copy_sample(&s)
                        {
                            pictures.push(pic);
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        if self.pick_output().is_none() {
                            break;
                        }
                        continue;
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                    Err(_) => break,
                }
            }
            pictures
        }

        fn copy_sample(&self, sample: &IMFSample) -> Option<(i32, i32, Vec<u8>)> {
            unsafe {
                let buffer = sample.ConvertToContiguousBuffer().ok()?;
                let (mut p, mut stride, mut two_d) = (std::ptr::null_mut(), self.stride, None);
                if let Ok(b) = buffer.cast::<IMF2DBuffer>() {
                    if b.Lock2D(&mut p, &mut stride).is_ok() {
                        two_d = Some(b);
                    }
                }
                let mut current = 0;
                if two_d.is_none() && buffer.Lock(&mut p, None, Some(&mut current)).is_err() {
                    return None;
                }
                if p.is_null() || stride <= 0 {
                    if let Some(b) = two_d {
                        let _ = b.Unlock2D();
                    } else {
                        let _ = buffer.Unlock();
                    }
                    return None;
                }
                let stride_u = stride as usize;
                let coded_h = if current > 0 { ((current as usize).saturating_mul(2) / 3 / stride_u) as i32 } else { self.plane_height };
                let plane_h = coded_h.max(self.plane_height).min(MAX_DIM);
                let w = self.width;
                let h = self.height;
                if w <= 0 || h <= 0 || self.crop_x < 0 || self.crop_y < 0 || self.crop_x + w > stride || self.crop_y + h > plane_h {
                    if let Some(b) = two_d {
                        let _ = b.Unlock2D();
                    } else {
                        let _ = buffer.Unlock();
                    }
                    return None;
                }
                let y_len = (w as usize).checked_mul(h as usize)?;
                let mut out = vec![0; y_len.checked_mul(3)?.checked_div(2)?];
                for y in 0..h as usize {
                    std::ptr::copy_nonoverlapping(p.add((self.crop_y as usize + y) * stride_u + self.crop_x as usize), out.as_mut_ptr().add(y * w as usize), w as usize);
                }
                let uv = p.add(plane_h as usize * stride_u);
                for y in 0..h as usize / 2 {
                    std::ptr::copy_nonoverlapping(
                        uv.add((self.crop_y as usize / 2 + y) * stride_u + self.crop_x as usize),
                        out.as_mut_ptr().add(y_len + y * w as usize),
                        w as usize,
                    );
                }
                if let Some(b) = two_d {
                    let _ = b.Unlock2D();
                } else {
                    let _ = buffer.Unlock();
                }
                Some((w, h, out))
            }
        }

        pub fn drain(&mut self) -> Vec<(i32, i32, Vec<u8>)> {
            unsafe {
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
            }
            self.outputs()
        }
        pub fn flush(&mut self) {
            unsafe {
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            }
            self.prefix_pending = true;
        }
        pub fn backend(&self) -> &'static str {
            "Media Foundation"
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    pub struct Decoder;
    impl Decoder {
        pub fn new(_: &[&[u8]]) -> Option<Self> {
            None
        }
        pub fn decode(&mut self, _: &[u8], _: i64) -> Vec<(i32, i32, Vec<u8>)> {
            Vec::new()
        }
        pub fn drain(&mut self) -> Vec<(i32, i32, Vec<u8>)> {
            Vec::new()
        }
        pub fn flush(&mut self) {}
        pub fn backend(&self) -> &'static str {
            "unavailable"
        }
    }
}

// VA-API and GStreamer are deliberately not used: Linux uses the system's
// dynamically loaded FFmpeg decoder and has no link-time multimedia dependency.

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn plane_rows_follow_the_stride_either_way() {
        // Rows 0, 1, 2 of width 2 with stride 3, stored top-down.
        let down = [10u8, 11, 0, 20, 21, 0, 30, 31, 0];
        let mut out = [0u8; 6];
        assert!(unsafe { plane(down.as_ptr(), 3, 3, 2, &mut out) });
        assert_eq!(out, [10, 11, 20, 21, 30, 31]);
        // The same picture stored bottom-up: src points at the top row (the
        // last in memory) and the stride is negative.
        let up = [30u8, 31, 0, 20, 21, 0, 10, 11, 0];
        let mut out = [0u8; 6];
        assert!(unsafe { plane(up.as_ptr().add(6), -3, 3, 2, &mut out) });
        assert_eq!(out, [10, 11, 20, 21, 30, 31]);
        // A stride shorter than a row is refused.
        assert!(!unsafe { plane(down.as_ptr(), 1, 3, 2, &mut out) });
    }

    /// An SPS NAL (header byte included) written field by field.
    fn sps(high: bool, mb_w: u32, map_h: u32, crop: Option<[u32; 4]>) -> Vec<u8> {
        let mut bits: Vec<u8> = Vec::new();
        let put = |bits: &mut Vec<u8>, v: u32, n: usize| (0..n).rev().for_each(|i| bits.push(((v >> i) & 1) as u8));
        let ue = |bits: &mut Vec<u8>, v: u32| {
            let n = 32 - (v + 1).leading_zeros() as usize;
            put(bits, 0, n - 1);
            put(bits, v + 1, n);
        };
        put(&mut bits, if high { 100 } else { 66 }, 8);
        put(&mut bits, 0, 8);
        put(&mut bits, 30, 8);
        ue(&mut bits, 0); // seq_parameter_set_id
        if high {
            ue(&mut bits, 1); // chroma_format_idc 4:2:0
            ue(&mut bits, 0);
            ue(&mut bits, 0);
            put(&mut bits, 0, 1);
            put(&mut bits, 0, 1); // no scaling matrix
        }
        ue(&mut bits, 0); // log2_max_frame_num_minus4
        ue(&mut bits, 2); // pic_order_cnt_type
        ue(&mut bits, 1); // max_num_ref_frames
        put(&mut bits, 0, 1);
        ue(&mut bits, mb_w - 1);
        ue(&mut bits, map_h - 1);
        put(&mut bits, 1, 1); // frame_mbs_only_flag
        put(&mut bits, 1, 1); // direct_8x8_inference_flag
        put(&mut bits, crop.is_some() as u32, 1);
        if let Some(c) = crop {
            c.iter().for_each(|&v| ue(&mut bits, v));
        }
        put(&mut bits, 1, 1); // vui_parameters_present_flag
        put(&mut bits, 0b1011_0110_0101, 12); // whatever follows
        put(&mut bits, 1, 1);
        while bits.len() % 8 != 0 {
            bits.push(0);
        }
        let mut nal = vec![0x67];
        nal.extend(bits.chunks(8).map(|c| c.iter().fold(0u8, |a, &b| (a << 1) | b)));
        nal
    }

    #[test]
    fn sps_size_reads_the_cropping_flag_after_direct_8x8() {
        // Mario Kart 8 Deluxe's menu clips: 512x608, no cropping, VUI present.
        assert_eq!(sps_size(&sps(true, 32, 38, None)), Some((512, 608)));
        assert_eq!(sps_size(&sps(false, 32, 38, None)), Some((512, 608)));
        // 1920x1088 coded, 8 rows cropped at the bottom.
        assert_eq!(sps_size(&sps(true, 120, 68, Some([0, 0, 0, 4]))), Some((1920, 1080)));
    }

    #[derive(Clone, Copy)]
    struct Atom<'a> {
        kind: [u8; 4],
        data: &'a [u8],
    }
    fn atoms(mut b: &[u8]) -> Vec<Atom<'_>> {
        let mut out = Vec::new();
        while b.len() >= 8 {
            let mut n = u64::from(u32::from_be_bytes(b[..4].try_into().unwrap()));
            let kind = b[4..8].try_into().unwrap();
            let mut head = 8;
            if n == 1 {
                if b.len() < 16 {
                    break;
                }
                n = u64::from_be_bytes(b[8..16].try_into().unwrap());
                head = 16;
            } else if n == 0 {
                n = b.len() as u64;
            }
            let Ok(n) = usize::try_from(n) else { break };
            if n < head || n > b.len() {
                break;
            }
            out.push(Atom { kind, data: &b[head..n] });
            b = &b[n..];
        }
        out
    }
    fn child<'a>(b: &'a [u8], k: &[u8; 4]) -> Option<&'a [u8]> {
        atoms(b).into_iter().find(|a| &a.kind == k).map(|a| a.data)
    }
    fn be32(b: &[u8], p: usize) -> Option<u32> {
        Some(u32::from_be_bytes(b.get(p..p + 4)?.try_into().ok()?))
    }

    fn track<'a>(moov: &'a [u8]) -> Option<(&'a [u8], &'a [u8], u8, i32, i32)> {
        for trak in atoms(moov).into_iter().filter(|a| &a.kind == b"trak") {
            let stbl = child(child(child(trak.data, b"mdia")?, b"minf")?, b"stbl")?;
            let stsd = child(stbl, b"stsd")?;
            let avc1 = atoms(stsd.get(8..)?).into_iter().find(|a| &a.kind == b"avc1");
            let Some(avc1) = avc1 else { continue };
            let w = i32::from(u16::from_be_bytes(avc1.data.get(24..26)?.try_into().ok()?));
            let h = i32::from(u16::from_be_bytes(avc1.data.get(26..28)?.try_into().ok()?));
            let avcc = child(avc1.data.get(78..)?, b"avcC")?;
            avcc_nals(avcc)?;
            let len = (avcc.get(4)? & 3) + 1;
            return Some((stbl, avcc, len, w, h));
        }
        None
    }

    fn sample_ranges(stbl: &[u8]) -> Option<Vec<(usize, usize)>> {
        let stsz = child(stbl, b"stsz")?;
        let common = be32(stsz, 4)? as usize;
        let count = be32(stsz, 8)? as usize;
        let sizes: Vec<usize> = if common != 0 { vec![common; count] } else { (0..count).map(|i| be32(stsz, 12 + i * 4).map(|v| v as usize)).collect::<Option<_>>()? };
        let (co, wide) = child(stbl, b"stco").map(|x| (x, false)).or_else(|| child(stbl, b"co64").map(|x| (x, true)))?;
        let chunks = be32(co, 4)? as usize;
        let offsets: Vec<usize> = (0..chunks)
            .map(|i| if wide { u64::from_be_bytes(co.get(8 + i * 8..16 + i * 8)?.try_into().ok()?).try_into().ok() } else { Some(be32(co, 8 + i * 4)? as usize) })
            .collect::<Option<_>>()?;
        let stsc = child(stbl, b"stsc")?;
        let entries = be32(stsc, 4)? as usize;
        let mut map = HashMap::new();
        let rows: Vec<(usize, usize)> = (0..entries).map(|i| Some((be32(stsc, 8 + i * 12)? as usize, be32(stsc, 12 + i * 12)? as usize))).collect::<Option<_>>()?;
        for c in 1..=chunks {
            let per = rows.iter().rev().find(|(first, _)| *first <= c)?.1;
            map.insert(c, per);
        }
        let mut result = Vec::new();
        let mut si = 0;
        for (ci, &base) in offsets.iter().enumerate() {
            let mut p = base;
            for _ in 0..*map.get(&(ci + 1))? {
                let n = *sizes.get(si)?;
                result.push((p, n));
                p = p.checked_add(n)?;
                si += 1;
            }
        }
        Some(result)
    }

    #[test]
    #[ignore]
    fn h264_mp4() {
        let path = std::env::var("SWRC_H264_TEST").expect("set SWRC_H264_TEST to an MP4 file");
        let file = std::fs::read(path).unwrap();
        let moov = child(&file, b"moov").expect("moov");
        let (stbl, avcc, len_size, expected_w, expected_h) = track(moov).expect("H.264 track");
        assert_eq!(len_size, 4, "the decoder API accepts four-byte sample lengths");
        let mut decoder = H264::new(&[avcc]).expect("system H.264 decoder");
        let name = decoder.backend();
        let mut first = None;
        for (off, len) in sample_ranges(stbl).expect("sample table") {
            let Some(sample) = file.get(off..off + len) else { break };
            for pic in decoder.decode(sample, 0) {
                if first.is_none() {
                    first = Some(pic);
                }
            }
        }
        if first.is_none() {
            first = decoder.drain().into_iter().next();
        }
        let (w, h, nv12) = first.expect("at least one decoded picture");
        assert_eq!((w, h), (expected_w & !1, expected_h & !1));
        assert_eq!(nv12.len(), w as usize * h as usize * 3 / 2);
        let mean = nv12[..w as usize * h as usize].iter().map(|&v| u64::from(v)).sum::<u64>() as f64 / (w as f64 * h as f64);
        eprintln!("H.264 backend: {name}; first-frame mean luma: {mean:.2}");
    }
}
