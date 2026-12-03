// Interactive demo: shows held buttons and stick positions. Press + to exit.
#include <stdio.h>
#include <switch.h>

static const char *names[] = {"A", "B", "X", "Y", "LS", "RS", "L", "R", "ZL", "ZR", "+", "-",
                              "Left", "Up", "Right", "Down"};

int main(void) {
    consoleInit(NULL);
    padConfigureInput(1, HidNpadStyleSet_NpadStandard);
    PadState pad;
    padInitializeDefault(&pad);
    printf("swrc controller demo - press + (Enter) to exit\n\n");
    printf("Keyboard: arrows = D-pad, L/K/I/J = A/B/X/Y, Q/E = L/R, Z/C = ZL/ZR,\n");
    printf("          WASD = left stick, numpad 8456 = right stick\n");
    while (appletMainLoop()) {
        padUpdate(&pad);
        u64 held = padGetButtons(&pad);
        if (padGetButtonsDown(&pad) & HidNpadButton_Plus)
            break;
        HidAnalogStickState l = padGetStickPos(&pad, 0), r = padGetStickPos(&pad, 1);
        printf("\x1b[6;1H\x1b[2K%s  held:", padIsConnected(&pad) ? "connected" : "no controller");
        for (int i = 0; i < 16; i++)
            if (held & (1UL << i))
                printf(" %s", names[i]);
        printf("\x1b[7;1H\x1b[2Kleft stick %6d,%6d   right stick %6d,%6d", l.x, l.y, r.x, r.y);
        consoleUpdate(NULL);
    }
    consoleExit(NULL);
    return 0;
}
