// Exercises the time, SD card and controller services through normal libnx
// and newlib APIs. Output goes to svcOutputDebugString via stderr.
#include <dirent.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <switch.h>

static int cmp_str(const void *a, const void *b) {
    return strcmp(*(const char *const *)a, *(const char *const *)b);
}

int main(void) {
    consoleDebugInit(debugDevice_SVC);

    // time: newlib time() and the libnx clock agree and look current.
    time_t now = time(NULL);
    struct tm *tm = gmtime(&now);
    u64 t = 0;
    Result rc = timeGetCurrentTime(TimeType_UserSystemClock, &t);
    long long diff = (long long)t - (long long)now;
    fprintf(stderr, "time: rc=%x recent=%d agree=%d\n", rc, tm->tm_year + 1900 >= 2024, diff >= -2 && diff <= 2);

    // fs: read a host-provided file, write one, stat and list a directory.
    FILE *f = fopen("sdmc:/swrc/in.txt", "r");
    char line[64] = {0};
    if (f) { fgets(line, sizeof line, f); fclose(f); }
    line[strcspn(line, "\n")] = 0;
    fprintf(stderr, "fs: read '%s'\n", f ? line : "(open failed)");

    f = fopen("sdmc:/swrc/out.txt", "w");
    if (f) { fputs("written by the guest\n", f); fclose(f); }
    struct stat st;
    int ok = stat("sdmc:/swrc/out.txt", &st) == 0;
    fprintf(stderr, "fs: wrote out.txt size=%ld\n", ok ? (long)st.st_size : -1L);

    mkdir("sdmc:/swrc/sub", 0777);
    FILE *tmp = fopen("sdmc:/swrc/tmp.bin", "wb");
    if (tmp) fclose(tmp);
    fprintf(stderr, "fs: remove tmp=%d\n", remove("sdmc:/swrc/tmp.bin"));

    char *names[16];
    int n = 0;
    DIR *d = opendir("sdmc:/swrc");
    if (d) {
        struct dirent *e;
        while ((e = readdir(d)) && n < 16) names[n++] = strdup(e->d_name);
        closedir(d);
    }
    qsort(names, n, sizeof names[0], cmp_str);
    fprintf(stderr, "fs: dir has %d:", n);
    for (int i = 0; i < n; i++) { fprintf(stderr, " %s", names[i]); free(names[i]); }
    fprintf(stderr, "\n");

    // hid: configure input and read the pad (nothing connected yet).
    padConfigureInput(1, HidNpadStyleSet_NpadStandard);
    PadState pad;
    padInitializeDefault(&pad);
    padUpdate(&pad);
    fprintf(stderr, "hid: buttons=%lx\n", (unsigned long)padGetButtonsDown(&pad));
    return 0;
}
