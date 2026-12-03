// Plays 0.3 s of a 440 Hz sine through audout in three buffers.
#include <malloc.h>
#include <math.h>
#include <stdio.h>
#include <string.h>
#include <switch.h>

#define FRAMES 4800 // 0.1 s at 48 kHz

int main(void) {
    consoleDebugInit(debugDevice_SVC);
    Result rc = audoutInitialize();
    if (R_SUCCEEDED(rc))
        rc = audoutStartAudioOut();
    if (R_FAILED(rc)) {
        fprintf(stderr, "audio: init failed %x\n", rc);
        return 1;
    }
    const size_t size = (FRAMES * 2 * sizeof(s16) + 0xfff) & ~0xfff;
    AudioOutBuffer bufs[3];
    for (int b = 0; b < 3; b++) {
        s16 *data = memalign(0x1000, size);
        for (int i = 0; i < FRAMES; i++) {
            int n = b * FRAMES + i;
            s16 v = (s16)(10000.0 * sin(2.0 * M_PI * 440.0 * n / 48000.0));
            data[i * 2] = v;
            data[i * 2 + 1] = v;
        }
        memset(&bufs[b], 0, sizeof bufs[b]);
        bufs[b].buffer = data;
        bufs[b].buffer_size = size;
        bufs[b].data_size = FRAMES * 2 * sizeof(s16);
        audoutAppendAudioOutBuffer(&bufs[b]);
    }
    int released = 0, in_order = 1;
    while (released < 3) {
        AudioOutBuffer *done = NULL;
        u32 count = 0;
        if (R_FAILED(audoutWaitPlayFinish(&done, &count, 2000000000ULL)))
            break;
        if (count) {
            if (done != &bufs[released]) in_order = 0;
            released++;
        }
    }
    u64 played = 0;
    audoutGetAudioOutPlayedSampleCount(&played);
    fprintf(stderr, "audio: rate=%u channels=%u released=%d in_order=%d played=%lu\n",
            audoutGetSampleRate(), audoutGetChannelCount(), released, in_order, (unsigned long)played);
    audoutStopAudioOut();
    audoutExit();
    return 0;
}
