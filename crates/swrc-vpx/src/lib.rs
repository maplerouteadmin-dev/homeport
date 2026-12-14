//! VP8/VP9 decoding with libvpx (vendored in third_party/libvpx, BSD), for
//! the movies titles play through nn::movie.

use std::ffi::{CStr, c_char, c_int, c_uint};

#[repr(C)]
struct RawFrame {
    width: c_uint,
    height: c_uint,
    planes: [*const u8; 3],
    strides: [c_int; 3],
}

#[repr(C)]
struct RawDecoder {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn swrc_vpx_open(vp9: c_int, threads: c_uint) -> *mut RawDecoder;
    fn swrc_vpx_decode(d: *mut RawDecoder, data: *const u8, size: usize) -> c_int;
    fn swrc_vpx_frame(d: *mut RawDecoder, out: *mut RawFrame) -> c_int;
    fn swrc_vpx_error(d: *mut RawDecoder) -> *const c_char;
    fn swrc_vpx_version() -> *const c_char;
    fn swrc_vpx_close(d: *mut RawDecoder);
    fn swrc_vpx_simd_level() -> *const c_char;
    fn swrc_vpx_simd_check(checks: *mut c_uint, msg: *mut c_char, cap: usize) -> c_uint;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    Vp8,
    Vp9,
}

/// One decoded picture, 8-bit 4:2:0 (I420).
pub struct Frame<'a> {
    pub width: u32,
    pub height: u32,
    /// Y, U, V planes and their row strides.
    pub planes: [&'a [u8]; 3],
    pub strides: [usize; 3],
}

impl Frame<'_> {
    /// The picture as NV12 (a Y plane, then interleaved U/V at half size),
    /// rows `width` bytes apart; the size rounded down to even.
    pub fn to_nv12(&self) -> Vec<u8> {
        let (w, h) = ((self.width & !1) as usize, (self.height & !1) as usize);
        let mut out = vec![0u8; w * h * 3 / 2];
        for y in 0..h {
            out[y * w..(y + 1) * w].copy_from_slice(&self.planes[0][y * self.strides[0]..][..w]);
        }
        let uv = &mut out[w * h..];
        for y in 0..h / 2 {
            let u = &self.planes[1][y * self.strides[1]..][..w / 2];
            let v = &self.planes[2][y * self.strides[2]..][..w / 2];
            for (o, (a, b)) in uv[y * w..(y + 1) * w].as_chunks_mut::<2>().0.iter_mut().zip(u.iter().zip(v)) {
                *o = [*a, *b];
            }
        }
        out
    }
}

pub struct Decoder {
    raw: *mut RawDecoder,
}

// A libvpx decoder context belongs to one caller at a time.
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new(codec: Codec, threads: u32) -> Option<Decoder> {
        let raw = unsafe { swrc_vpx_open((codec == Codec::Vp9) as c_int, threads) };
        (!raw.is_null()).then_some(Decoder { raw })
    }

    /// Decodes one compressed frame; its pictures come from `next_frame`.
    pub fn decode(&mut self, data: &[u8]) -> Result<(), String> {
        match unsafe { swrc_vpx_decode(self.raw, data.as_ptr(), data.len()) } {
            0 => Ok(()),
            _ => Err(unsafe { CStr::from_ptr(swrc_vpx_error(self.raw)) }.to_string_lossy().into_owned()),
        }
    }

    /// The next picture of the last `decode` (valid until the next call).
    pub fn next_frame(&mut self) -> Option<Frame<'_>> {
        let mut f = RawFrame {
            width: 0,
            height: 0,
            planes: [std::ptr::null(); 3],
            strides: [0; 3],
        };
        if unsafe { swrc_vpx_frame(self.raw, &mut f) } == 0 || f.width == 0 || f.height == 0 {
            return None;
        }
        let (w, h) = (f.width as usize, f.height as usize);
        let rows = [h, h.div_ceil(2), h.div_ceil(2)];
        let cols = [w, w.div_ceil(2), w.div_ceil(2)];
        let strides = f.strides.map(|s| s.max(0) as usize);
        let planes: [&[u8]; 3] = std::array::from_fn(|i| {
            let len = strides[i] * (rows[i] - 1) + cols[i];
            unsafe { std::slice::from_raw_parts(f.planes[i], len) }
        });
        Some(Frame {
            width: f.width,
            height: f.height,
            planes,
            strides,
        })
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { swrc_vpx_close(self.raw) };
    }
}

/// libvpx's version ("v1.15.2").
pub fn version() -> String {
    unsafe { CStr::from_ptr(swrc_vpx_version()) }.to_string_lossy().into_owned()
}

/// The x86 SIMD level libvpx's decoders use on this CPU: "avx2", "ssse3" or
/// "sse2" (chosen at run time; `VPX_SIMD_CAPS=0` in the environment forces
/// the plain C functions).
pub fn simd_level() -> &'static str {
    unsafe { CStr::from_ptr(swrc_vpx_simd_level()) }.to_str().unwrap_or("?")
}

/// Compares libvpx's SIMD decode functions with its C reference on random
/// input (src/simd_check.c): the number of comparisons made, or the first
/// mismatch.
pub fn simd_check() -> Result<u32, String> {
    let mut checks: c_uint = 0;
    let mut msg = [0 as c_char; 256];
    let bad = unsafe { swrc_vpx_simd_check(&mut checks, msg.as_mut_ptr(), msg.len()) };
    if bad == 0 {
        return Ok(checks);
    }
    let first = unsafe { CStr::from_ptr(msg.as_ptr()) }.to_string_lossy();
    Err(format!("{bad} of {checks} comparisons differ from the C reference; first: {first}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_both_decoders() {
        assert!(Decoder::new(Codec::Vp9, 2).is_some());
        assert!(Decoder::new(Codec::Vp8, 1).is_some());
        assert!(version().starts_with("v1."));
    }

    #[test]
    fn nv12_packs_luma_then_interleaved_chroma() {
        // 4x2 picture, rows padded to stride 8 (luma) and 4 (chroma).
        let y = [1, 2, 3, 4, 0, 0, 0, 0, 5, 6, 7, 8];
        let (u, v) = ([10, 11], [20, 21]);
        let f = Frame {
            width: 4,
            height: 2,
            planes: [&y, &u, &v],
            strides: [8, 4, 4],
        };
        assert_eq!(f.to_nv12(), [1, 2, 3, 4, 5, 6, 7, 8, 10, 20, 11, 21]);
    }

    /// Every SIMD function the decoders dispatch to gives the C reference's
    /// bytes: the convolutions (with Homeport's stand-in kernels), inverse
    /// transforms and loop filters, on random input.
    #[test]
    fn simd_matches_c_reference() {
        let checks = simd_check().unwrap();
        println!("simd level {}: {checks} comparisons", simd_level());
        assert!(checks > 100_000, "{checks} comparisons: the checks did not run");
    }

    #[test]
    fn garbage_is_an_error_not_a_crash() {
        let mut d = Decoder::new(Codec::Vp9, 1).unwrap();
        assert!(d.decode(&[0x12, 0x34, 0x56]).is_err());
        assert!(d.next_frame().is_none());
    }
}
