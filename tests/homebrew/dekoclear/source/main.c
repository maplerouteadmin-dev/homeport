// deko3d without shaders: a two-image swapchain whose images are cleared to a
// fixed colour by GPU command lists, presented for three frames.
#include <deko3d.h>
#include <stdio.h>
#include <switch.h>

#define FB_W 1280
#define FB_H 720
#define NUM_FB 2

int main(void) {
    consoleDebugInit(debugDevice_SVC);
    DkDeviceMaker devMaker;
    dkDeviceMakerDefaults(&devMaker);
    DkDevice dev = dkDeviceCreate(&devMaker);

    DkImageLayoutMaker lm;
    dkImageLayoutMakerDefaults(&lm, dev);
    lm.flags = DkImageFlags_UsageRender | DkImageFlags_UsagePresent | DkImageFlags_HwCompression;
    lm.format = DkImageFormat_RGBA8_Unorm;
    lm.dimensions[0] = FB_W;
    lm.dimensions[1] = FB_H;
    DkImageLayout layout;
    dkImageLayoutInitialize(&layout, &lm);
    uint32_t align = dkImageLayoutGetAlignment(&layout);
    uint32_t size = (dkImageLayoutGetSize(&layout) + align - 1) & ~(align - 1);

    DkMemBlockMaker fm;
    dkMemBlockMakerDefaults(&fm, dev, NUM_FB * size);
    fm.flags = DkMemBlockFlags_GpuCached | DkMemBlockFlags_Image;
    DkMemBlock fbMem = dkMemBlockCreate(&fm);
    DkImage fbs[NUM_FB];
    DkImage const *fbArray[NUM_FB];
    for (int i = 0; i < NUM_FB; i++) {
        dkImageInitialize(&fbs[i], &layout, fbMem, i * size);
        fbArray[i] = &fbs[i];
    }
    DkSwapchainMaker sm;
    dkSwapchainMakerDefaults(&sm, dev, nwindowGetDefault(), fbArray, NUM_FB);
    DkSwapchain swapchain = dkSwapchainCreate(&sm);

    DkMemBlockMaker cm;
    dkMemBlockMakerDefaults(&cm, dev, 0x10000);
    cm.flags = DkMemBlockFlags_CpuUncached | DkMemBlockFlags_GpuCached;
    DkMemBlock cmdMem = dkMemBlockCreate(&cm);
    DkCmdBufMaker cbm;
    dkCmdBufMakerDefaults(&cbm, dev);
    DkCmdBuf cmdbuf = dkCmdBufCreate(&cbm);
    dkCmdBufAddMemory(cmdbuf, cmdMem, 0, 0x10000);

    DkCmdList lists[NUM_FB];
    for (int i = 0; i < NUM_FB; i++) {
        DkImageView view;
        dkImageViewDefaults(&view, &fbs[i]);
        dkCmdBufBindRenderTarget(cmdbuf, &view, NULL);
        dkCmdBufClearColorFloat(cmdbuf, 0, DkColorMask_RGBA, 0.75f, 0.25f, 0.5f, 1.0f);
        lists[i] = dkCmdBufFinishList(cmdbuf);
    }

    DkQueueMaker qm;
    dkQueueMakerDefaults(&qm, dev);
    qm.flags = DkQueueFlags_Graphics;
    DkQueue queue = dkQueueCreate(&qm);

    int frames = 0;
    while (frames < 3 && appletMainLoop()) {
        int slot = dkQueueAcquireImage(queue, swapchain);
        dkQueueSubmitCommands(queue, lists[slot]);
        dkQueuePresentImage(queue, swapchain, slot);
        frames++;
    }
    dkQueueWaitIdle(queue);
    fprintf(stderr, "dekoclear: presented %d frames\n", frames);

    dkQueueDestroy(queue);
    dkCmdBufDestroy(cmdbuf);
    dkMemBlockDestroy(cmdMem);
    dkSwapchainDestroy(swapchain);
    dkMemBlockDestroy(fbMem);
    dkDeviceDestroy(dev);
    return 0;
}
