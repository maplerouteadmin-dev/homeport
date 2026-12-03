// The few supervisor calls the test modules make, without libnx.
#pragma once
#include <stdint.h>

typedef struct {
    uint64_t addr;
    uint64_t size;
    uint32_t type;
    uint32_t attr;
    uint32_t perm;
    uint32_t ipc_refcount;
    uint32_t device_refcount;
    uint32_t padding;
} MemInfo;

static inline uint32_t svc_query_memory(MemInfo *info, uint64_t addr) {
    register uint64_t x0 __asm__("x0") = (uint64_t)info;
    register uint64_t x1 __asm__("x1");
    register uint64_t x2 __asm__("x2") = addr;
    __asm__ volatile("svc 0x6" : "+r"(x0), "=r"(x1) : "r"(x2) : "memory");
    return (uint32_t)x0;
}

static inline void svc_output_debug_string(const char *s, uint64_t len) {
    register uint64_t x0 __asm__("x0") = (uint64_t)s;
    register uint64_t x1 __asm__("x1") = len;
    __asm__ volatile("svc 0x27" : "+r"(x0), "+r"(x1) : : "memory");
}

static inline __attribute__((noreturn)) void svc_exit_process(void) {
    __asm__ volatile("svc 0x7" ::: "memory");
    __builtin_unreachable();
}

static inline uint64_t str_len(const char *s) {
    uint64_t n = 0;
    while (s[n]) n++;
    return n;
}
