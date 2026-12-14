/*
 * Checks libvpx's x86 SIMD decode functions against its C reference: the
 * sub-pixel convolutions (SSSE3, AVX2; partly Homeport's own kernels, see
 * third_party/libvpx/homeport/), the inverse transforms (SSE2, SSSE3, AVX2)
 * and the loop filters (SSE2, AVX2), each on random input, byte for byte.
 * crates/swrc-vpx's tests run it.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "./vpx_config.h"
#include "./vpx_dsp_rtcd.h"
#include "./vp9_rtcd.h"
#include "vp9/common/vp9_filter.h"
#include "vpx_dsp/vpx_dsp_common.h"
#include "vpx_ports/mem.h"
#include "vpx_ports/x86.h"

/* The CPU's SIMD sets, as libvpx sees them (HAS_* bits of vpx_ports/x86.h). */
unsigned swrc_vpx_simd_caps(void) { return (unsigned)x86_simd_caps(); }

/* The best set libvpx's decoders will use on this CPU. */
const char *swrc_vpx_simd_level(void) {
    const unsigned caps = swrc_vpx_simd_caps();
    if (caps & HAS_AVX2) return "avx2";
    if (caps & HAS_SSSE3) return "ssse3";
    return "sse2";
}

typedef struct Report {
    unsigned checks;     /* comparisons made */
    unsigned mismatches; /* of which differed */
    char first[256];     /* the first mismatch, described */
} Report;

static uint32_t rng_state = 0x9e3779b9u;

/* SWRC_VPX_CHECK_VERBOSE in the environment: name each function as it is checked. */
static int verbose;

static void checking(const char *name) {
    if (verbose) {
        fprintf(stderr, "checking %s\n", name);
        fflush(stderr);
    }
}

static uint32_t rnd(void) {
    uint32_t x = rng_state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    return rng_state = x;
}

static int rnd_range(int lo, int hi) { return lo + (int)(rnd() % (uint32_t)(hi - lo + 1)); }

static void fill(uint8_t *p, size_t n) {
    while (n--) *p++ = (uint8_t)rnd();
}

static void mismatch(Report *r, const char *what, const uint8_t *a, const uint8_t *b, size_t n) {
    r->checks++;
    if (memcmp(a, b, n) == 0) return;
    if (r->mismatches++ == 0) {
        size_t i = 0;
        while (a[i] == b[i]) i++;
        snprintf(r->first, sizeof r->first, "%s: byte %u is %u, C gives %u", what, (unsigned)i, b[i], a[i]);
    }
}

/*
 * Sub-pixel convolutions.
 */

typedef void (*convolve_fn)(const uint8_t *src, ptrdiff_t src_stride, uint8_t *dst, ptrdiff_t dst_stride,
                            const InterpKernel *filter, int x0_q4, int x_step_q4, int y0_q4, int y_step_q4,
                            int w, int h);

static const int SIZES[] = { 4, 8, 16, 32, 64 };

/* Destinations are placed as the decoder places blocks: 16 columns or more
 * at 16-byte multiples (upstream's 16-wide kernels store aligned), 4 and 8
 * columns at 4- and 8-byte multiples; sources anywhere. */
#define SRC_STRIDE 128
#define DST_STRIDE 80
static uint8_t conv_src[SRC_STRIDE * SRC_STRIDE];
static DECLARE_ALIGNED(16, uint8_t, conv_dst_c[DST_STRIDE * DST_STRIDE]);
static DECLARE_ALIGNED(16, uint8_t, conv_dst_s[DST_STRIDE * DST_STRIDE]);

static int dst_offset(int w, int jitter) { return 8 * DST_STRIDE + 16 + (w < 16 ? w * (jitter & 1) : 0); }

static void check_convolve_fn(Report *r, const char *name, convolve_fn ref, convolve_fn simd) {
    checking(name);
    int k, p, q, wi, hi;
    char what[160];
    for (k = 0; k < 5; k++) { /* 8-tap regular, smooth, sharp; bilinear; 4-tap */
        const InterpKernel *filter = vp9_filter_kernels[k];
        for (p = 1; p < 16; p++) {
            for (q = 1; q < 16; q++) {
                for (wi = 0; wi < 5; wi++) {
                    for (hi = 0; hi < 5; hi++) {
                        const int w = SIZES[wi], h = SIZES[hi];
                        /* Unaligned, as in a frame; 3 rows/columns before and 4 after in reach. */
                        const uint8_t *src = conv_src + 16 * SRC_STRIDE + 16 + (p & 3);
                        const int off = dst_offset(w, q);
                        fill(conv_src, sizeof conv_src);
                        fill(conv_dst_c, sizeof conv_dst_c);
                        memcpy(conv_dst_s, conv_dst_c, sizeof conv_dst_c);
                        ref(src, SRC_STRIDE, conv_dst_c + off, DST_STRIDE, filter, p, 16, q, 16, w, h);
                        simd(src, SRC_STRIDE, conv_dst_s + off, DST_STRIDE, filter, p, 16, q, 16, w, h);
                        snprintf(what, sizeof what, "%s kernels %d x0 %d y0 %d %dx%d", name, k, p, q, w, h);
                        mismatch(r, what, conv_dst_c, conv_dst_s, sizeof conv_dst_c);
                    }
                }
            }
        }
    }
}

#define SCALED_STRIDE 320
static uint8_t scaled_src[SCALED_STRIDE * SCALED_STRIDE];

static void check_scaled(Report *r, const char *name, convolve_fn ref, convolve_fn simd) {
    checking(name);
    static const int STEPS[] = { 16, 20, 24, 32, 48, 64 };
    int k, si, ti, p, wi, hi;
    char what[160];
    for (k = 0; k < 4; k++) {
        const InterpKernel *filter = vp9_filter_kernels[k];
        for (si = 0; si < 6; si++) {
            for (ti = 0; ti < 6; ti++) {
                const int xs = STEPS[si], ys = STEPS[ti];
                for (p = 0; p < 16; p += 3) {
                    for (wi = 0; wi < 5; wi++) {
                        for (hi = 0; hi < 5; hi++) {
                            const int w = SIZES[wi], h = SIZES[hi];
                            const int x0 = p, y0 = (p * 7) & 15;
                            const uint8_t *src = scaled_src + 16 * SCALED_STRIDE + 16 + (p & 3);
                            const int off = dst_offset(w, p);
                            if (ys > 32 && h > 32) continue; /* outside what the functions take */
                            fill(scaled_src, sizeof scaled_src);
                            fill(conv_dst_c, sizeof conv_dst_c);
                            memcpy(conv_dst_s, conv_dst_c, sizeof conv_dst_c);
                            ref(src, SCALED_STRIDE, conv_dst_c + off, DST_STRIDE, filter, x0, xs, y0, ys, w, h);
                            simd(src, SCALED_STRIDE, conv_dst_s + off, DST_STRIDE, filter, x0, xs, y0, ys, w, h);
                            snprintf(what, sizeof what, "%s kernels %d x0 %d step %d y0 %d step %d %dx%d", name, k,
                                     x0, xs, y0, ys, w, h);
                            mismatch(r, what, conv_dst_c, conv_dst_s, sizeof conv_dst_c);
                        }
                    }
                }
            }
        }
    }
}

static void check_convolve(Report *r, unsigned caps) {
    struct {
        const char *name;
        convolve_fn c, ssse3, avx2;
    } fns[] = {
        { "vpx_convolve8_horiz", vpx_convolve8_horiz_c, vpx_convolve8_horiz_ssse3, vpx_convolve8_horiz_avx2 },
        { "vpx_convolve8_vert", vpx_convolve8_vert_c, vpx_convolve8_vert_ssse3, vpx_convolve8_vert_avx2 },
        { "vpx_convolve8", vpx_convolve8_c, vpx_convolve8_ssse3, vpx_convolve8_avx2 },
        { "vpx_convolve8_avg_horiz", vpx_convolve8_avg_horiz_c, vpx_convolve8_avg_horiz_ssse3,
          vpx_convolve8_avg_horiz_avx2 },
        { "vpx_convolve8_avg_vert", vpx_convolve8_avg_vert_c, vpx_convolve8_avg_vert_ssse3,
          vpx_convolve8_avg_vert_avx2 },
        { "vpx_convolve8_avg", vpx_convolve8_avg_c, vpx_convolve8_avg_ssse3, vpx_convolve8_avg_avx2 },
    };
    size_t i;
    char name[64];
    for (i = 0; i < sizeof fns / sizeof fns[0]; i++) {
        if (caps & HAS_SSSE3) {
            snprintf(name, sizeof name, "%s_ssse3", fns[i].name);
            check_convolve_fn(r, name, fns[i].c, fns[i].ssse3);
        }
        if (caps & HAS_AVX2) {
            snprintf(name, sizeof name, "%s_avx2", fns[i].name);
            check_convolve_fn(r, name, fns[i].c, fns[i].avx2);
        }
    }
    if (caps & HAS_SSSE3) check_scaled(r, "vpx_scaled_2d_ssse3", vpx_scaled_2d_c, vpx_scaled_2d_ssse3);
}

/*
 * Inverse transforms. Coefficients as a conforming 8-bit stream has them:
 * mostly small, a few larger, within the zone (top-left square) a partial
 * transform assumes; and DC-only blocks of large magnitude.
 */

typedef void (*idct_fn)(const tran_low_t *input, uint8_t *dest, int stride);
typedef void (*iht_fn)(const tran_low_t *input, uint8_t *dest, int stride, int tx_type);

/* Coefficients and destinations aligned as the decoder's are (the transforms
 * load coefficients aligned); transform blocks sit at multiples of their size. */
#define TX_STRIDE 48
static DECLARE_ALIGNED(32, tran_low_t, coeffs[32 * 32]);
static DECLARE_ALIGNED(32, uint8_t, tx_dst_c[TX_STRIDE * TX_STRIDE]);
static DECLARE_ALIGNED(32, uint8_t, tx_dst_s[TX_STRIDE * TX_STRIDE]);

static void random_coeffs(int size, int zone, int trial) {
    int y, x;
    memset(coeffs, 0, sizeof coeffs);
    if (trial % 4 == 0) {
        coeffs[0] = (tran_low_t)rnd_range(-4096, 4095);
        return;
    }
    for (y = 0; y < zone; y++) {
        for (x = 0; x < zone; x++) {
            const int roll = rnd_range(0, 9);
            int v = 0;
            if (roll < 4) v = rnd_range(-128, 127);
            else if (roll < 5) v = rnd_range(-1024, 1023);
            coeffs[y * size + x] = (tran_low_t)v;
        }
    }
}

static void check_idct_fn(Report *r, const char *name, idct_fn ref, idct_fn simd, int size, int zone) {
    checking(name);
    int trial;
    char what[160];
    for (trial = 0; trial < 300; trial++) {
        const int off = 4 * TX_STRIDE + size * (trial & 1);
        random_coeffs(size, zone, trial);
        fill(tx_dst_c, sizeof tx_dst_c);
        memcpy(tx_dst_s, tx_dst_c, sizeof tx_dst_c);
        ref(coeffs, tx_dst_c + off, TX_STRIDE);
        simd(coeffs, tx_dst_s + off, TX_STRIDE);
        snprintf(what, sizeof what, "%s trial %d", name, trial);
        mismatch(r, what, tx_dst_c, tx_dst_s, sizeof tx_dst_c);
    }
}

static void check_iht_fn(Report *r, const char *name, iht_fn ref, iht_fn simd, int size) {
    checking(name);
    int trial, tx_type;
    char what[160];
    for (tx_type = 0; tx_type < 4; tx_type++) {
        for (trial = 0; trial < 200; trial++) {
            const int off = 4 * TX_STRIDE + size * (trial & 1);
            random_coeffs(size, size, trial);
            fill(tx_dst_c, sizeof tx_dst_c);
            memcpy(tx_dst_s, tx_dst_c, sizeof tx_dst_c);
            ref(coeffs, tx_dst_c + off, TX_STRIDE, tx_type);
            simd(coeffs, tx_dst_s + off, TX_STRIDE, tx_type);
            snprintf(what, sizeof what, "%s type %d trial %d", name, tx_type, trial);
            mismatch(r, what, tx_dst_c, tx_dst_s, sizeof tx_dst_c);
        }
    }
}

static void check_transforms(Report *r, unsigned caps) {
    struct {
        const char *name;
        idct_fn c, simd;
        int size, zone;
        unsigned need;
    } fns[] = {
        { "vpx_idct4x4_16_add_sse2", vpx_idct4x4_16_add_c, vpx_idct4x4_16_add_sse2, 4, 4, HAS_SSE2 },
        { "vpx_idct4x4_1_add_sse2", vpx_idct4x4_1_add_c, vpx_idct4x4_1_add_sse2, 4, 1, HAS_SSE2 },
        { "vpx_idct8x8_64_add_sse2", vpx_idct8x8_64_add_c, vpx_idct8x8_64_add_sse2, 8, 8, HAS_SSE2 },
        { "vpx_idct8x8_12_add_sse2", vpx_idct8x8_12_add_c, vpx_idct8x8_12_add_sse2, 8, 4, HAS_SSE2 },
        { "vpx_idct8x8_12_add_ssse3", vpx_idct8x8_12_add_c, vpx_idct8x8_12_add_ssse3, 8, 4, HAS_SSSE3 },
        { "vpx_idct8x8_1_add_sse2", vpx_idct8x8_1_add_c, vpx_idct8x8_1_add_sse2, 8, 1, HAS_SSE2 },
        { "vpx_idct16x16_256_add_sse2", vpx_idct16x16_256_add_c, vpx_idct16x16_256_add_sse2, 16, 16, HAS_SSE2 },
        { "vpx_idct16x16_256_add_avx2", vpx_idct16x16_256_add_c, vpx_idct16x16_256_add_avx2, 16, 16, HAS_AVX2 },
        { "vpx_idct16x16_38_add_sse2", vpx_idct16x16_38_add_c, vpx_idct16x16_38_add_sse2, 16, 8, HAS_SSE2 },
        { "vpx_idct16x16_10_add_sse2", vpx_idct16x16_10_add_c, vpx_idct16x16_10_add_sse2, 16, 4, HAS_SSE2 },
        { "vpx_idct16x16_1_add_sse2", vpx_idct16x16_1_add_c, vpx_idct16x16_1_add_sse2, 16, 1, HAS_SSE2 },
        { "vpx_idct32x32_1024_add_sse2", vpx_idct32x32_1024_add_c, vpx_idct32x32_1024_add_sse2, 32, 32, HAS_SSE2 },
        { "vpx_idct32x32_1024_add_avx2", vpx_idct32x32_1024_add_c, vpx_idct32x32_1024_add_avx2, 32, 32, HAS_AVX2 },
        { "vpx_idct32x32_135_add_sse2", vpx_idct32x32_135_add_c, vpx_idct32x32_135_add_sse2, 32, 16, HAS_SSE2 },
        { "vpx_idct32x32_135_add_ssse3", vpx_idct32x32_135_add_c, vpx_idct32x32_135_add_ssse3, 32, 16, HAS_SSSE3 },
        { "vpx_idct32x32_135_add_avx2", vpx_idct32x32_135_add_c, vpx_idct32x32_135_add_avx2, 32, 16, HAS_AVX2 },
        { "vpx_idct32x32_34_add_sse2", vpx_idct32x32_34_add_c, vpx_idct32x32_34_add_sse2, 32, 8, HAS_SSE2 },
        { "vpx_idct32x32_34_add_ssse3", vpx_idct32x32_34_add_c, vpx_idct32x32_34_add_ssse3, 32, 8, HAS_SSSE3 },
        { "vpx_idct32x32_1_add_sse2", vpx_idct32x32_1_add_c, vpx_idct32x32_1_add_sse2, 32, 1, HAS_SSE2 },
    };
    size_t i;
    for (i = 0; i < sizeof fns / sizeof fns[0]; i++) {
        if (caps & fns[i].need) check_idct_fn(r, fns[i].name, fns[i].c, fns[i].simd, fns[i].size, fns[i].zone);
    }
    if (caps & HAS_SSE2) {
        check_iht_fn(r, "vp9_iht4x4_16_add_sse2", vp9_iht4x4_16_add_c, vp9_iht4x4_16_add_sse2, 4);
        check_iht_fn(r, "vp9_iht8x8_64_add_sse2", vp9_iht8x8_64_add_c, vp9_iht8x8_64_add_sse2, 8);
        check_iht_fn(r, "vp9_iht16x16_256_add_sse2", vp9_iht16x16_256_add_c, vp9_iht16x16_256_add_sse2, 16);
    }
}

/*
 * Loop filters, on edges between two areas of random flatness, with the
 * limits VP9 derives from a filter level and sharpness.
 */

typedef void (*lpf_fn)(uint8_t *s, int pitch, const uint8_t *blimit, const uint8_t *limit, const uint8_t *thresh);
typedef void (*lpf_dual_fn)(uint8_t *s, int pitch, const uint8_t *blimit0, const uint8_t *limit0,
                            const uint8_t *thresh0, const uint8_t *blimit1, const uint8_t *limit1,
                            const uint8_t *thresh1);

/* Edges fall on 8-pixel boundaries, as in a frame. */
#define LF_STRIDE 64
static DECLARE_ALIGNED(16, uint8_t, lf_c[LF_STRIDE * LF_STRIDE]);
static DECLARE_ALIGNED(16, uint8_t, lf_s[LF_STRIDE * LF_STRIDE]);

typedef struct Limits {
    DECLARE_ALIGNED(16, uint8_t, blimit[16]);
    DECLARE_ALIGNED(16, uint8_t, limit[16]);
    DECLARE_ALIGNED(16, uint8_t, thresh[16]);
} Limits;

static void random_limits(Limits *l) {
    const int lvl = rnd_range(0, 63), sharpness = rnd_range(0, 7);
    int lim = lvl >> ((sharpness > 0) + (sharpness > 4));
    if (sharpness > 0 && lim > 9 - sharpness) lim = 9 - sharpness;
    if (lim < 1) lim = 1;
    memset(l->limit, lim, 16);
    memset(l->blimit, 2 * (lvl + 2) + lim, 16);
    memset(l->thresh, lvl >> 4, 16);
}

/* An edge at row/column 32 (vertical: the edge runs vertically). */
static void random_edge(int vertical) {
    const int amp = rnd_range(0, 4);
    const int noise = amp == 0 ? 1 : amp == 1 ? 4 : amp == 2 ? 12 : amp == 3 ? 40 : 256;
    const int base0 = rnd_range(0, 255), base1 = rnd_range(0, 255);
    int y, x;
    for (y = 0; y < LF_STRIDE; y++) {
        for (x = 0; x < LF_STRIDE; x++) {
            const int side = (vertical ? x : y) >= 32;
            int v = (side ? base1 : base0) + rnd_range(-noise, noise) / 2;
            lf_c[y * LF_STRIDE + x] = (uint8_t)(v < 0 ? 0 : v > 255 ? 255 : v);
        }
    }
    memcpy(lf_s, lf_c, sizeof lf_c);
}

static void check_lpf_fn(Report *r, const char *name, lpf_fn ref, lpf_fn simd, int vertical) {
    checking(name);
    int trial;
    char what[160];
    for (trial = 0; trial < 400; trial++) {
        Limits l;
        const int at = 32 * LF_STRIDE + 32 - (vertical ? LF_STRIDE : 8) * (trial & 1);
        random_limits(&l);
        random_edge(vertical);
        ref(lf_c + at, LF_STRIDE, l.blimit, l.limit, l.thresh);
        simd(lf_s + at, LF_STRIDE, l.blimit, l.limit, l.thresh);
        snprintf(what, sizeof what, "%s trial %d", name, trial);
        mismatch(r, what, lf_c, lf_s, sizeof lf_c);
    }
}

static void check_lpf_dual_fn(Report *r, const char *name, lpf_dual_fn ref, lpf_dual_fn simd, int vertical) {
    checking(name);
    int trial;
    char what[160];
    for (trial = 0; trial < 400; trial++) {
        Limits l0, l1;
        const int at = 32 * LF_STRIDE + 32 - (vertical ? LF_STRIDE : 8) * (trial & 1);
        random_limits(&l0);
        random_limits(&l1);
        random_edge(vertical);
        ref(lf_c + at, LF_STRIDE, l0.blimit, l0.limit, l0.thresh, l1.blimit, l1.limit, l1.thresh);
        simd(lf_s + at, LF_STRIDE, l0.blimit, l0.limit, l0.thresh, l1.blimit, l1.limit, l1.thresh);
        snprintf(what, sizeof what, "%s trial %d", name, trial);
        mismatch(r, what, lf_c, lf_s, sizeof lf_c);
    }
}

static void check_loopfilters(Report *r, unsigned caps) {
    if (caps & HAS_SSE2) {
        check_lpf_fn(r, "vpx_lpf_horizontal_4_sse2", vpx_lpf_horizontal_4_c, vpx_lpf_horizontal_4_sse2, 0);
        check_lpf_fn(r, "vpx_lpf_horizontal_8_sse2", vpx_lpf_horizontal_8_c, vpx_lpf_horizontal_8_sse2, 0);
        check_lpf_fn(r, "vpx_lpf_horizontal_16_sse2", vpx_lpf_horizontal_16_c, vpx_lpf_horizontal_16_sse2, 0);
        check_lpf_fn(r, "vpx_lpf_horizontal_16_dual_sse2", vpx_lpf_horizontal_16_dual_c,
                     vpx_lpf_horizontal_16_dual_sse2, 0);
        check_lpf_fn(r, "vpx_lpf_vertical_4_sse2", vpx_lpf_vertical_4_c, vpx_lpf_vertical_4_sse2, 1);
        check_lpf_fn(r, "vpx_lpf_vertical_8_sse2", vpx_lpf_vertical_8_c, vpx_lpf_vertical_8_sse2, 1);
        check_lpf_fn(r, "vpx_lpf_vertical_16_sse2", vpx_lpf_vertical_16_c, vpx_lpf_vertical_16_sse2, 1);
        check_lpf_fn(r, "vpx_lpf_vertical_16_dual_sse2", vpx_lpf_vertical_16_dual_c, vpx_lpf_vertical_16_dual_sse2,
                     1);
        check_lpf_dual_fn(r, "vpx_lpf_horizontal_4_dual_sse2", vpx_lpf_horizontal_4_dual_c,
                          vpx_lpf_horizontal_4_dual_sse2, 0);
        check_lpf_dual_fn(r, "vpx_lpf_horizontal_8_dual_sse2", vpx_lpf_horizontal_8_dual_c,
                          vpx_lpf_horizontal_8_dual_sse2, 0);
        check_lpf_dual_fn(r, "vpx_lpf_vertical_4_dual_sse2", vpx_lpf_vertical_4_dual_c, vpx_lpf_vertical_4_dual_sse2,
                          1);
        check_lpf_dual_fn(r, "vpx_lpf_vertical_8_dual_sse2", vpx_lpf_vertical_8_dual_c, vpx_lpf_vertical_8_dual_sse2,
                          1);
    }
    if (caps & HAS_AVX2) {
        check_lpf_fn(r, "vpx_lpf_horizontal_16_avx2", vpx_lpf_horizontal_16_c, vpx_lpf_horizontal_16_avx2, 0);
        check_lpf_fn(r, "vpx_lpf_horizontal_16_dual_avx2", vpx_lpf_horizontal_16_dual_c,
                     vpx_lpf_horizontal_16_dual_avx2, 0);
    }
}

/*
 * Runs every check the CPU allows. Returns the number of mismatches (0 when
 * all is well), the number of comparisons in *checks, and a description of
 * the first mismatch in msg.
 */
unsigned swrc_vpx_simd_check(unsigned *checks, char *msg, size_t cap) {
    Report r;
    const unsigned caps = swrc_vpx_simd_caps();
    memset(&r, 0, sizeof r);
    rng_state = 0x9e3779b9u;
    verbose = getenv("SWRC_VPX_CHECK_VERBOSE") != NULL;
    vpx_dsp_rtcd();
    /* The dispatch itself: the convolution the decoder will call. */
    r.checks++;
    if ((caps & HAS_AVX2) ? vpx_convolve8 != vpx_convolve8_avx2
        : (caps & HAS_SSSE3) ? vpx_convolve8 != vpx_convolve8_ssse3 : vpx_convolve8 != vpx_convolve8_c) {
        r.mismatches++;
        snprintf(r.first, sizeof r.first, "vpx_convolve8 is not dispatched to the %s version", swrc_vpx_simd_level());
    }
    check_convolve(&r, caps);
    check_transforms(&r, caps);
    check_loopfilters(&r, caps);
    *checks = r.checks;
    if (cap) {
        strncpy(msg, r.first, cap - 1);
        msg[cap - 1] = 0;
    }
    return r.mismatches;
}
