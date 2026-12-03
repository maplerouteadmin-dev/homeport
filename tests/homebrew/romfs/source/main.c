// Mounts the NRO's embedded RomFS and reads files and directories from it.
#include <dirent.h>
#include <stdio.h>
#include <string.h>
#include <switch.h>

int main(void) {
    consoleDebugInit(debugDevice_SVC);
    Result rc = romfsInit();
    fprintf(stderr, "romfs: init rc=%x\n", rc);
    if (R_FAILED(rc))
        return 1;

    char line[64] = {0};
    FILE *f = fopen("romfs:/hello.txt", "r");
    if (f) { fgets(line, sizeof line, f); fclose(f); }
    line[strcspn(line, "\n")] = 0;
    fprintf(stderr, "romfs: hello.txt='%s'\n", line);

    unsigned sum = 0;
    long size = 0;
    f = fopen("romfs:/data/numbers.bin", "rb");
    if (f) {
        int c;
        while ((c = fgetc(f)) != EOF) { sum += (unsigned)c; size++; }
        fclose(f);
    }
    fprintf(stderr, "romfs: numbers.bin size=%ld sum=%u\n", size, sum);

    DIR *d = opendir("romfs:/");
    fprintf(stderr, "romfs: root:");
    if (d) {
        struct dirent *e;
        while ((e = readdir(d))) fprintf(stderr, " %s", e->d_name);
        closedir(d);
    }
    fprintf(stderr, "\n");
    romfsExit();
    return 0;
}
