// deko3d draws for the software rasteriser: an indexed quad whose vertices
// have different w (perspective-correct colours), a triangle tinted through
// push constants, and a clockwise triangle that back-face culling removes.
#include <deko3d.h>
#include <stdio.h>
#include <string.h>
#include <switch.h>

#define FB_W 1280
#define FB_H 720
#define NUM_FB 2

typedef struct {
    float pos[3]; // x, y, w
    uint8_t color[4];
} Vertex;

static const Vertex vertices[] = {
    // Quad (indexed), counter-clockwise.
    {{-0.9f, -0.6f, 1.0f}, {255, 0, 0, 255}},
    {{-0.1f, -0.6f, 3.0f}, {0, 255, 0, 255}},
    {{-0.1f, 0.6f, 1.0f}, {0, 0, 255, 255}},
    {{-0.9f, 0.6f, 3.0f}, {255, 255, 255, 255}},
    // Tinted triangle, counter-clockwise.
    {{0.1f, -0.6f, 1.0f}, {255, 255, 255, 255}},
    {{0.9f, -0.6f, 1.0f}, {255, 255, 255, 255}},
    {{0.5f, 0.2f, 1.0f}, {255, 255, 255, 255}},
    // Clockwise triangle: culled.
    {{0.1f, 0.9f, 1.0f}, {255, 255, 0, 255}},
    {{0.9f, 0.9f, 1.0f}, {255, 255, 0, 255}},
    {{0.5f, 0.3f, 1.0f}, {255, 255, 0, 255}},
};
static const uint16_t indices[] = {0, 1, 2, 0, 2, 3};

#define VTX_OFF 0
#define IDX_OFF 0x200
#define UBO_OFF 0x300
#define DATA_SIZE 0x1000
#define CODE_SIZE 0x10000

static uint32_t loadShader(DkMemBlock code, uint32_t offset, DkShader *shader, const char *path) {
    FILE *f = fopen(path, "rb");
    if (!f) {
        fprintf(stderr, "dekotri: cannot open %s\n", path);
        return offset;
    }
    fseek(f, 0, SEEK_END);
    uint32_t size = ftell(f);
    rewind(f);
    fread((uint8_t *)dkMemBlockGetCpuAddr(code) + offset, size, 1, f);
    fclose(f);
    DkShaderMaker maker;
    dkShaderMakerDefaults(&maker, code, offset);
    dkShaderInitialize(shader, &maker);
    return (offset + size + DK_SHADER_CODE_ALIGNMENT - 1) & ~(DK_SHADER_CODE_ALIGNMENT - 1);
}

int main(void) {
    consoleDebugInit(debugDevice_SVC);
    romfsInit();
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

    DkMemBlockMaker mm;
    dkMemBlockMakerDefaults(&mm, dev, NUM_FB * size);
    mm.flags = DkMemBlockFlags_GpuCached | DkMemBlockFlags_Image;
    DkMemBlock fbMem = dkMemBlockCreate(&mm);
    DkImage fbs[NUM_FB];
    DkImage const *fbArray[NUM_FB];
    for (int i = 0; i < NUM_FB; i++) {
        dkImageInitialize(&fbs[i], &layout, fbMem, i * size);
        fbArray[i] = &fbs[i];
    }
    DkSwapchainMaker sm;
    dkSwapchainMakerDefaults(&sm, dev, nwindowGetDefault(), fbArray, NUM_FB);
    DkSwapchain swapchain = dkSwapchainCreate(&sm);

    dkMemBlockMakerDefaults(&mm, dev, CODE_SIZE);
    mm.flags = DkMemBlockFlags_CpuUncached | DkMemBlockFlags_GpuCached | DkMemBlockFlags_Code;
    DkMemBlock codeMem = dkMemBlockCreate(&mm);
    DkShader vsh, fsh;
    uint32_t codeOff = loadShader(codeMem, 0, &vsh, "romfs:/shaders/tri_vsh.dksh");
    loadShader(codeMem, codeOff, &fsh, "romfs:/shaders/tint_fsh.dksh");

    dkMemBlockMakerDefaults(&mm, dev, DATA_SIZE);
    mm.flags = DkMemBlockFlags_CpuUncached | DkMemBlockFlags_GpuCached;
    DkMemBlock dataMem = dkMemBlockCreate(&mm);
    uint8_t *data = dkMemBlockGetCpuAddr(dataMem);
    memcpy(data + VTX_OFF, vertices, sizeof(vertices));
    memcpy(data + IDX_OFF, indices, sizeof(indices));
    DkGpuAddr gpu = dkMemBlockGetGpuAddr(dataMem);

    dkMemBlockMakerDefaults(&mm, dev, 0x10000);
    mm.flags = DkMemBlockFlags_CpuUncached | DkMemBlockFlags_GpuCached;
    DkMemBlock cmdMem = dkMemBlockCreate(&mm);
    DkCmdBufMaker cbm;
    dkCmdBufMakerDefaults(&cbm, dev);
    DkCmdBuf cmdbuf = dkCmdBufCreate(&cbm);
    dkCmdBufAddMemory(cmdbuf, cmdMem, 0, 0x10000);

    DkCmdList bind[NUM_FB];
    for (int i = 0; i < NUM_FB; i++) {
        DkImageView view;
        dkImageViewDefaults(&view, &fbs[i]);
        dkCmdBufBindRenderTarget(cmdbuf, &view, NULL);
        bind[i] = dkCmdBufFinishList(cmdbuf);
    }

    DkViewport viewport = {0.0f, 0.0f, (float)FB_W, (float)FB_H, 0.0f, 1.0f};
    DkScissor scissor = {0, 0, FB_W, FB_H};
    DkShader const *shaders[] = {&vsh, &fsh};
    DkRasterizerState rs;
    DkColorState cs;
    DkColorWriteState cws;
    dkRasterizerStateDefaults(&rs); // culls back faces, counter-clockwise front
    dkColorStateDefaults(&cs);
    dkColorWriteStateDefaults(&cws);
    DkVtxAttribState attribs[] = {
        {.bufferId = 0, .isFixed = 0, .offset = 0, .size = DkVtxAttribSize_3x32, .type = DkVtxAttribType_Float, .isBgra = 0},
        {.bufferId = 0, .isFixed = 0, .offset = 12, .size = DkVtxAttribSize_4x8, .type = DkVtxAttribType_Unorm, .isBgra = 0},
    };
    DkVtxBufferState buffers[] = {{sizeof(Vertex), 0}};
    const float white[4] = {1.0f, 1.0f, 1.0f, 1.0f};
    const float tint[4] = {0.5f, 1.0f, 0.25f, 1.0f};

    dkCmdBufSetViewports(cmdbuf, 0, &viewport, 1);
    dkCmdBufSetScissors(cmdbuf, 0, &scissor, 1);
    dkCmdBufClearColorFloat(cmdbuf, 0, DkColorMask_RGBA, 0.0f, 0.0f, 0.0f, 1.0f);
    dkCmdBufBindShaders(cmdbuf, DkStageFlag_GraphicsMask, shaders, 2);
    dkCmdBufBindRasterizerState(cmdbuf, &rs);
    dkCmdBufBindColorState(cmdbuf, &cs);
    dkCmdBufBindColorWriteState(cmdbuf, &cws);
    dkCmdBufBindVtxAttribState(cmdbuf, attribs, 2);
    dkCmdBufBindVtxBufferState(cmdbuf, buffers, 1);
    dkCmdBufBindVtxBuffer(cmdbuf, 0, gpu + VTX_OFF, sizeof(vertices));
    dkCmdBufBindIdxBuffer(cmdbuf, DkIdxFormat_Uint16, gpu + IDX_OFF);
    dkCmdBufBindUniformBuffer(cmdbuf, DkStage_Fragment, 0, gpu + UBO_OFF, 0x100);
    dkCmdBufPushConstants(cmdbuf, gpu + UBO_OFF, 0x100, 0, sizeof(white), white);
    dkCmdBufDrawIndexed(cmdbuf, DkPrimitive_Triangles, 6, 1, 0, 0, 0);
    dkCmdBufPushConstants(cmdbuf, gpu + UBO_OFF, 0x100, 0, sizeof(tint), tint);
    dkCmdBufDraw(cmdbuf, DkPrimitive_Triangles, 3, 1, 4, 0);
    dkCmdBufDraw(cmdbuf, DkPrimitive_Triangles, 3, 1, 7, 0);
    DkCmdList render = dkCmdBufFinishList(cmdbuf);

    DkQueueMaker qm;
    dkQueueMakerDefaults(&qm, dev);
    qm.flags = DkQueueFlags_Graphics;
    DkQueue queue = dkQueueCreate(&qm);

    int frames = 0;
    while (frames < 3 && appletMainLoop()) {
        int slot = dkQueueAcquireImage(queue, swapchain);
        dkQueueSubmitCommands(queue, bind[slot]);
        dkQueueSubmitCommands(queue, render);
        dkQueuePresentImage(queue, swapchain, slot);
        frames++;
    }
    dkQueueWaitIdle(queue);
    fprintf(stderr, "dekotri: presented %d frames\n", frames);

    dkQueueDestroy(queue);
    dkCmdBufDestroy(cmdbuf);
    dkMemBlockDestroy(cmdMem);
    dkMemBlockDestroy(dataMem);
    dkMemBlockDestroy(codeMem);
    dkSwapchainDestroy(swapchain);
    dkMemBlockDestroy(fbMem);
    dkDeviceDestroy(dev);
    romfsExit();
    return 0;
}
