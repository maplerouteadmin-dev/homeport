// The "SDK" module: functions and data the main module imports, a table of
// function pointers (relative relocations), module-local state and a
// callback into the caller's module.
#include "svc.h"

void __module_entry(void) {}

int sdk_magic = 0x5d5;

void sdk_log(const char *s) { svc_output_debug_string(s, str_len(s)); }

void sdk_log_num(const char *prefix, long v) {
    char buf[64];
    uint64_t n = 0;
    while (prefix[n] && n < 40) buf[n] = prefix[n], n++;
    char digits[20];
    int d = 0;
    int neg = v < 0;
    unsigned long u = neg ? -(unsigned long)v : (unsigned long)v;
    do digits[d++] = (char)('0' + u % 10), u /= 10;
    while (u);
    if (neg) buf[n++] = '-';
    while (d) buf[n++] = digits[--d];
    svc_output_debug_string(buf, n);
}

static int twice(int x) { return 2 * x; }
static int square(int x) { return x * x; }
static int (*const ops[])(int) = {twice, square};

int sdk_apply(int op, int v) { return ops[op](v); }

int sdk_call(int (*fn)(int), int v) { return fn(v) + 1; }

static int counter;
int sdk_next(void) { return ++counter; }
