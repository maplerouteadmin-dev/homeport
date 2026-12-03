// The classic libnx console app. Pass --loop to keep running until the window
// is closed; otherwise it renders a few frames and exits.
#include <stdio.h>
#include <string.h>
#include <switch.h>

int main(int argc, char **argv) {
    consoleInit(NULL);
    printf("Hello, Switch!\n\n");
    printf("\x1b[32mThis libnx console app was statically recompiled\x1b[0m\n");
    printf("and is running natively on the swrc runtime.\n");
    bool loop = argc > 1 && strcmp(argv[1], "--loop") == 0;
    int frames = 0;
    while (appletMainLoop()) {
        consoleUpdate(NULL);
        if (!loop && ++frames >= 3)
            break;
    }
    consoleExit(NULL);
    return 0;
}
