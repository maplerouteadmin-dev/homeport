// Minimal libnx program for the swrc runtime: no default services, output via
// svcOutputDebugString, exercises newlib startup, the heap and formatting.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <switch.h>

// Skip libnx's default service initialisation (sm, applet, hid, fs, ...).
void __appInit(void) {}
void __appExit(void) {}

static void say(const char *s) { svcOutputDebugString(s, strlen(s)); }

int main(int argc, char **argv) {
    char buf[128];
    say("hello from libnx");
    snprintf(buf, sizeof buf, "argc=%d argv0=%s", argc, argc > 0 ? argv[0] : "(none)");
    say(buf);

    unsigned sum = 0;
    for (int i = 0; i < 64; i++) {
        unsigned *p = malloc(1024 * (i + 1));
        if (!p) { say("malloc failed"); return 1; }
        p[i] = (unsigned)i * 3u;
        sum += p[i];
        free(p);
    }
    snprintf(buf, sizeof buf, "heap ok, sum=%u, pi~%.3f", sum, 355.0 / 113.0);
    say(buf);
    return 42;
}
