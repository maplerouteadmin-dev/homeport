// Polls player 1's pad until a button is held, then reports buttons and sticks.
#include <stdio.h>
#include <switch.h>

int main(void) {
    consoleDebugInit(debugDevice_SVC);
    padConfigureInput(1, HidNpadStyleSet_NpadStandard);
    PadState pad;
    padInitializeDefault(&pad);
    for (int i = 0; i < 120; i++) {
        padUpdate(&pad);
        u64 b = padGetButtons(&pad);
        if (b) {
            HidAnalogStickState l = padGetStickPos(&pad, 0);
            fprintf(stderr, "input: connected=%d buttons=%lx stick=%d,%d\n",
                    padIsConnected(&pad), (unsigned long)b, l.x, l.y);
            return 0;
        }
        svcSleepThread(16000000);
    }
    fprintf(stderr, "input: no input (connected=%d)\n", padIsConnected(&pad));
    return 0;
}
