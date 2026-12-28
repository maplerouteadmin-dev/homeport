/* AArch32 Advanced SIMD (NEON) helpers for code lifted by a32/lift.rs.
 * Included after swrc_a32.h, only by 32-bit programs.
 *
 * D register k is the 8 bytes at q[k/2].d[k%2]; a Q operation uses D
 * registers k and k+1 (k even), which are contiguous. D32/D33 (= q[16])
 * hold a duplicated scalar for the by-scalar forms. Floating point uses the
 * "standard FPSCR value" as the architecture requires for NEON: denormals
 * flushed to zero, NaN results are the default NaN. Saturation sets
 * FPSCR.QC (bit 27, kept in fpsr). */
#ifndef SWRC_A32_NEON_H
#define SWRC_A32_NEON_H

enum {
    SWRC_N_VHADD, SWRC_N_VQADD, SWRC_N_VRHADD, SWRC_N_VAND, SWRC_N_VBIC, SWRC_N_VORR, SWRC_N_VORN, SWRC_N_VEOR,
    SWRC_N_VBSL, SWRC_N_VBIT, SWRC_N_VBIF, SWRC_N_VHSUB, SWRC_N_VQSUB, SWRC_N_VCGT, SWRC_N_VCGE, SWRC_N_VSHL,
    SWRC_N_VQSHL, SWRC_N_VRSHL, SWRC_N_VQRSHL, SWRC_N_VMAX, SWRC_N_VMIN, SWRC_N_VABD, SWRC_N_VABA, SWRC_N_VADD,
    SWRC_N_VSUB, SWRC_N_VTST, SWRC_N_VCEQ, SWRC_N_VMLA, SWRC_N_VMLS, SWRC_N_VMUL, SWRC_N_VPMAX, SWRC_N_VPMIN,
    SWRC_N_VQDMULH, SWRC_N_VQRDMULH, SWRC_N_VPADD, SWRC_N_VFMA, SWRC_N_VFMS, SWRC_N_VACGE, SWRC_N_VACGT,
    SWRC_N_VRECPS, SWRC_N_VRSQRTS, SWRC_N_VMAXNM, SWRC_N_VMINNM,
    SWRC_N_VADDL, SWRC_N_VADDW, SWRC_N_VSUBL, SWRC_N_VSUBW, SWRC_N_VADDHN, SWRC_N_VRADDHN, SWRC_N_VABAL,
    SWRC_N_VSUBHN, SWRC_N_VRSUBHN, SWRC_N_VABDL, SWRC_N_VMLAL, SWRC_N_VQDMLAL, SWRC_N_VMLSL, SWRC_N_VQDMLSL,
    SWRC_N_VMULL, SWRC_N_VQDMULL,
    SWRC_N_VSHR, SWRC_N_VSRA, SWRC_N_VRSHR, SWRC_N_VRSRA, SWRC_N_VSRI, SWRC_N_VSLI, SWRC_N_VSHLIMM,
    SWRC_N_VQSHLIMM, SWRC_N_VQSHLU, SWRC_N_VSHRN, SWRC_N_VRSHRN, SWRC_N_VQSHRN, SWRC_N_VQRSHRN, SWRC_N_VQSHRUN,
    SWRC_N_VQRSHRUN, SWRC_N_VSHLL,
    SWRC_N_VREV64, SWRC_N_VREV32, SWRC_N_VREV16, SWRC_N_VPADDL, SWRC_N_VCLS, SWRC_N_VCLZ, SWRC_N_VCNT,
    SWRC_N_VMVN, SWRC_N_VPADAL, SWRC_N_VQABS, SWRC_N_VQNEG, SWRC_N_VCMPZERO, SWRC_N_VABS, SWRC_N_VNEG,
    SWRC_N_VSWP, SWRC_N_VTRN, SWRC_N_VUZP, SWRC_N_VZIP, SWRC_N_VMOVN, SWRC_N_VQMOVUN, SWRC_N_VQMOVN,
    SWRC_N_VSHLLMAX, SWRC_N_VCVTHALF, SWRC_N_VRECPE, SWRC_N_VRSQRTE, SWRC_N_VCVTINT
};

SWRC_INLINE uint8_t *swrc_a32_dp(SwrcCpu *c, int k) { return (uint8_t *)&c->q[k >> 1].d[k & 1]; }
SWRC_INLINE uint64_t swrc_a32_lg(const uint8_t *p, int size, int i) {
    switch (size) {
    case 0: return p[i];
    case 1: { uint16_t v; memcpy(&v, p + 2 * i, 2); return v; }
    case 2: { uint32_t v; memcpy(&v, p + 4 * i, 4); return v; }
    default: { uint64_t v; memcpy(&v, p + 8 * i, 8); return v; }
    }
}
SWRC_INLINE void swrc_a32_ls(uint8_t *p, int size, int i, uint64_t v) {
    switch (size) {
    case 0: p[i] = (uint8_t)v; break;
    case 1: { uint16_t t = (uint16_t)v; memcpy(p + 2 * i, &t, 2); break; }
    case 2: { uint32_t t = (uint32_t)v; memcpy(p + 4 * i, &t, 4); break; }
    default: memcpy(p + 8 * i, &v, 8); break;
    }
}
/* Copies `regs` D registers from k into buf (registers need not be pairs). */
SWRC_INLINE void swrc_a32_get(SwrcCpu *c, int k, int regs, uint8_t *buf) { for (int i = 0; i < regs; i++) memcpy(buf + 8 * i, swrc_a32_dp(c, (k + i) & 63), 8); }
SWRC_INLINE void swrc_a32_put(SwrcCpu *c, int k, int regs, const uint8_t *buf) { for (int i = 0; i < regs; i++) memcpy(swrc_a32_dp(c, (k + i) & 63), buf + 8 * i, 8); }

SWRC_INLINE float swrc_a32_fz(float f) {
    uint32_t u = swrc_f2u(f);
    return ((u & 0x7F800000u) == 0 && (u & 0x7FFFFF)) ? swrc_u2f(u & 0x80000000u) : f;
}
/* A result under the standard FPSCR: NaN -> default NaN, denormal -> zero. */
SWRC_INLINE float swrc_a32_fr(float f) { return f != f ? swrc_u2f(SWRC_DEFAULT_NAN_S) : swrc_a32_fz(f); }
SWRC_INLINE int64_t swrc_a32_sx(uint64_t v, int bits) { return bits >= 64 ? (int64_t)v : (int64_t)(v << (64 - bits)) >> (64 - bits); }
SWRC_INLINE uint64_t swrc_a32_sat(int64_t v, int bits, int uns, int *sat) {
    if (uns) {
        uint64_t mx = bits >= 64 ? ~0ull : (1ull << bits) - 1;
        if (v < 0) { *sat = 1; return 0; }
        if ((uint64_t)v > mx) { *sat = 1; return mx; }
        return (uint64_t)v;
    }
    int64_t mx = bits >= 64 ? INT64_MAX : (int64_t)((1ull << (bits - 1)) - 1), mn = -mx - 1;
    if (v > mx) { *sat = 1; return (uint64_t)mx; }
    if (v < mn) { *sat = 1; return (uint64_t)mn; }
    return (uint64_t)v;
}
SWRC_INLINE uint64_t swrc_a32_usat_u(uint64_t v, int bits, int *sat) {
    uint64_t mx = bits >= 64 ? ~0ull : (1ull << bits) - 1;
    if (v > mx) { *sat = 1; return mx; }
    return v;
}
#define SWRC_A32_QC(c, sat) do { if (sat) (c)->fpsr |= 1u << 27; } while (0)

/* A lane shifted by a signed amount (VSHL/VQSHL/VRSHL/VQRSHL by register,
 * VQSHL by immediate). */
SWRC_INLINE uint64_t swrc_a32_shl(uint64_t a, int bits, int u, int s, int rnd, int satf, int *sat) {
    uint64_t mask = bits == 64 ? ~0ull : (1ull << bits) - 1;
    if (u) {
        if (s >= 0) {
            if (a == 0) return 0;
            if (s >= bits || (a & ~(mask >> s))) {
                if (satf) { *sat = 1; return mask; }
                return s >= bits ? 0 : (a << s) & mask;
            }
            return a << s;
        }
        int n = -s;
        uint64_t r = n >= 64 ? 0 : a >> n;
        if (rnd && n <= 64) r += (a >> (n - 1)) & 1;
        return r & mask;
    }
    int64_t sa = swrc_a32_sx(a, bits);
    if (s >= 0) {
        if (sa == 0) return 0;
        int64_t mx = bits == 64 ? INT64_MAX : (int64_t)((1ull << (bits - 1)) - 1), mn = -mx - 1;
        if (s >= bits || sa > (mx >> s) || sa < (mn >> s)) {
            if (satf) { *sat = 1; return (uint64_t)(sa < 0 ? mn : mx) & mask; }
            return s >= bits ? 0 : ((uint64_t)sa << s) & mask;
        }
        return ((uint64_t)sa << s) & mask;
    }
    int n = -s;
    if (n >= 64) return rnd ? 0 : (uint64_t)(sa < 0 ? -1 : 0) & mask;
    int64_t r = sa >> n;
    if (rnd) r += (sa >> (n - 1)) & 1;
    return (uint64_t)r & mask;
}

SWRC_INLINE float swrc_a32_fmaxmin(float a, float b, int mx) {
    if (a != a || b != b) return swrc_u2f(SWRC_DEFAULT_NAN_S);
    if (a == b) return mx ? (signbit(a) ? b : a) : (signbit(a) ? a : b);
    return mx ? (a > b ? a : b) : (a < b ? a : b);
}
SWRC_INLINE float swrc_a32_lf(const uint8_t *p, int i) { return swrc_a32_fz(swrc_u2f((uint32_t)swrc_a32_lg(p, 2, i))); }

/* Three registers of the same length. */
SWRC_INLINE void swrc_a32_n3_lanes(SwrcCpu *c, int op, int size, int u, int fl, int q, int d, int n, int mm) {
    uint8_t a[16], b[16], t[16], r[16];
    int regs = q ? 2 : 1, bytes = 8 * regs, bits = 8 << size, lanes = bytes / (bits / 8), sat = 0;
    uint64_t mask = bits == 64 ? ~0ull : (1ull << bits) - 1;
    swrc_a32_get(c, n, regs, a); swrc_a32_get(c, mm, regs, b); swrc_a32_get(c, d, regs, t);
    if (op >= SWRC_N_VAND && op <= SWRC_N_VBIF) {
        for (int i = 0; i < bytes; i++) {
            uint8_t x = a[i], y = b[i], z = t[i];
            switch (op) {
            case SWRC_N_VAND: r[i] = x & y; break;
            case SWRC_N_VBIC: r[i] = x & ~y; break;
            case SWRC_N_VORR: r[i] = x | y; break;
            case SWRC_N_VORN: r[i] = x | ~y; break;
            case SWRC_N_VEOR: r[i] = x ^ y; break;
            case SWRC_N_VBSL: r[i] = (z & x) | (~z & y); break;
            case SWRC_N_VBIT: r[i] = (x & y) | (z & ~y); break;
            default: r[i] = (z & y) | (x & ~y); break;
            }
        }
        swrc_a32_put(c, d, regs, r);
        return;
    }
    int pairwise = (op == SWRC_N_VPADD || op == SWRC_N_VPMAX || op == SWRC_N_VPMIN);
    for (int i = 0; i < lanes; i++) {
        int ja = i, jb = i;
        const uint8_t *pa = a, *pb = b;
        if (pairwise) {
            int half = lanes / 2;
            pa = pb = i < half ? a : b;
            ja = (i % half) * 2;
            jb = ja + 1;
        }
        if (fl) {
            float x = swrc_a32_lf(pa, ja), y = swrc_a32_lf(pb, jb), z = swrc_a32_lf(t, i), v = 0;
            int cmp = -1;
            switch (op) {
            case SWRC_N_VADD: case SWRC_N_VPADD: v = x + y; break;
            case SWRC_N_VSUB: v = x - y; break;
            case SWRC_N_VMUL: v = x * y; break;
            case SWRC_N_VMLA: { volatile float p = swrc_a32_fr(x * y); v = z + p; break; }
            case SWRC_N_VMLS: { volatile float p = swrc_a32_fr(x * y); v = z - p; break; }
            case SWRC_N_VFMA: v = fmaf(x, y, z); break;
            case SWRC_N_VFMS: v = fmaf(-x, y, z); break;
            case SWRC_N_VABD: v = fabsf(swrc_a32_fr(x - y)); break;
            case SWRC_N_VMAX: case SWRC_N_VPMAX: v = swrc_a32_fmaxmin(x, y, 1); break;
            case SWRC_N_VMIN: case SWRC_N_VPMIN: v = swrc_a32_fmaxmin(x, y, 0); break;
            case SWRC_N_VMAXNM: v = (x != x && y == y) ? y : (y != y && x == x) ? x : swrc_a32_fmaxmin(x, y, 1); break;
            case SWRC_N_VMINNM: v = (x != x && y == y) ? y : (y != y && x == x) ? x : swrc_a32_fmaxmin(x, y, 0); break;
            case SWRC_N_VRECPS: v = ((isinf(x) && y == 0) || (isinf(y) && x == 0)) ? 2.0f : 2.0f - swrc_a32_fr(x * y); break;
            case SWRC_N_VRSQRTS: v = ((isinf(x) && y == 0) || (isinf(y) && x == 0)) ? 1.5f : (3.0f - swrc_a32_fr(x * y)) / 2.0f; break;
            case SWRC_N_VCEQ: cmp = x == y; break;
            case SWRC_N_VCGE: cmp = x >= y; break;
            case SWRC_N_VCGT: cmp = x > y; break;
            case SWRC_N_VACGE: cmp = fabsf(x) >= fabsf(y); break;
            case SWRC_N_VACGT: cmp = fabsf(x) > fabsf(y); break;
            default: break;
            }
            swrc_a32_ls(r, 2, i, cmp >= 0 ? (cmp ? 0xFFFFFFFFu : 0) : swrc_f2u(swrc_a32_fr(v)));
            continue;
        }
        uint64_t x = swrc_a32_lg(pa, size, ja), y = swrc_a32_lg(pb, size, jb), z = swrc_a32_lg(t, size, i), v = 0;
        int64_t sx = swrc_a32_sx(x, bits), sy = swrc_a32_sx(y, bits);
        switch (op) {
        case SWRC_N_VADD: case SWRC_N_VPADD: v = x + y; break;
        case SWRC_N_VSUB: v = x - y; break;
        case SWRC_N_VMUL:
            if (u) { v = 0; for (int k = 0; k < bits; k++) if ((y >> k) & 1) v ^= x << k; } /* polynomial */
            else v = x * y;
            break;
        case SWRC_N_VMLA: v = z + x * y; break;
        case SWRC_N_VMLS: v = z - x * y; break;
        case SWRC_N_VTST: v = (x & y) ? mask : 0; break;
        case SWRC_N_VCEQ: v = x == y ? mask : 0; break;
        case SWRC_N_VCGT: v = (u ? x > y : sx > sy) ? mask : 0; break;
        case SWRC_N_VCGE: v = (u ? x >= y : sx >= sy) ? mask : 0; break;
        case SWRC_N_VMAX: case SWRC_N_VPMAX: v = u ? (x > y ? x : y) : (uint64_t)(sx > sy ? sx : sy); break;
        case SWRC_N_VMIN: case SWRC_N_VPMIN: v = u ? (x < y ? x : y) : (uint64_t)(sx < sy ? sx : sy); break;
        case SWRC_N_VABD: v = u ? (x > y ? x - y : y - x) : (uint64_t)(sx > sy ? sx - sy : sy - sx); break;
        case SWRC_N_VABA: v = z + (u ? (x > y ? x - y : y - x) : (uint64_t)(sx > sy ? sx - sy : sy - sx)); break;
        case SWRC_N_VHADD: v = u ? (x >> 1) + (y >> 1) + (x & y & 1) : (uint64_t)((sx >> 1) + (sy >> 1) + (sx & sy & 1)); break;
        case SWRC_N_VRHADD: v = u ? (x >> 1) + (y >> 1) + ((x | y) & 1) : (uint64_t)((sx >> 1) + (sy >> 1) + ((sx | sy) & 1)); break;
        case SWRC_N_VHSUB: v = u ? (x >> 1) - (y >> 1) - ((~x & y) & 1) : (uint64_t)((sx >> 1) - (sy >> 1) - ((~sx & sy) & 1)); break;
        case SWRC_N_VQADD:
            if (u) { v = x + y; if (v < x || v > mask) { v = mask; sat = 1; } }
            else if (bits < 64) v = swrc_a32_sat(sx + sy, bits, 0, &sat);
            else { int64_t rr = (int64_t)(x + y); if (((sx ^ rr) & (sy ^ rr)) < 0) { rr = sx < 0 ? INT64_MIN : INT64_MAX; sat = 1; } v = (uint64_t)rr; }
            break;
        case SWRC_N_VQSUB:
            if (u) { if (x < y) { v = 0; sat = 1; } else v = x - y; }
            else if (bits < 64) v = swrc_a32_sat(sx - sy, bits, 0, &sat);
            else { int64_t rr = (int64_t)(x - y); if (((sx ^ sy) & (sx ^ rr)) < 0) { rr = sx < 0 ? INT64_MIN : INT64_MAX; sat = 1; } v = (uint64_t)rr; }
            break;
        /* VSHL Dd, Dm, Dn: the value is the m operand (here y), shifted by
         * the signed bottom byte of n (here x). */
        case SWRC_N_VSHL: v = swrc_a32_shl(y, bits, u, (int8_t)x, 0, 0, &sat); break;
        case SWRC_N_VQSHL: v = swrc_a32_shl(y, bits, u, (int8_t)x, 0, 1, &sat); break;
        case SWRC_N_VRSHL: v = swrc_a32_shl(y, bits, u, (int8_t)x, 1, 0, &sat); break;
        case SWRC_N_VQRSHL: v = swrc_a32_shl(y, bits, u, (int8_t)x, 1, 1, &sat); break;
        case SWRC_N_VQDMULH: case SWRC_N_VQRDMULH: {
            int64_t mx = (int64_t)((1ull << (bits - 1)) - 1);
            if (sx == -mx - 1 && sy == -mx - 1) { v = (uint64_t)mx; sat = 1; break; }
            int64_t prod = sx * sy * 2 + (op == SWRC_N_VQRDMULH ? ((int64_t)1 << (bits - 1)) : 0);
            v = (uint64_t)(prod >> bits);
            break;
        }
        default: break;
        }
        swrc_a32_ls(r, size, i, v & mask);
    }
    SWRC_A32_QC(c, sat);
    swrc_a32_put(c, d, regs, r);
}

/* Three registers of different lengths: long (Q = D op D), wide (Q = Q op
 * D) and narrow (D = Q op Q); size = the narrow element size. u: 1
 * unsigned, 2 polynomial (VMULL.P8). */
SWRC_INLINE void swrc_a32_n3l(SwrcCpu *c, int op, int size, int u, int d, int n, int mm) {
    uint8_t a[16], b[16], t[16], r[16];
    int bits = 8 << size, lanes = 64 / bits, sat = 0;
    int narrow = (op == SWRC_N_VADDHN || op == SWRC_N_VRADDHN || op == SWRC_N_VSUBHN || op == SWRC_N_VRSUBHN);
    int wide_n = narrow || op == SWRC_N_VADDW || op == SWRC_N_VSUBW;
    uint64_t wmask = bits == 32 ? ~0ull : (1ull << (2 * bits)) - 1;
    swrc_a32_get(c, n, wide_n ? 2 : 1, a);
    swrc_a32_get(c, mm, narrow ? 2 : 1, b);
    swrc_a32_get(c, d, 2, t);
    for (int i = 0; i < lanes; i++) {
        uint64_t x = swrc_a32_lg(a, wide_n ? size + 1 : size, i);
        uint64_t y = swrc_a32_lg(b, narrow ? size + 1 : size, i);
        uint64_t z = swrc_a32_lg(t, size + 1, i);
        int64_t sx = swrc_a32_sx(x, wide_n ? 2 * bits : bits), sy = swrc_a32_sx(y, narrow ? 2 * bits : bits);
        uint64_t ex = u ? x : (uint64_t)sx, ey = u ? y : (uint64_t)sy, v = 0;
        switch (op) {
        case SWRC_N_VADDL: case SWRC_N_VADDW: v = ex + ey; break;
        case SWRC_N_VSUBL: case SWRC_N_VSUBW: v = ex - ey; break;
        case SWRC_N_VADDHN: v = ((x + y) & wmask) >> bits; break;
        case SWRC_N_VRADDHN: v = ((x + y + (1ull << (bits - 1))) & wmask) >> bits; break;
        case SWRC_N_VSUBHN: v = ((x - y) & wmask) >> bits; break;
        case SWRC_N_VRSUBHN: v = ((x - y + (1ull << (bits - 1))) & wmask) >> bits; break;
        case SWRC_N_VABDL: v = u ? (x > y ? x - y : y - x) : (uint64_t)(sx > sy ? sx - sy : sy - sx); break;
        case SWRC_N_VABAL: v = z + (u ? (x > y ? x - y : y - x) : (uint64_t)(sx > sy ? sx - sy : sy - sx)); break;
        case SWRC_N_VMULL:
            if (u == 2) { v = 0; for (int k = 0; k < bits; k++) if ((y >> k) & 1) v ^= x << k; }
            else v = u ? x * y : (uint64_t)(sx * sy);
            break;
        case SWRC_N_VMLAL: v = z + (u ? x * y : (uint64_t)(sx * sy)); break;
        case SWRC_N_VMLSL: v = z - (u ? x * y : (uint64_t)(sx * sy)); break;
        case SWRC_N_VQDMULL: case SWRC_N_VQDMLAL: case SWRC_N_VQDMLSL: {
            int64_t p;
            if (bits == 32 && sx == INT32_MIN && sy == INT32_MIN) { p = INT64_MAX; sat = 1; }
            else p = (int64_t)swrc_a32_sat(2 * sx * sy, 2 * bits, 0, &sat);
            if (op == SWRC_N_VQDMULL) { v = (uint64_t)p; break; }
            int64_t zz = swrc_a32_sx(z, 2 * bits);
            if (bits == 32) {
                int64_t rr = op == SWRC_N_VQDMLAL ? (int64_t)((uint64_t)zz + (uint64_t)p) : (int64_t)((uint64_t)zz - (uint64_t)p);
                int ovf = op == SWRC_N_VQDMLAL ? (((zz ^ rr) & (p ^ rr)) < 0) : (((zz ^ p) & (zz ^ rr)) < 0);
                if (ovf) { rr = zz < 0 ? INT64_MIN : INT64_MAX; sat = 1; }
                v = (uint64_t)rr;
            } else v = swrc_a32_sat(op == SWRC_N_VQDMLAL ? zz + p : zz - p, 2 * bits, 0, &sat);
            break;
        }
        default: break;
        }
        if (narrow) swrc_a32_ls(r, size, i, v);
        else swrc_a32_ls(r, size + 1, i, v & wmask);
    }
    SWRC_A32_QC(c, sat);
    swrc_a32_put(c, d, narrow ? 1 : 2, r);
}

/* Duplicates scalar Dm[idx] (size 1 or 2) into D32/D33 (q[16]). */
SWRC_INLINE void swrc_a32_scalar(SwrcCpu *c, int mreg, int size, int idx) {
    uint64_t v = swrc_a32_lg(swrc_a32_dp(c, mreg), size, idx);
    uint64_t p = size == 1 ? (v & 0xFFFF) * 0x0001000100010001ull : (v & 0xFFFFFFFFull) * 0x0000000100000001ull;
    c->q[16].d[0] = p;
    c->q[16].d[1] = p;
}

/* Shifts by an immediate; size = element size (the narrow side for VSHRN
 * and VSHLL, whose source / destination is twice as wide). */
SWRC_INLINE void swrc_a32_nsh(SwrcCpu *c, int op, int size, int u, int q, int d, int mm, int sh) {
    uint8_t a[16], t[16], r[16];
    int bits = 8 << size, sat = 0;
    int narrow = op >= SWRC_N_VSHRN && op <= SWRC_N_VQRSHRUN, wide = op == SWRC_N_VSHLL;
    int regs = (narrow || wide) ? 1 : (q ? 2 : 1), lanes = 8 * regs / (bits / 8);
    uint64_t mask = bits == 64 ? ~0ull : (1ull << bits) - 1;
    swrc_a32_get(c, mm, narrow ? 2 : regs, a);
    swrc_a32_get(c, d, 2, t);
    for (int i = 0; i < lanes; i++) {
        uint64_t v = 0;
        if (narrow) {
            uint64_t x = swrc_a32_lg(a, size + 1, i);
            int64_t sx = swrc_a32_sx(x, 2 * bits);
            int rnd = (op == SWRC_N_VRSHRN || op == SWRC_N_VQRSHRN || op == SWRC_N_VQRSHRUN);
            int sgn = (op == SWRC_N_VQSHRUN || op == SWRC_N_VQRSHRUN) || ((op == SWRC_N_VQSHRN || op == SWRC_N_VQRSHRN) && !u);
            int64_t val;
            if (sgn) val = (sx >> sh) + (rnd ? ((sx >> (sh - 1)) & 1) : 0);
            else val = (int64_t)((x >> sh) + (rnd ? ((x >> (sh - 1)) & 1) : 0));
            if (op == SWRC_N_VSHRN || op == SWRC_N_VRSHRN) v = (uint64_t)val & mask;
            else if (op == SWRC_N_VQSHRUN || op == SWRC_N_VQRSHRUN) v = swrc_a32_sat(val, bits, 1, &sat);
            else if (u) v = swrc_a32_usat_u((uint64_t)val, bits, &sat);
            else v = swrc_a32_sat(val, bits, 0, &sat) & mask;
            swrc_a32_ls(r, size, i, v);
            continue;
        }
        uint64_t x = swrc_a32_lg(a, size, i), z = swrc_a32_lg(t, size, i);
        if (wide) {
            uint64_t e = u ? x : (uint64_t)swrc_a32_sx(x, bits);
            swrc_a32_ls(r, size + 1, i, (e << sh) & (bits == 32 ? ~0ull : (1ull << (2 * bits)) - 1));
            continue;
        }
        int64_t sx = swrc_a32_sx(x, bits);
        switch (op) {
        case SWRC_N_VSHR: case SWRC_N_VSRA: case SWRC_N_VRSHR: case SWRC_N_VRSRA: {
            int rnd = (op == SWRC_N_VRSHR || op == SWRC_N_VRSRA);
            if (u) v = (sh >= 64 ? 0 : x >> sh) + (rnd ? ((x >> (sh - 1)) & 1) : 0);
            else v = (uint64_t)((sh >= 64 ? (sx < 0 ? -1 : 0) : sx >> sh) + (rnd ? ((sx >> (sh - 1)) & 1) : 0));
            if (op == SWRC_N_VSRA || op == SWRC_N_VRSRA) v += z;
            break;
        }
        case SWRC_N_VSRI: { uint64_t m2 = sh >= 64 ? 0 : mask >> sh; v = (z & ~m2) | ((sh >= 64 ? 0 : x >> sh) & m2); break; }
        case SWRC_N_VSHLIMM: v = x << sh; break;
        case SWRC_N_VSLI: { uint64_t m2 = (mask << sh) & mask; v = (z & ~m2) | ((x << sh) & m2); break; }
        case SWRC_N_VQSHLIMM: v = swrc_a32_shl(x, bits, u, sh, 0, 1, &sat); break;
        case SWRC_N_VQSHLU:
            if (sx < 0) { v = 0; sat = 1; }
            else v = swrc_a32_shl(x, bits, 1, sh, 0, 1, &sat);
            break;
        default: break;
        }
        swrc_a32_ls(r, size, i, v & mask);
    }
    SWRC_A32_QC(c, sat);
    swrc_a32_put(c, d, wide ? 2 : narrow ? 1 : regs, r);
}

/* VCVT between float and fixed point (32-bit lanes); frac = fraction bits. */
SWRC_INLINE void swrc_a32_ncvt_fixed_lanes(SwrcCpu *c, int q, int d, int mm, int to_fixed, int uns, int frac) {
    uint8_t a[16], r[16];
    int regs = q ? 2 : 1;
    swrc_a32_get(c, mm, regs, a);
    for (int i = 0; i < 2 * regs; i++) {
        uint32_t raw = (uint32_t)swrc_a32_lg(a, 2, i), o;
        if (to_fixed) {
            double v = ldexp((double)swrc_a32_lf(a, i), frac);
            o = uns ? swrc_fcvt_u32(v, 3) : swrc_fcvt_i32(v, 3);
        } else {
            double x = uns ? (double)raw : (double)(int32_t)raw;
            o = swrc_f2u(swrc_a32_fz((float)ldexp(x, -frac)));
        }
        swrc_a32_ls(r, 2, i, o);
    }
    swrc_a32_put(c, d, regs, r);
}

/* Two registers, miscellaneous; `imm` carries the variant (see NeonOp). */
SWRC_INLINE void swrc_a32_n2_lanes(SwrcCpu *c, int op, int size, int u, int fl, int q, int d, int mm, int imm) {
    uint8_t a[16], t[16], r[16];
    int regs = q ? 2 : 1, bytes = 8 * regs, bits = 8 << size, lanes = bytes / (bits / 8), sat = 0;
    uint64_t mask = bits == 64 ? ~0ull : (1ull << bits) - 1;
    memset(r, 0, sizeof r);
    if (op == SWRC_N_VSWP || op == SWRC_N_VTRN || op == SWRC_N_VUZP || op == SWRC_N_VZIP) {
        uint8_t x[16], y[16], rx[16], ry[16];
        swrc_a32_get(c, d, regs, x);
        swrc_a32_get(c, mm, regs, y);
        if (op == SWRC_N_VSWP) {
            swrc_a32_put(c, d, regs, y);
            swrc_a32_put(c, mm, regs, x);
            return;
        }
        for (int i = 0; i < lanes; i++) {
            if (op == SWRC_N_VTRN) {
                /* d[2k+1] <-> m[2k] */
                swrc_a32_ls(rx, size, i, (i & 1) ? swrc_a32_lg(y, size, i - 1) : swrc_a32_lg(x, size, i));
                swrc_a32_ls(ry, size, i, (i & 1) ? swrc_a32_lg(y, size, i) : swrc_a32_lg(x, size, i + 1));
            } else if (op == SWRC_N_VZIP) {
                /* d = interleaved low halves of d and m, m = the high halves */
                int k = i / 2, h = lanes / 2;
                swrc_a32_ls(rx, size, i, swrc_a32_lg((i & 1) ? y : x, size, k));
                swrc_a32_ls(ry, size, i, swrc_a32_lg((i & 1) ? y : x, size, k + h));
            } else {
                /* VUZP: d = even lanes of d:m, m = odd lanes */
                int k = 2 * i;
                swrc_a32_ls(rx, size, i, k < lanes ? swrc_a32_lg(x, size, k) : swrc_a32_lg(y, size, k - lanes));
                swrc_a32_ls(ry, size, i, k + 1 < lanes ? swrc_a32_lg(x, size, k + 1) : swrc_a32_lg(y, size, k + 1 - lanes));
            }
        }
        swrc_a32_put(c, d, regs, rx);
        swrc_a32_put(c, mm, regs, ry);
        return;
    }
    int narrow = (op == SWRC_N_VMOVN || op == SWRC_N_VQMOVUN || op == SWRC_N_VQMOVN || (op == SWRC_N_VCVTHALF && imm == 0));
    int widen = (op == SWRC_N_VSHLLMAX || (op == SWRC_N_VCVTHALF && imm == 1));
    swrc_a32_get(c, mm, (narrow || q) ? 2 : 1, a);
    swrc_a32_get(c, d, 2, t);
    if (narrow || widen) {
        int nl = op == SWRC_N_VCVTHALF ? 4 : 64 / bits;
        for (int i = 0; i < nl; i++) {
            if (op == SWRC_N_VCVTHALF) {
                if (imm == 0) swrc_a32_ls(r, 1, i, swrc_f32_to_f16(swrc_a32_lf(a, i)));
                else swrc_a32_ls(r, 2, i, swrc_f2u(swrc_a32_fz(swrc_f16_to_f32((uint16_t)swrc_a32_lg(a, 1, i)))));
                continue;
            }
            if (widen) {
                swrc_a32_ls(r, size + 1, i, swrc_a32_lg(a, size, i) << bits);
                continue;
            }
            uint64_t x = swrc_a32_lg(a, size + 1, i), v;
            int64_t sx = swrc_a32_sx(x, 2 * bits);
            if (op == SWRC_N_VMOVN) v = x & mask;
            else if (op == SWRC_N_VQMOVUN) v = swrc_a32_sat(sx, bits, 1, &sat);
            else v = imm ? swrc_a32_usat_u(x, bits, &sat) : swrc_a32_sat(sx, bits, 0, &sat) & mask;
            swrc_a32_ls(r, size, i, v);
        }
        SWRC_A32_QC(c, sat);
        swrc_a32_put(c, d, narrow ? 1 : 2, r);
        return;
    }
    if (op == SWRC_N_VPADDL || op == SWRC_N_VPADAL) {
        uint64_t wmask = bits == 32 ? ~0ull : (1ull << (2 * bits)) - 1;
        for (int i = 0; i < lanes / 2; i++) {
            uint64_t x0 = swrc_a32_lg(a, size, 2 * i), x1 = swrc_a32_lg(a, size, 2 * i + 1);
            uint64_t s2 = u ? x0 + x1 : (uint64_t)(swrc_a32_sx(x0, bits) + swrc_a32_sx(x1, bits));
            if (op == SWRC_N_VPADAL) s2 += swrc_a32_lg(t, size + 1, i);
            swrc_a32_ls(r, size + 1, i, s2 & wmask);
        }
        swrc_a32_put(c, d, regs, r);
        return;
    }
    for (int i = 0; i < lanes; i++) {
        uint64_t x = swrc_a32_lg(a, size, i), v = 0;
        int64_t sx = swrc_a32_sx(x, bits);
        if (fl) {
            float f = swrc_a32_lf(a, i);
            uint32_t o = 0;
            switch (op) {
            case SWRC_N_VCMPZERO: {
                int k = imm == 0 ? f > 0 : imm == 1 ? f >= 0 : imm == 2 ? f == 0 : imm == 3 ? f <= 0 : f < 0;
                o = k ? 0xFFFFFFFFu : 0;
                break;
            }
            case SWRC_N_VABS: o = (uint32_t)x & 0x7FFFFFFFu; break;
            case SWRC_N_VNEG: o = (uint32_t)x ^ 0x80000000u; break;
            case SWRC_N_VRECPE: o = swrc_f2u(swrc_a32_fr(swrc_frecpe_s(f))); break;
            case SWRC_N_VRSQRTE: o = swrc_f2u(swrc_a32_fr(swrc_frsqrte_s(f))); break;
            case SWRC_N_VCVTINT:
                if (imm == 0) o = swrc_f2u(swrc_a32_fz((float)(int32_t)(uint32_t)x));
                else if (imm == 1) o = swrc_f2u(swrc_a32_fz((float)(uint32_t)x));
                else if (imm == 2) o = swrc_fcvt_i32((double)f, 3);
                else o = swrc_fcvt_u32((double)f, 3);
                break;
            default: break;
            }
            swrc_a32_ls(r, 2, i, o);
            continue;
        }
        switch (op) {
        case SWRC_N_VREV64: case SWRC_N_VREV32: case SWRC_N_VREV16: {
            int grp = op == SWRC_N_VREV64 ? 64 : op == SWRC_N_VREV32 ? 32 : 16, per = grp / bits;
            v = swrc_a32_lg(a, size, (i / per) * per + (per - 1 - i % per));
            break;
        }
        case SWRC_N_VCLS: for (int k = bits - 2; k >= 0 && (((x >> k) & 1) == ((x >> (bits - 1)) & 1)); k--) v++; break;
        case SWRC_N_VCLZ: for (int k = bits - 1; k >= 0 && !((x >> k) & 1); k--) v++; break;
        case SWRC_N_VCNT: for (uint64_t y = x; y; y >>= 1) v += y & 1; break;
        case SWRC_N_VMVN: v = ~x; break;
        case SWRC_N_VQABS: v = swrc_a32_sat(sx < 0 ? -sx : sx, bits, 0, &sat); break;
        case SWRC_N_VQNEG: v = swrc_a32_sat(-sx, bits, 0, &sat); break;
        case SWRC_N_VABS: v = (uint64_t)(sx < 0 ? -sx : sx); break;
        case SWRC_N_VNEG: v = (uint64_t)(-sx); break;
        case SWRC_N_VCMPZERO: {
            int k = imm == 0 ? sx > 0 : imm == 1 ? sx >= 0 : imm == 2 ? sx == 0 : imm == 3 ? sx <= 0 : sx < 0;
            v = k ? mask : 0;
            break;
        }
        default: break;
        }
        swrc_a32_ls(r, size, i, v & mask);
    }
    SWRC_A32_QC(c, sat);
    swrc_a32_put(c, d, regs, r);
}

/* VEXT: bytes pos.. of the concatenation m:n (n lowest). */
SWRC_INLINE void swrc_a32_vext(SwrcCpu *c, int q, int d, int n, int mm, int pos) {
    uint8_t x[32];
    int regs = q ? 2 : 1, bytes = 8 * regs;
    swrc_a32_get(c, n, regs, x);
    swrc_a32_get(c, mm, regs, x + bytes);
    swrc_a32_put(c, d, regs, x + pos);
}
/* VTBL/VTBX with a table of len D registers from n. */
SWRC_INLINE void swrc_a32_vtbl(SwrcCpu *c, int d, int n, int mm, int len, int tbx) {
    uint8_t tab[32], idx[8], r[8];
    for (int i = 0; i < len; i++) memcpy(tab + 8 * i, swrc_a32_dp(c, (n + i) & 31), 8);
    memcpy(idx, swrc_a32_dp(c, mm), 8);
    memcpy(r, swrc_a32_dp(c, d), 8);
    for (int i = 0; i < 8; i++) r[i] = idx[i] < 8 * len ? tab[idx[i]] : (tbx ? r[i] : 0);
    memcpy(swrc_a32_dp(c, d), r, 8);
}
SWRC_INLINE void swrc_a32_vdup_scalar(SwrcCpu *c, int q, int d, int mm, int size, int idx) {
    uint64_t v = swrc_a32_lg(swrc_a32_dp(c, mm), size, idx);
    uint64_t p = size == 0 ? (v & 0xFF) * 0x0101010101010101ull : size == 1 ? (v & 0xFFFF) * 0x0001000100010001ull : (v & 0xFFFFFFFFull) * 0x0000000100000001ull;
    memcpy(swrc_a32_dp(c, d), &p, 8);
    if (q) memcpy(swrc_a32_dp(c, d + 1), &p, 8);
}
/* VMOV/VMVN/VORR/VBIC (immediate) with the expanded 64-bit value. */
SWRC_INLINE void swrc_a32_nimm(SwrcCpu *c, int op, int q, int d, uint64_t v) {
    for (int i = 0; i < (q ? 2 : 1); i++) {
        uint64_t *p = (uint64_t *)swrc_a32_dp(c, d + i);
        switch (op) {
        case 0: *p = v; break;
        case 1: *p = ~v; break;
        case 2: *p |= v; break;
        default: *p &= ~v; break;
        }
    }
}

/* VLDn/VSTn. kind: 0 multiple (regs per structure member), 1 one lane,
 * 2 all lanes. Returns the bytes transferred (for writeback). */
SWRC_INLINE uint32_t swrc_a32_vldst(SwrcCpu *c, uint8_t *m, int load, int elems, int kind, int regs, int d, int inc, int size, int index, uint32_t addr) {
    int eb = 1 << size;
    uint32_t a = addr;
    if (kind == 0) {
        if (elems == 1) {
            for (int r = 0; r < regs; r++) {
                uint8_t *p = swrc_a32_dp(c, (d + r) & 31);
                if (load) memcpy(p, m + a, 8); else memcpy(m + a, p, 8);
                a += 8;
            }
            return a - addr;
        }
        for (int r = 0; r < regs; r++)
            for (int e = 0; e < 8 / eb; e++)
                for (int j = 0; j < elems; j++) {
                    uint8_t *p = swrc_a32_dp(c, (d + j * inc + r) & 31);
                    if (load) memcpy(p + e * eb, m + a, (size_t)eb); else memcpy(m + a, p + e * eb, (size_t)eb);
                    a += (uint32_t)eb;
                }
        return a - addr;
    }
    if (kind == 1) {
        for (int j = 0; j < elems; j++) {
            uint8_t *p = swrc_a32_dp(c, (d + j * inc) & 31);
            if (load) memcpy(p + index * eb, m + a, (size_t)eb); else memcpy(m + a, p + index * eb, (size_t)eb);
            a += (uint32_t)eb;
        }
        return a - addr;
    }
    for (int j = 0; j < elems; j++) {
        uint64_t v = 0;
        memcpy(&v, m + a, (size_t)eb);
        uint64_t p = size == 0 ? (v & 0xFF) * 0x0101010101010101ull : size == 1 ? (v & 0xFFFF) * 0x0001000100010001ull : size == 2 ? (v & 0xFFFFFFFFull) * 0x0000000100000001ull : v;
        for (int r = 0; r < regs; r++) memcpy(swrc_a32_dp(c, (d + j * inc + r) & 31), &p, 8);
        a += (uint32_t)eb;
    }
    return a - addr;
}

/* NEON floating point always rounds to nearest (the standard FPSCR value),
 * whatever FPSCR.RMode says; scalar VFP follows RMode through the host's
 * rounding mode (swrc_set_fpcr), so a float NEON op run under another mode
 * switches the host to round-to-nearest around itself. Flush-to-zero and
 * the default NaN are done in software (swrc_a32_lf / swrc_a32_fr). */
#if defined(_M_X64) || defined(__x86_64__)
#if defined(__GNUC__) || defined(__clang__)
/* stmxcsr/ldmxcsr themselves: no <xmmintrin.h> (see SWRC_SETCSR in swrc_glue.c). */
static inline unsigned swrc_a32_getcsr(void) { unsigned v; __asm__ __volatile__("stmxcsr %0" : "=m"(v)); return v; }
static inline void swrc_a32_setcsr(unsigned v) { __asm__ __volatile__("ldmxcsr %0" : : "m"(v)); }
#else
#include <xmmintrin.h>
#define swrc_a32_getcsr() _mm_getcsr()
#define swrc_a32_setcsr(v) _mm_setcsr(v)
#endif
#define SWRC_A32_RN_BEGIN(c, fl) unsigned swrc_mx_ = 0; int swrc_rn_ = (fl) && (((c)->fpcr >> 22) & 3) != 0; \
    if (swrc_rn_) { swrc_mx_ = swrc_a32_getcsr(); swrc_a32_setcsr(swrc_mx_ & ~0x6000u); }
#define SWRC_A32_RN_END() if (swrc_rn_) swrc_a32_setcsr(swrc_mx_)
#else
#include <fenv.h>
#define SWRC_A32_RN_BEGIN(c, fl) int swrc_mx_ = 0; int swrc_rn_ = (fl) && (((c)->fpcr >> 22) & 3) != 0; \
    if (swrc_rn_) { swrc_mx_ = fegetround(); fesetround(FE_TONEAREST); }
#define SWRC_A32_RN_END() if (swrc_rn_) fesetround(swrc_mx_)
#endif
SWRC_INLINE void swrc_a32_n3(SwrcCpu *c, int op, int size, int u, int fl, int q, int d, int n, int mm) {
    SWRC_A32_RN_BEGIN(c, fl);
    swrc_a32_n3_lanes(c, op, size, u, fl, q, d, n, mm);
    SWRC_A32_RN_END();
}
SWRC_INLINE void swrc_a32_n2(SwrcCpu *c, int op, int size, int u, int fl, int q, int d, int mm, int imm) {
    SWRC_A32_RN_BEGIN(c, fl || op == SWRC_N_VCVTINT || op == SWRC_N_VRECPE || op == SWRC_N_VRSQRTE);
    swrc_a32_n2_lanes(c, op, size, u, fl, q, d, mm, imm);
    SWRC_A32_RN_END();
}
SWRC_INLINE void swrc_a32_ncvt_fixed(SwrcCpu *c, int q, int d, int mm, int to_fixed, int uns, int frac) {
    SWRC_A32_RN_BEGIN(c, 1);
    swrc_a32_ncvt_fixed_lanes(c, q, d, mm, to_fixed, uns, frac);
    SWRC_A32_RN_END();
}

#endif
