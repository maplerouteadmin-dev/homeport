/* A small C face over libvpx's decoder, so Rust needs no struct layouts. */
#include <stdlib.h>
#include "vpx/vp8dx.h"
#include "vpx/vpx_decoder.h"

typedef struct SwrcVpxFrame {
    unsigned width, height;
    const unsigned char *planes[3];
    int strides[3];
} SwrcVpxFrame;

typedef struct SwrcVpx {
    vpx_codec_ctx_t ctx;
    vpx_codec_iter_t iter;
} SwrcVpx;

SwrcVpx *swrc_vpx_open(int vp9, unsigned threads) {
    SwrcVpx *d = (SwrcVpx *)calloc(1, sizeof *d);
    vpx_codec_dec_cfg_t cfg;
    if (!d) return NULL;
    cfg.threads = threads;
    cfg.w = 0;
    cfg.h = 0;
    if (vpx_codec_dec_init(&d->ctx, vp9 ? vpx_codec_vp9_dx() : vpx_codec_vp8_dx(), &cfg, 0) != VPX_CODEC_OK) {
        free(d);
        return NULL;
    }
    return d;
}

/* 0 when the data decoded; its pictures are then read with swrc_vpx_frame. */
int swrc_vpx_decode(SwrcVpx *d, const unsigned char *data, size_t size) {
    d->iter = NULL;
    return (int)vpx_codec_decode(&d->ctx, data, (unsigned)size, NULL, 0);
}

/* The next decoded 8-bit 4:2:0 picture: 1 when there was one. */
int swrc_vpx_frame(SwrcVpx *d, SwrcVpxFrame *out) {
    vpx_image_t *img;
    while ((img = vpx_codec_get_frame(&d->ctx, &d->iter)) != NULL) {
        int i;
        if (img->fmt != VPX_IMG_FMT_I420) continue;
        out->width = img->d_w;
        out->height = img->d_h;
        for (i = 0; i < 3; i++) {
            out->planes[i] = img->planes[i];
            out->strides[i] = img->stride[i];
        }
        return 1;
    }
    return 0;
}

const char *swrc_vpx_error(SwrcVpx *d) { return vpx_codec_error(&d->ctx); }
const char *swrc_vpx_version(void) { return vpx_codec_version_str(); }

void swrc_vpx_close(SwrcVpx *d) {
    if (!d) return;
    vpx_codec_destroy(&d->ctx);
    free(d);
}
