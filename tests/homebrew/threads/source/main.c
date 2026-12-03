// Guest threads: contended mutex, condition-variable ping-pong, joins, sleep.
#include <stdint.h>
#include <stdio.h>
#include <switch.h>

static Mutex g_mutex;
static CondVar g_cv;
static int g_counter;
static int g_turn;

static void worker(void *arg) {
    (void)arg;
    for (int i = 0; i < 1000; i++) {
        mutexLock(&g_mutex);
        int v = g_counter;
        svcSleepThread(0); // yield inside the critical section to force contention
        g_counter = v + 1;
        mutexUnlock(&g_mutex);
    }
}

static void pong(void *arg) {
    (void)arg;
    for (int i = 0; i < 100; i++) {
        mutexLock(&g_mutex);
        while (g_turn != 1) condvarWait(&g_cv, &g_mutex);
        g_turn = 0;
        condvarWakeAll(&g_cv);
        mutexUnlock(&g_mutex);
    }
}

int main(void) {
    consoleDebugInit(debugDevice_SVC);
    mutexInit(&g_mutex);
    condvarInit(&g_cv);

    Thread t[4];
    for (int i = 0; i < 4; i++) {
        if (R_FAILED(threadCreate(&t[i], worker, (void *)(uintptr_t)i, NULL, 0x10000, 0x2C, -2))) {
            fprintf(stderr, "threads: create failed\n");
            return 1;
        }
        threadStart(&t[i]);
    }
    for (int i = 0; i < 4; i++) {
        threadWaitForExit(&t[i]);
        threadClose(&t[i]);
    }
    fprintf(stderr, "threads: counter=%d\n", g_counter);

    Thread p;
    threadCreate(&p, pong, NULL, NULL, 0x10000, 0x2C, -2);
    threadStart(&p);
    for (int i = 0; i < 100; i++) {
        mutexLock(&g_mutex);
        while (g_turn != 0) condvarWait(&g_cv, &g_mutex);
        g_turn = 1;
        condvarWakeAll(&g_cv);
        mutexUnlock(&g_mutex);
    }
    threadWaitForExit(&p);
    threadClose(&p);
    fprintf(stderr, "threads: ping-pong done, turn=%d\n", g_turn);

    u64 t0 = armGetSystemTick();
    svcSleepThread(20000000);
    u64 ns = armTicksToNs(armGetSystemTick() - t0);
    fprintf(stderr, "threads: sleep ok=%d\n", ns >= 19000000 && ns < 500000000);
    return 0;
}
