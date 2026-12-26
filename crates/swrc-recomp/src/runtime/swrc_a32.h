/* AArch32 (A32) helpers for code lifted by a32/lift.rs. Included after
 * swrc_runtime.h, only by 32-bit programs: nothing here is used by
 * 64-bit games.
 *
 * Register mapping on SwrcCpu:
 *   x[0..14]  r0-r14 (low 32 bits; the upper half stays zero)
 *   x[15]     the target of a computed branch, call or return (written by
 *             the instruction just before the flow happens)
 *   x[16]     APSR.GE (bits 3:0)
 *   x[17]     APSR.Q (bit 0)
 *   n z c v   APSR.NZCV
 *   q[0..15]  D0-D31 / Q0-Q15 (Dn = q[n/2].d[n%2], S2n+k = Dn's half k)
 *   tpidrro_el0 / tpidr_el0  TPIDRURO / TPIDRURW
 */
#ifndef SWRC_A32_H
#define SWRC_A32_H

#define SWRC_A32_GE(c) ((c)->x[16])
#define SWRC_A32_Q(c) ((c)->x[17])

/* Shift with carry out (ARM ARM Shift_C); n = 0 leaves value and carry. */
SWRC_INLINE uint32_t swrc_a32_shc(uint32_t v, int ty, uint32_t n, uint8_t *cy) {
    if (n == 0) return v;
    switch (ty) {
    case 0:
        if (n < 32) { *cy = (uint8_t)((v >> (32 - n)) & 1); return v << n; }
        *cy = (uint8_t)(n == 32 ? v & 1 : 0);
        return 0;
    case 1:
        if (n < 32) { *cy = (uint8_t)((v >> (n - 1)) & 1); return v >> n; }
        *cy = (uint8_t)(n == 32 ? v >> 31 : 0);
        return 0;
    case 2:
        if (n < 32) { *cy = (uint8_t)((v >> (n - 1)) & 1); return (uint32_t)((int32_t)v >> n); }
        *cy = (uint8_t)(v >> 31);
        return (uint32_t)((int32_t)v >> 31);
    default:
        n &= 31;
        if (n == 0) { *cy = (uint8_t)(v >> 31); return v; }
        *cy = (uint8_t)((v >> (n - 1)) & 1);
        return (v >> n) | (v << (32 - n));
    }
}
/* Shift without carry (load/store offsets). */
SWRC_INLINE uint32_t swrc_a32_sh(uint32_t v, int ty, uint32_t n) { uint8_t cy = 0; return swrc_a32_shc(v, ty, n, &cy); }
SWRC_INLINE uint32_t swrc_a32_rrx(uint32_t v, uint8_t *cy) { uint32_t r = ((uint32_t)*cy << 31) | (v >> 1); *cy = (uint8_t)(v & 1); return r; }

/* Logical result flags: N, Z from r, C from the shifter, V kept. */
SWRC_INLINE uint32_t swrc_a32_logic(SwrcCpu *c, uint32_t r, uint8_t cy) {
    c->n = (uint8_t)(r >> 31); c->z = (uint8_t)(r == 0); c->c = cy;
    return r;
}

SWRC_INLINE uint32_t swrc_a32_cpsr(const SwrcCpu *c) {
    return ((uint32_t)c->n << 31) | ((uint32_t)c->z << 30) | ((uint32_t)c->c << 29) | ((uint32_t)c->v << 28) |
           ((uint32_t)(SWRC_A32_Q(c) & 1) << 27) | ((uint32_t)(SWRC_A32_GE(c) & 15) << 16) | 0x10u;
}
/* MSR APSR_<mask>: mask bit 3 = NZCVQ, bit 2 = GE. */
SWRC_INLINE void swrc_a32_msr(SwrcCpu *c, uint32_t v, int mask) {
    if (mask & 8) { swrc_set_flags4(c, v >> 28); SWRC_A32_Q(c) = (v >> 27) & 1; }
    if (mask & 4) SWRC_A32_GE(c) = (v >> 16) & 15;
}

/* Signed 32-bit add that sets Q on overflow (SMLA<x><y>, SMLAD, ...). */
SWRC_INLINE uint32_t swrc_a32_addq(SwrcCpu *c, uint32_t a, uint32_t b) {
    int64_t r = (int64_t)(int32_t)a + (int32_t)b;
    if (r != (int32_t)r) SWRC_A32_Q(c) = 1;
    return (uint32_t)r;
}
/* SignedSat(v, n) / UnsignedSat(v, n), setting Q when saturated. */
SWRC_INLINE uint32_t swrc_a32_ssat(SwrcCpu *c, int64_t v, int n) {
    int64_t hi = ((int64_t)1 << (n - 1)) - 1, lo = -((int64_t)1 << (n - 1));
    if (v > hi) { SWRC_A32_Q(c) = 1; return (uint32_t)hi; }
    if (v < lo) { SWRC_A32_Q(c) = 1; return (uint32_t)lo; }
    return (uint32_t)v;
}
SWRC_INLINE uint32_t swrc_a32_usat(SwrcCpu *c, int64_t v, int n) {
    int64_t hi = ((int64_t)1 << n) - 1;
    if (v > hi) { SWRC_A32_Q(c) = 1; return (uint32_t)hi; }
    if (v < 0) { SWRC_A32_Q(c) = 1; return 0; }
    return (uint32_t)v;
}
SWRC_INLINE uint32_t swrc_a32_ssat16(SwrcCpu *c, uint32_t v, int n) {
    uint32_t lo = swrc_a32_ssat(c, (int16_t)v, n) & 0xFFFF, hi = swrc_a32_ssat(c, (int16_t)(v >> 16), n) & 0xFFFF;
    return lo | hi << 16;
}
SWRC_INLINE uint32_t swrc_a32_usat16(SwrcCpu *c, uint32_t v, int n) {
    uint32_t lo = swrc_a32_usat(c, (int16_t)v, n) & 0xFFFF, hi = swrc_a32_usat(c, (int16_t)(v >> 16), n) & 0xFFFF;
    return lo | hi << 16;
}
/* QADD, QSUB, QDADD, QDSUB (op = bits 22:21): rm op rn. */
SWRC_INLINE uint32_t swrc_a32_qarith(SwrcCpu *c, int op, uint32_t rm, uint32_t rn) {
    int64_t b = (int32_t)rn;
    if (op & 2) b = (int32_t)swrc_a32_ssat(c, 2 * b, 32);
    return swrc_a32_ssat(c, (op & 1) ? (int64_t)(int32_t)rm - b : (int64_t)(int32_t)rm + b, 32);
}

/* Parallel add/subtract (A5.4.1/A5.4.2). u: unsigned; kind 1 = plain
 * (sets GE), 2 = saturating, 3 = halving; op: 0 ADD16, 1 ASX, 2 SAX,
 * 3 SUB16, 4 ADD8, 7 SUB8. */
SWRC_INLINE uint32_t swrc_a32_parallel(SwrcCpu *c, int u, int kind, int op, uint32_t a, uint32_t b) {
    uint32_t r = 0, ge = 0;
    int bytes = op >= 4, lanes = bytes ? 4 : 2, bits = bytes ? 8 : 16;
    uint32_t mask = bytes ? 0xFF : 0xFFFF;
    for (int i = 0; i < lanes; i++) {
        int sub;
        uint32_t ai = (a >> (i * bits)) & mask, bi;
        if (op == 1 || op == 2) {
            /* ASX: lo = a.lo - b.hi, hi = a.hi + b.lo; SAX the other way round. */
            bi = (b >> ((1 - i) * 16)) & mask;
            sub = (op == 1) ? (i == 0) : (i == 1);
        } else {
            bi = (b >> (i * bits)) & mask;
            sub = (op == 3 || op == 7);
        }
        int64_t x = u ? (int64_t)ai : (bytes ? (int64_t)(int8_t)ai : (int64_t)(int16_t)ai);
        int64_t y = u ? (int64_t)bi : (bytes ? (int64_t)(int8_t)bi : (int64_t)(int16_t)bi);
        int64_t s = sub ? x - y : x + y;
        uint32_t v;
        if (kind == 2) {
            int64_t hi = u ? (int64_t)mask : (int64_t)(mask >> 1), lo = u ? 0 : -(int64_t)(mask >> 1) - 1;
            v = (uint32_t)(s > hi ? hi : s < lo ? lo : s);
        } else if (kind == 3) {
            v = (uint32_t)(s >> 1);
        } else {
            v = (uint32_t)s;
            int set = u ? (sub ? s >= 0 : s > (int64_t)mask) : s >= 0;
            if (set) ge |= bytes ? (1u << i) : (3u << (2 * i));
        }
        r |= (v & mask) << (i * bits);
    }
    if (kind == 1) SWRC_A32_GE(c) = ge;
    return r;
}
SWRC_INLINE uint32_t swrc_a32_sel(const SwrcCpu *c, uint32_t a, uint32_t b) {
    uint32_t r = 0, ge = (uint32_t)SWRC_A32_GE(c);
    for (int i = 0; i < 4; i++) r |= (((ge >> i) & 1) ? a : b) & (0xFFu << (8 * i));
    return r;
}
SWRC_INLINE uint32_t swrc_a32_usad8(uint32_t a, uint32_t b) {
    uint32_t s = 0;
    for (int i = 0; i < 4; i++) {
        int x = (a >> (8 * i)) & 0xFF, y = (b >> (8 * i)) & 0xFF;
        s += (uint32_t)(x > y ? x - y : y - x);
    }
    return s;
}
/* SXTB16/UXTB16 (+ add form when add is nonzero). */
SWRC_INLINE uint32_t swrc_a32_xtb16(uint32_t v, int sgn, uint32_t add) {
    uint32_t lo = sgn ? (uint32_t)(int32_t)(int8_t)v : (v & 0xFF);
    uint32_t hi = sgn ? (uint32_t)(int32_t)(int8_t)(v >> 16) : ((v >> 16) & 0xFF);
    return ((lo + add) & 0xFFFF) | (((hi + (add >> 16)) & 0xFFFF) << 16);
}

/* ---- VFP ----
 * FPSCR is kept as AArch64 splits it: control bits (RMode, FZ, DN, AHP, trap
 * enables) in fpcr, NZCV (bits 31:28), QC and the cumulative exception bits
 * in fpsr. */
#define SWRC_A32_FPSR_MASK 0xF800009Fu
SWRC_INLINE uint32_t swrc_a32_fpscr(const SwrcCpu *c) { return (c->fpcr & ~SWRC_A32_FPSR_MASK) | (c->fpsr & SWRC_A32_FPSR_MASK); }
SWRC_INLINE void swrc_a32_set_fpscr(SwrcCpu *c, uint32_t v) {
    c->fpsr = v & SWRC_A32_FPSR_MASK;
    if ((v & ~SWRC_A32_FPSR_MASK) != c->fpcr) swrc_set_fpcr(c, v & ~SWRC_A32_FPSR_MASK);
}
/* VCMP: FPSCR.NZCV = unordered 0011, equal 0110, less 1000, greater 0010. */
SWRC_INLINE void swrc_a32_vcmp(SwrcCpu *c, double a, double b) {
    uint32_t f = (a != a || b != b) ? 3u : a == b ? 6u : a < b ? 8u : 2u;
    c->fpsr = (c->fpsr & 0x0FFFFFFFu) | (f << 28);
}
/* VMRS APSR_nzcv, FPSCR */
SWRC_INLINE void swrc_a32_vmrs_flags(SwrcCpu *c) { swrc_set_flags4(c, c->fpsr >> 28); }
/* VCVT to fixed point (round toward zero, saturating to `bits`), sign- or
 * zero-extended to 64 bits as the register receives it. */
SWRC_INLINE uint64_t swrc_a32_to_fixed(double v, int sgn, int bits, int frac) {
    v = ldexp(v, frac);
    if (bits == 32) return sgn ? (uint64_t)(int64_t)(int32_t)swrc_fcvt_i32(v, 3) : (uint64_t)swrc_fcvt_u32(v, 3);
    if (v != v) return 0;
    v = trunc(v);
    if (sgn) {
        int64_t r = v >= 32767.0 ? 32767 : v <= -32768.0 ? -32768 : (int64_t)v;
        return (uint64_t)r;
    }
    return v >= 65535.0 ? 65535u : v <= 0.0 ? 0u : (uint64_t)v;
}
SWRC_INLINE double swrc_a32_from_fixed(uint64_t raw, int sgn, int bits, int frac) {
    double x;
    if (bits == 16) x = sgn ? (double)(int16_t)raw : (double)(uint16_t)raw;
    else x = sgn ? (double)(int32_t)raw : (double)(uint32_t)raw;
    return ldexp(x, -frac);
}

/* Whether the instruction before `t` is a call (BL, BLX imm, BLX reg):
 * then `t` is a return address. Only code-region addresses (2 MB .. 1 GB in
 * the 32-bit layout) are read: host functions (0xF8000000 up) are not mapped. */
SWRC_INLINE int swrc_a32_after_call(uint8_t *m, uint32_t t) {
    if (t < 0x200004u || t >= 0x40000000u || (t & 3)) return 0;
    uint32_t w = swrc_ld32(m, (uint64_t)t - 4);
    if ((w >> 25) == 0x7Du) return 1;                                    /* BLX imm */
    if ((w >> 28) != 0xFu && ((w >> 24) & 0xFu) == 0xBu) return 1;       /* BL<c> */
    if ((w >> 28) != 0xFu && (w & 0x0FFFFFF0u) == 0x012FFF30u) return 1; /* BLX<c> reg */
    return 0;
}

/* A computed jump with no known target (swrc_ijump with LR = r14): a jump
 * where no function starts, to LR or to the instruction after a call (a
 * copy of LR returned through, as in `mov r0, lr; ...; bx r0`), is a return
 * (also longjmp-style code); else the function at the target runs in place
 * of the rest of this one. */
SWRC_INLINE void swrc_a32_ijump(SwrcCpu *c, uint8_t *m, uint32_t t, uint64_t site, uint64_t func) {
    if (!swrc_lookup(t) && (t == (uint32_t)c->x[14] || swrc_a32_after_call(m, t))) { c->unwind = t; return; }
    swrc_ijump(c, m, t, site, func);
}

/* Return to the address in x[15]: as SWRC_RETURN for AArch64, with LR = r14. */
/* After a computed jump that called its target in place: as SWRC_A32_RET,
 * and a return to the LR the jump left (`lr`), when that is outside this
 * function ([lo, hi]), is a plain return too: the caller checks it. */
#define SWRC_A32_TAIL_RET(lr, lo, hi) do { if (c->unwind) return; if ((uint32_t)c->x[15] != (uint32_t)ra && ((uint32_t)c->x[15] != (uint32_t)(lr) || ((uint32_t)(lr) >= (lo) && (uint32_t)(lr) <= (hi)))) swrc_return_to(c, m, (uint32_t)c->x[15]); return; } while (0)
#define SWRC_A32_RET() do { if (c->unwind) return; if ((uint32_t)c->x[15] != (uint32_t)ra) swrc_return_to(c, m, (uint32_t)c->x[15]); return; } while (0)

#endif
