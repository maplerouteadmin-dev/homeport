/*
 *  Homeport addition to libvpx v1.15.2; not an upstream file.
 *
 *  Use of this source code is governed by the BSD-style license of the
 *  libvpx tree it extends (see ../LICENSE and ../PATENTS).
 */

/*
 * libvpx builds its SSSE3 and AVX2 sub-pixel convolutions
 * (vpx_dsp/x86/vpx_subpixel_8t_intrin_ssse3.c and _avx2.c) from
 * one-dimensional kernels named
 *
 *     vpx_filter_block1d<W>_<h|v><taps>[_avg]_ssse3
 *
 * which filter W (4, 8 or 16) columns of `output_height` rows horizontally or
 * vertically with the 8-tap (`8`) or 2-tap bilinear (`2`) filter in `filter`;
 * the `_avg` ones average the result into the destination instead of storing
 * it (see vpx_dsp/x86/convolve.h). Upstream has some of these kernels only as
 * assembly (vpx_subpixel_8t_ssse3.asm, vpx_subpixel_bilinear_ssse3.asm), which
 * Homeport does not build. This file defines those in C with SSSE3 intrinsics,
 * on top of the intrinsics kernels upstream does have. Each produces the same
 * bytes as the C reference, vpx_convolve8_*_c; crates/swrc-vpx's tests check
 * that against every VP9 filter.
 */

#include <assert.h>
#include <string.h>
#include <tmmintrin.h>  // SSSE3

#include "./vpx_config.h"
#include "./vpx_dsp_rtcd.h"
#include "vpx_dsp/vpx_filter.h"
#include "vpx_dsp/x86/convolve.h"
#include "vpx_dsp/x86/convolve_ssse3.h"
#include "vpx_ports/mem.h"

/* Upstream's intrinsics kernels (vpx_subpixel_8t_intrin_ssse3.c). */
filter8_1dfunction vpx_filter_block1d4_h8_intrin_ssse3;
filter8_1dfunction vpx_filter_block1d8_h8_intrin_ssse3;
filter8_1dfunction vpx_filter_block1d8_v8_intrin_ssse3;

/* The kernels this file defines. */
filter8_1dfunction vpx_filter_block1d16_h8_ssse3;
filter8_1dfunction vpx_filter_block1d16_v8_ssse3;
filter8_1dfunction vpx_filter_block1d4_v8_ssse3;
filter8_1dfunction vpx_filter_block1d16_h2_ssse3;
filter8_1dfunction vpx_filter_block1d16_v2_ssse3;
filter8_1dfunction vpx_filter_block1d8_h2_ssse3;
filter8_1dfunction vpx_filter_block1d8_v2_ssse3;
filter8_1dfunction vpx_filter_block1d4_h2_ssse3;
filter8_1dfunction vpx_filter_block1d4_v2_ssse3;
filter8_1dfunction vpx_filter_block1d16_h8_avg_ssse3;
filter8_1dfunction vpx_filter_block1d16_v8_avg_ssse3;
filter8_1dfunction vpx_filter_block1d8_h8_avg_ssse3;
filter8_1dfunction vpx_filter_block1d8_v8_avg_ssse3;
filter8_1dfunction vpx_filter_block1d4_h8_avg_ssse3;
filter8_1dfunction vpx_filter_block1d4_v8_avg_ssse3;
filter8_1dfunction vpx_filter_block1d16_h2_avg_ssse3;
filter8_1dfunction vpx_filter_block1d16_v2_avg_ssse3;
filter8_1dfunction vpx_filter_block1d8_h2_avg_ssse3;
filter8_1dfunction vpx_filter_block1d8_v2_avg_ssse3;
filter8_1dfunction vpx_filter_block1d4_h2_avg_ssse3;
filter8_1dfunction vpx_filter_block1d4_v2_avg_ssse3;

static INLINE __m128i load4(const uint8_t *p) {
  int32_t v;
  memcpy(&v, p, 4);
  return _mm_cvtsi32_si128(v);
}

static INLINE void store4(uint8_t *p, __m128i v) {
  const int32_t x = _mm_cvtsi128_si32(v);
  memcpy(p, &x, 4);
}

/*
 * 8-tap kernels.
 */

/* 16 columns: the 8-column kernel twice. */
void vpx_filter_block1d16_h8_ssse3(const uint8_t *src_ptr, ptrdiff_t src_pitch,
                                   uint8_t *output_ptr, ptrdiff_t out_pitch,
                                   uint32_t output_height,
                                   const int16_t *filter) {
  vpx_filter_block1d8_h8_intrin_ssse3(src_ptr, src_pitch, output_ptr, out_pitch,
                                      output_height, filter);
  vpx_filter_block1d8_h8_intrin_ssse3(src_ptr + 8, src_pitch, output_ptr + 8,
                                      out_pitch, output_height, filter);
}

void vpx_filter_block1d16_v8_ssse3(const uint8_t *src_ptr, ptrdiff_t src_pitch,
                                   uint8_t *output_ptr, ptrdiff_t out_pitch,
                                   uint32_t output_height,
                                   const int16_t *filter) {
  vpx_filter_block1d8_v8_intrin_ssse3(src_ptr, src_pitch, output_ptr, out_pitch,
                                      output_height, filter);
  vpx_filter_block1d8_v8_intrin_ssse3(src_ptr + 8, src_pitch, output_ptr + 8,
                                      out_pitch, output_height, filter);
}

/* 4 columns, vertical: vpx_filter_block1d8_v8_intrin_ssse3's arithmetic on
 * 4-byte rows (the upper lanes hold zeros and are dropped). */
void vpx_filter_block1d4_v8_ssse3(const uint8_t *src_ptr, ptrdiff_t src_pitch,
                                  uint8_t *output_ptr, ptrdiff_t out_pitch,
                                  uint32_t output_height,
                                  const int16_t *filter) {
  __m128i f[4], s[8], ss[4];
  uint32_t i;

  shuffle_filter_ssse3(filter, f);

  for (i = 0; i < 7; i++) s[i] = load4(src_ptr + i * src_pitch);

  for (i = 0; i < output_height; i++) {
    s[7] = load4(src_ptr + 7 * src_pitch);

    ss[0] = _mm_unpacklo_epi8(s[0], s[1]);
    ss[1] = _mm_unpacklo_epi8(s[2], s[3]);
    ss[2] = _mm_unpacklo_epi8(s[4], s[5]);
    ss[3] = _mm_unpacklo_epi8(s[6], s[7]);
    ss[0] = convolve8_8_ssse3(ss, f);
    ss[0] = _mm_packus_epi16(ss[0], ss[0]);
    store4(output_ptr, ss[0]);

    s[0] = s[1];
    s[1] = s[2];
    s[2] = s[3];
    s[3] = s[4];
    s[4] = s[5];
    s[5] = s[6];
    s[6] = s[7];
    src_ptr += src_pitch;
    output_ptr += out_pitch;
  }
}

/*
 * 2-tap (bilinear) kernels: out = (a * filter[3] + b * filter[4] + 64) >> 7
 * with b the pixel to the right of (horizontal) or below (vertical) a.
 * Both taps are at most 127 here (the one 128 kernel, {0,0,0,128,0,0,0,0},
 * is a copy and never reaches a convolution) and they sum to 128, so the
 * products fit the signed 16-bit lanes of pmaddubsw without saturating, and
 * the result equals the C reference's ROUND_POWER_OF_TWO(sum, FILTER_BITS).
 */

static INLINE __m128i bilinear_taps(const int16_t *filter) {
  assert(filter[3] >= 0 && filter[3] < 128);
  assert(filter[4] >= 0 && filter[4] < 128);
  return _mm_set1_epi16((int16_t)(filter[3] | (filter[4] << 8)));
}

/* 8 (a, b) pairs, interleaved as bytes, to 8 output pixels (16-bit lanes). */
static INLINE __m128i bilinear8(__m128i ab, __m128i taps) {
  const __m128i k64 = _mm_set1_epi16(64);
  return _mm_srai_epi16(_mm_add_epi16(_mm_maddubs_epi16(ab, taps), k64), 7);
}

static INLINE void bilinear16(const uint8_t *a, const uint8_t *b, uint8_t *out,
                              __m128i taps) {
  const __m128i va = _mm_loadu_si128((const __m128i *)a);
  const __m128i vb = _mm_loadu_si128((const __m128i *)b);
  const __m128i lo = bilinear8(_mm_unpacklo_epi8(va, vb), taps);
  const __m128i hi = bilinear8(_mm_unpackhi_epi8(va, vb), taps);
  _mm_storeu_si128((__m128i *)out, _mm_packus_epi16(lo, hi));
}

static INLINE void bilinear8px(const uint8_t *a, const uint8_t *b, uint8_t *out,
                               __m128i taps) {
  const __m128i va = _mm_loadl_epi64((const __m128i *)a);
  const __m128i vb = _mm_loadl_epi64((const __m128i *)b);
  const __m128i r = bilinear8(_mm_unpacklo_epi8(va, vb), taps);
  _mm_storel_epi64((__m128i *)out, _mm_packus_epi16(r, r));
}

static INLINE void bilinear4px(const uint8_t *a, const uint8_t *b, uint8_t *out,
                               __m128i taps) {
  const __m128i r = bilinear8(_mm_unpacklo_epi8(load4(a), load4(b)), taps);
  store4(out, _mm_packus_epi16(r, r));
}

#define BILINEAR_KERNEL(W, DIR, B_OFFSET, ROW)                               \
  void vpx_filter_block1d##W##_##DIR##2_ssse3(                               \
      const uint8_t *src_ptr, ptrdiff_t src_pitch, uint8_t *output_ptr,      \
      ptrdiff_t out_pitch, uint32_t output_height, const int16_t *filter) {  \
    const __m128i taps = bilinear_taps(filter);                              \
    uint32_t i;                                                              \
    for (i = 0; i < output_height; i++) {                                    \
      ROW(src_ptr, src_ptr + (B_OFFSET), output_ptr, taps);                  \
      src_ptr += src_pitch;                                                  \
      output_ptr += out_pitch;                                               \
    }                                                                        \
  }

BILINEAR_KERNEL(16, h, 1, bilinear16)
BILINEAR_KERNEL(16, v, src_pitch, bilinear16)
BILINEAR_KERNEL(8, h, 1, bilinear8px)
BILINEAR_KERNEL(8, v, src_pitch, bilinear8px)
BILINEAR_KERNEL(4, h, 1, bilinear4px)
BILINEAR_KERNEL(4, v, src_pitch, bilinear4px)

/*
 * Averaging kernels: the plain kernel into a scratch buffer, then each
 * destination pixel becomes (dst + result + 1) >> 1, as in the C reference.
 * Done in runs of up to 64 rows so the scratch buffer bounds the height.
 */

#define SCRATCH_ROWS 64

static INLINE void avg_rows16(const uint8_t *tmp, uint8_t *dst, ptrdiff_t pitch,
                              uint32_t rows) {
  uint32_t i;
  for (i = 0; i < rows; i++) {
    const __m128i a = _mm_load_si128((const __m128i *)(tmp + i * 16));
    const __m128i d = _mm_loadu_si128((const __m128i *)dst);
    _mm_storeu_si128((__m128i *)dst, _mm_avg_epu8(a, d));
    dst += pitch;
  }
}

static INLINE void avg_rows8(const uint8_t *tmp, uint8_t *dst, ptrdiff_t pitch,
                             uint32_t rows) {
  uint32_t i;
  for (i = 0; i < rows; i++) {
    const __m128i a = _mm_loadl_epi64((const __m128i *)(tmp + i * 16));
    const __m128i d = _mm_loadl_epi64((const __m128i *)dst);
    _mm_storel_epi64((__m128i *)dst, _mm_avg_epu8(a, d));
    dst += pitch;
  }
}

static INLINE void avg_rows4(const uint8_t *tmp, uint8_t *dst, ptrdiff_t pitch,
                             uint32_t rows) {
  uint32_t i;
  for (i = 0; i < rows; i++) {
    store4(dst, _mm_avg_epu8(load4(tmp + i * 16), load4(dst)));
    dst += pitch;
  }
}

#define AVG_KERNEL(W, DIR_TAPS, PLAIN)                                       \
  void vpx_filter_block1d##W##_##DIR_TAPS##_avg_ssse3(                       \
      const uint8_t *src_ptr, ptrdiff_t src_pitch, uint8_t *output_ptr,      \
      ptrdiff_t out_pitch, uint32_t output_height, const int16_t *filter) {  \
    DECLARE_ALIGNED(16, uint8_t, tmp[SCRATCH_ROWS * 16]);                    \
    while (output_height > 0) {                                              \
      const uint32_t rows =                                                  \
          output_height > SCRATCH_ROWS ? SCRATCH_ROWS : output_height;       \
      PLAIN(src_ptr, src_pitch, tmp, 16, rows, filter);                      \
      avg_rows##W(tmp, output_ptr, out_pitch, rows);                         \
      src_ptr += rows * src_pitch;                                           \
      output_ptr += rows * out_pitch;                                        \
      output_height -= rows;                                                 \
    }                                                                        \
  }

AVG_KERNEL(16, h8, vpx_filter_block1d16_h8_ssse3)
AVG_KERNEL(16, v8, vpx_filter_block1d16_v8_ssse3)
AVG_KERNEL(8, h8, vpx_filter_block1d8_h8_intrin_ssse3)
AVG_KERNEL(8, v8, vpx_filter_block1d8_v8_intrin_ssse3)
AVG_KERNEL(4, h8, vpx_filter_block1d4_h8_intrin_ssse3)
AVG_KERNEL(4, v8, vpx_filter_block1d4_v8_ssse3)
AVG_KERNEL(16, h2, vpx_filter_block1d16_h2_ssse3)
AVG_KERNEL(16, v2, vpx_filter_block1d16_v2_ssse3)
AVG_KERNEL(8, h2, vpx_filter_block1d8_h2_ssse3)
AVG_KERNEL(8, v2, vpx_filter_block1d8_v2_ssse3)
AVG_KERNEL(4, h2, vpx_filter_block1d4_h2_ssse3)
AVG_KERNEL(4, v2, vpx_filter_block1d4_v2_ssse3)
