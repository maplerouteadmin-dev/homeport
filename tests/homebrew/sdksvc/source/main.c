// Services a retail title's SDK uses at startup, through libnx: accounts and
// the preselected user, network state (offline), parental controls, the
// shared font, battery, random numbers, the program's RomFS through
// OpenDataStorageByCurrentProcess, and save data. With the argument "fatal"
// it throws a fatal error instead.
#include <stdio.h>
#include <string.h>
#include <switch.h>

#define SAVE_PROGRAM_ID 0x0100000000534c01ULL

int main(int argc, char **argv) {
    consoleDebugInit(debugDevice_SVC);
    if (argc > 1 && strcmp(argv[1], "fatal") == 0) fatalThrow(MAKERESULT(162, 5));

    // Accounts: one user, preselected at launch.
    AccountUid uid = {0};
    s32 users = 0;
    AccountProfileBase base = {0};
    Result rc = accountInitialize(AccountServiceType_Application);
    if (R_SUCCEEDED(rc)) rc = accountGetUserCount(&users);
    Result pre = accountGetPreselectedUser(&uid);
    AccountProfile prof;
    if (R_SUCCEEDED(rc) && R_SUCCEEDED(accountGetProfile(&prof, uid))) {
        accountProfileGet(&prof, NULL, &base);
        accountProfileClose(&prof);
    }
    fprintf(stderr, "acc: %d user(s), preselected %s, nickname %s\n", (int)users,
            R_SUCCEEDED(pre) && accountUidIsValid(&uid) ? "yes" : "no", base.nickname);
    accountExit();

    // Network: no connection.
    NifmInternetConnectionType type;
    NifmInternetConnectionStatus status;
    u32 strength = 0;
    rc = nifmInitialize(NifmServiceType_User);
    if (R_SUCCEEDED(rc)) rc = nifmGetInternetConnectionStatus(&type, &strength, &status);
    fprintf(stderr, "nifm: %s\n", R_FAILED(rc) ? "offline" : "online");
    nifmExit();

    // Parental controls: unrestricted.
    bool restricted = true;
    if (R_SUCCEEDED(pctlInitialize())) pctlIsRestrictionEnabled(&restricted);
    fprintf(stderr, "pctl: restricted %d\n", restricted);
    pctlExit();

    // Shared font.
    PlFontData font = {0};
    rc = plInitialize(PlServiceType_User);
    if (R_SUCCEEDED(rc)) rc = plGetSharedFontByType(&font, PlSharedFontType_Standard);
    if (R_SUCCEEDED(rc) && font.size >= 2)
        fprintf(stderr, "pl: standard font %u bytes, starts %c%c\n", font.size, ((char *)font.address)[0],
                ((char *)font.address)[1]);
    else
        fprintf(stderr, "pl: no standard font (0x%x)\n", rc);
    plExit();

    // Battery and random numbers.
    u32 battery = 0;
    if (R_SUCCEEDED(psmInitialize())) psmGetBatteryChargePercentage(&battery);
    fprintf(stderr, "psm: battery %u%%\n", battery);
    psmExit();
    u8 random[32] = {0};
    int nonzero = 0;
    if (R_SUCCEEDED(csrngInitialize())) csrngGetRandomBytes(random, sizeof(random));
    for (size_t i = 0; i < sizeof(random); i++) nonzero |= random[i];
    fprintf(stderr, "csrng: %s\n", nonzero ? "random bytes" : "zeros");
    csrngExit();

    // The program's RomFS, as a retail title reads it.
    char line[64] = {0};
    FsStorage storage;
    rc = fsOpenDataStorageByCurrentProcess(&storage);
    if (R_SUCCEEDED(rc)) rc = romfsMountFromStorage(storage, 0, "data");
    FILE *f = R_SUCCEEDED(rc) ? fopen("data:/greeting.txt", "r") : NULL;
    if (f) {
        fgets(line, sizeof(line), f);
        fclose(f);
        romfsUnmount("data");
    }
    fprintf(stderr, "romfs: %s", f ? line : "unavailable\n");

    // Save data for the preselected user: write, commit, read back.
    memset(line, 0, sizeof(line));
    rc = fsdevMountSaveData("save", SAVE_PROGRAM_ID, uid);
    if (R_SUCCEEDED(rc)) {
        f = fopen("save:/progress.txt", "w");
        if (f) {
            fputs("chapter 2\n", f);
            fclose(f);
        }
        fsdevCommitDevice("save");
        f = fopen("save:/progress.txt", "r");
        if (f) {
            fgets(line, sizeof(line), f);
            fclose(f);
        }
        fsdevUnmountDevice("save");
    }
    fprintf(stderr, "save: %s", line[0] ? line : "unavailable\n");
    return 0;
}
