// Draws a frame where every pixel encodes its coordinates, through the libnx
// framebuffer (linear shadow buffer swizzled to block-linear by libnx).
#include <switch.h>

static u32 pattern(u32 x, u32 y) {
    return RGBA8(x & 0xFF, y & 0xFF, ((x >> 8) & 0xF) | (((y >> 8) & 0xF) << 4), 0xFF);
}

int main(void) {
    Framebuffer fb;
    if (R_FAILED(framebufferCreate(&fb, nwindowGetDefault(), 1280, 720, PIXEL_FORMAT_RGBA_8888, 2)))
        return 1;
    framebufferMakeLinear(&fb);
    for (int frame = 0; frame < 2; frame++) {
        u32 stride;
        u32 *px = (u32 *)framebufferBegin(&fb, &stride);
        for (u32 y = 0; y < 720; y++)
            for (u32 x = 0; x < 1280; x++)
                px[y * stride / 4 + x] = pattern(x, y);
        framebufferEnd(&fb);
    }
    framebufferClose(&fb);
    return 0;
}
