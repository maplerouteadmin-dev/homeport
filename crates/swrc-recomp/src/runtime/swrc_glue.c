/* Glue between recompiled code and the host runtime (swrc-run).
 * Hooks forward to the installed SwrcHost; without one they report and abort,
 * so the generated code can also be linked into a plain executable. */
/* glibc declares PTHREAD_MUTEX_RECURSIVE (swrc_serial_enter) only with a
 * feature macro set before the first include. */
#if !defined(_WIN32) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#include "swrc_image.h"
#include <setjmp.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

#if defined(_WIN32)
#define SWRC_EXPORT __declspec(dllexport)
#else
#define SWRC_EXPORT __attribute__((visibility("default")))
#endif

#define SWRC_ABI_VERSION 1u

static SwrcHost g_host;
static int g_has_host;

/* swrc_serial_enter/leave: a recursive lock, made on first use. */
#if defined(_WIN32)
#include <windows.h>
static CRITICAL_SECTION g_serial;
static INIT_ONCE g_serial_once = INIT_ONCE_STATIC_INIT;
static BOOL CALLBACK swrc_serial_init(PINIT_ONCE o, PVOID p, PVOID *x) { (void)o; (void)p; (void)x; InitializeCriticalSection(&g_serial); return TRUE; }
void swrc_serial_enter(void) { InitOnceExecuteOnce(&g_serial_once, swrc_serial_init, NULL, NULL); EnterCriticalSection(&g_serial); }
void swrc_serial_leave(void) { LeaveCriticalSection(&g_serial); }
#else
#include <pthread.h>
static pthread_mutex_t g_serial;
static pthread_once_t g_serial_once = PTHREAD_ONCE_INIT;
static void swrc_serial_init(void) {
    pthread_mutexattr_t a;
    pthread_mutexattr_init(&a);
    pthread_mutexattr_settype(&a, PTHREAD_MUTEX_RECURSIVE);
    pthread_mutex_init(&g_serial, &a);
}
void swrc_serial_enter(void) { pthread_once(&g_serial_once, swrc_serial_init); pthread_mutex_lock(&g_serial); }
void swrc_serial_leave(void) { pthread_mutex_unlock(&g_serial); }
#endif

static void swrc_unwind_if_halted(SwrcCpu *c) {
    if (c->halt && c->jmp) longjmp(*(jmp_buf *)c->jmp, 1);
}

void swrc_unimpl(SwrcCpu *c, uint64_t pc, uint32_t word) {
    if (g_has_host) {
        g_host.unimpl(g_host.ctx, c, pc, word);
        swrc_unwind_if_halted(c);
        return;
    }
    fprintf(stderr, "swrc: unimplemented instruction 0x%08x at 0x%llx\n", word, (unsigned long long)pc);
    abort();
}
void swrc_svc(SwrcCpu *c, uint8_t *m, uint32_t imm, uint64_t pc) {
    if (g_has_host) {
        g_host.svc(g_host.ctx, c, m, imm, pc);
        swrc_unwind_if_halted(c);
        return;
    }
    fprintf(stderr, "swrc: svc 0x%x at 0x%llx, but no runtime is attached\n", imm, (unsigned long long)pc);
    abort();
}
void swrc_brk(SwrcCpu *c, uint32_t imm, uint64_t pc) {
    if (g_has_host) {
        g_host.brk(g_host.ctx, c, imm, pc);
        swrc_unwind_if_halted(c);
        return;
    }
    fprintf(stderr, "swrc: brk 0x%x at 0x%llx\n", imm, (unsigned long long)pc);
    abort();
}
uint64_t swrc_mrs(SwrcCpu *c, uint32_t key) {
    if (g_has_host) return g_host.mrs(g_host.ctx, c, key);
    fprintf(stderr, "swrc: read of unsupported system register key 0x%x\n", key);
    return 0;
}
void swrc_msr(SwrcCpu *c, uint32_t key, uint64_t v) {
    if (g_has_host) { g_host.msr(g_host.ctx, c, key, v); return; }
    fprintf(stderr, "swrc: write of unsupported system register key 0x%x ignored\n", key);
}
uint64_t swrc_cntvct(void) {
    struct timespec ts;
    if (g_has_host) return g_host.cntvct(g_host.ctx);
#ifdef TIME_UTC
    timespec_get(&ts, TIME_UTC);
#else
    /* Some C libraries leave out C11's TIME_UTC (seen with gcc on Linux, Dec 2026). */
    clock_gettime(CLOCK_REALTIME, &ts);
#endif
    /* 19.2 MHz, the Switch system counter frequency. */
    return (uint64_t)ts.tv_sec * 19200000ull + (uint64_t)ts.tv_nsec * 192ull / 10000ull;
}
void swrc_missing_function(SwrcCpu *c, uint8_t *m, uint64_t addr) {
    if (g_has_host) {
        g_host.missing_function(g_host.ctx, c, m, addr);
        swrc_unwind_if_halted(c);
        return;
    }
    fprintf(stderr, "swrc: indirect call to 0x%llx, which has no recompiled function\n"
                    "      (add it to `functions` in the recomp config)\n", (unsigned long long)addr);
    abort();
}
void swrc_stub(SwrcCpu *c, uint8_t *m, uint64_t addr) {
    if (g_has_host) {
        g_host.stub(g_host.ctx, c, m, addr);
        swrc_unwind_if_halted(c);
        return;
    }
    fprintf(stderr, "swrc: function 0x%llx is marked skip but has no replacement\n", (unsigned long long)addr);
    abort();
}

int swrc_hle_try(SwrcCpu *c, uint8_t *m, uint64_t addr) {
    if (!g_has_host || !g_host.hle_try) return 0;
    int r = g_host.hle_try(g_host.ctx, c, m, addr) != 0;
    swrc_unwind_if_halted(c);
    return r;
}

volatile int swrc_trace_enabled = 0;
/* The host turns call tracing on and off through this pointer. */
SWRC_EXPORT volatile int *swrc_trace_flag(void) { return &swrc_trace_enabled; }
SWRC_EXPORT uint32_t swrc_module_abi(void) { return SWRC_ABI_VERSION; }

SWRC_EXPORT void swrc_module_info(SwrcModuleInfo *out) {
    out->image_base = SWRC_IMAGE_BASE;
    out->image_size = SWRC_IMAGE_SIZE;
    out->entry = SWRC_ENTRY;
    out->function_count = swrc_function_count;
    out->cpu_size = (uint32_t)sizeof(SwrcCpu);
    out->host_size = (uint32_t)sizeof(SwrcHost);
}

/* The function table (guest address -> recompiled function), sorted by
 * guest address: lets the host profiler name the guest function a sample
 * landed in. */
SWRC_EXPORT size_t swrc_module_functions(const SwrcFnEntry **out) {
    *out = swrc_functions;
    return swrc_function_count;
}

SWRC_EXPORT int swrc_module_set_host(const SwrcHost *h) {
    if (!h || h->size != sizeof(SwrcHost)) return -1;
    g_host = *h;
    g_has_host = 1;
    return 0;
}

/* Runs guest code at `addr` until it returns or the host sets c->halt.
 * Returns the halt code (0 when the guest function returned normally). */
/* Indirect-jump log: each distinct (site, target) once, to ijump.txt when
 * SWRC_IJUMP_LOG is set (read once). */
/* A function in this module or, through the host, another one. */
static SwrcFn swrc_lookup_any(uint64_t addr) {
    SwrcFn fn = swrc_lookup(addr);
    if (!fn && g_has_host && g_host.lookup) fn = (SwrcFn)g_host.lookup(g_host.ctx, addr);
    return fn;
}

static volatile int swrc_ijump_mode = -1;
static uint64_t swrc_ijump_seen[1 << 16][2];
void swrc_ijump(SwrcCpu *c, uint8_t *m, uint64_t t, uint64_t site, uint64_t func) {
    if (swrc_ijump_mode < 0) swrc_ijump_mode = getenv("SWRC_IJUMP_LOG") != 0;
    if (swrc_ijump_mode) {
        uint64_t h = ((site * 0x9E3779B97F4A7C15ull) ^ (t * 0xC2B2AE3D27D4EB4Full)) >> 48;
        int fresh = 0;
        for (int i = 0; i < 64; i++) {
            uint64_t *e = swrc_ijump_seen[(h + i) & 0xFFFF];
            if (e[0] == site && e[1] == t) break;
            if (e[0] == 0) { e[0] = site; e[1] = t; fresh = 1; break; }
        }
        if (fresh) {
            FILE *f = fopen("ijump.txt", "a");
            if (f) { fprintf(f, "%llx %llx %llx\n", (unsigned long long)site, (unsigned long long)t, (unsigned long long)func); fclose(f); }
        }
    }
    /* A branch to the link register that is no function entry is a return
     * (the SDK's longjmp ends `br x30` after restoring the registers its
     * setjmp saved): unwind to that call site as `ret` would. */
    if (t == c->x[30] && !swrc_lookup_any(t)) { c->unwind = t; return; }
    swrc_icall(c, m, t);
}

void swrc_return_to(SwrcCpu *c, uint8_t *m, uint64_t addr) {
    SwrcFn fn = swrc_lookup_any(addr);
    if (fn) fn(c, m);
    else if (addr == 0xD1FF00000000ull) swrc_missing_function(c, m, addr); /* differential testing */
    else c->unwind = addr;
}

/* FPCR writes (MSR FPCR): the guest's flush-to-zero (FZ, bit 24) and
 * rounding mode (RMode, bits 23:22) become the host's (x86 MXCSR FTZ + DAZ
 * and RC), so the translated floating-point code follows them. Titles turn
 * FZ on around their physics. MXCSR is per host thread, as FPCR is per
 * guest thread. */
#if defined(_M_X64) || defined(__x86_64__)
#if defined(__GNUC__) || defined(__clang__)
/* ldmxcsr itself, not _mm_setcsr: <xmmintrin.h> brings <mmintrin.h>, whose
 * MMX builtins clang 20 removed. A file preprocessed with an older clang's
 * headers (a Steam Deck's, compiled on a linked PC) then failed there
 * ("invalid conversion between vector type '__m64' ..."). */
#define SWRC_SETCSR(v) do { unsigned swrc_csr_ = (v); __asm__ __volatile__("ldmxcsr %0" : : "m"(swrc_csr_)); } while (0)
#else
#include <xmmintrin.h>
#define SWRC_SETCSR(v) _mm_setcsr(v)
#endif
#endif
void swrc_set_fpcr(SwrcCpu *c, uint32_t v) {
    c->fpcr = v;
#if defined(_M_X64) || defined(__x86_64__)
    static const unsigned rc[4] = { 0x0000u, 0x4000u, 0x2000u, 0x6000u }; /* RN RP RM RZ */
    unsigned m = 0x1F80u | rc[(v >> 22) & 3];
    if (v & (1u << 24)) m |= 0x8040u; /* FTZ | DAZ */
    SWRC_SETCSR(m);
#endif
}

SWRC_EXPORT uint32_t swrc_module_run(SwrcCpu *c, uint8_t *m, uint64_t addr) {
    jmp_buf jb;
    void *prev = c->jmp;
    c->jmp = &jb;
    c->halt = 0;
    c->unwind = 0;
    if (setjmp(jb) == 0) swrc_icall(c, m, addr);
    /* An unwind that no recompiled caller claimed: report where it went. */
    if (c->unwind && !c->halt) {
        uint64_t to = c->unwind;
        c->unwind = 0;
        swrc_missing_function(c, m, to);
    }
    c->jmp = prev;
    return c->halt;
}
