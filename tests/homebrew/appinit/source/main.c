// Standard libnx program (default __appInit) that reports through stderr
// routed to svcOutputDebugString. Shows which services real homebrew needs.
#include <stdio.h>
#include <switch.h>

int main(int argc, char **argv) {
    (void)argc; (void)argv;
    consoleDebugInit(debugDevice_SVC);
    fprintf(stderr, "appinit: services initialised\n");
    u64 tick = armGetSystemTick();
    fprintf(stderr, "appinit: tick=%lu hos=%u.%u.%u\n", (unsigned long)tick,
            HOSVER_MAJOR(hosversionGet()), HOSVER_MINOR(hosversionGet()), HOSVER_MICRO(hosversionGet()));
    return 7;
}
