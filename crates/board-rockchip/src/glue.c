/* The few things that we need from the library `mpp`, with simple arguments. Written from its headers and its guide for developers.
 *
 * SPDX-License-Identifier: BSD-3-Clause
 * Copyright (c) 2026, The Gluur authors
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "mpp_buffer.h"
#include "mpp_err.h"
#include "mpp_frame.h"
#include "mpp_packet.h"
#include "rk_mpi.h"
#include "rk_mpi_cmd.h"
#include "rk_venc_cfg.h"
#include "rk_venc_cmd.h"
#include "rk_venc_rc.h"

#ifdef GLUUR_SIMULATED
int simulated_open(const char *path, int flags, ...);
#define open simulated_open
#endif

#define BUFFERS 4
/* Far longer than any picture needs. The driver gives up earlier. */
#define PATIENCE_MS 2000

struct gluur_mpp {
    MppCtx ctx;
    MppApi *api;
    MppEncCfg cfg;
    MppBufferGroup group;
    MppBuffer buffers[BUFFERS];
    MppPacket packet;
    int width, height, stride, format;
};

/* Mirrored in lib.rs. */
struct gluur_mpp_setup {
    int32_t width, height;
    /* Bytes from one line to the next. */
    int32_t stride;
    /* 0: NV12, 1: UYVY, 2: YUYV */
    int32_t format;
    int32_t size;
    int32_t fps, bits_per_second, group, level;
    int32_t range, primaries, curve, matrix;
};

/* The functions with which the library starts itself, in order. tools/mpp/build.sh put them there. */
extern void (*const gluur_mpp_first[])(void);
extern void (*const gluur_mpp_last[])(void);

/* The driver, opened at the start. */
static int service = -1;

/* The library opens files through this. Its threads must not exist before the role has given up its rights: these change only the thread that
 * gives them up. But the library opens the driver at the same time as it makes a thread. So the driver is opened before, and it gets that one. */
int gluur_mpp_file(const char *path, int flags, ...)
{
    mode_t mode = 0;

    if (flags & O_CREAT) {
        va_list all;
        va_start(all, flags);
        mode = va_arg(all, mode_t);
        va_end(all);
    }
    if (service < 0)
        return open(path, flags, mode);
    if (!strcmp(path, "/dev/mpp_service"))
        return fcntl(service, F_DUPFD_CLOEXEC, 3);
    errno = EACCES;
    return -1;
}

/* The other name in glibc. */
int gluur_mpp_file64(const char *path, int flags, ...) __attribute__((alias("gluur_mpp_file")));

static void start_library(void)
{
    static int done;
    if (done)
        return;
    done = 1;
    for (void (*const *f)(void) = gluur_mpp_first; f < gluur_mpp_last; f++)
        if (*f)
            (*f)();
}

static void drop_buffers(struct gluur_mpp *m)
{
    for (int i = 0; i < BUFFERS; i++) {
        if (m->buffers[i])
            mpp_buffer_put(m->buffers[i]);
        m->buffers[i] = NULL;
    }
    if (m->group)
        mpp_buffer_group_clear(m->group);
}

static void close_all(struct gluur_mpp *m)
{
    if (m->packet)
        mpp_packet_deinit(&m->packet);
    if (m->ctx)
        mpp_destroy(m->ctx);
    drop_buffers(m);
    if (m->group)
        mpp_buffer_group_put(m->group);
    if (m->cfg)
        mpp_enc_cfg_deinit(m->cfg);
    free(m);
}

void gluur_mpp_close(struct gluur_mpp *m)
{
    if (m)
        close_all(m);
}

/* Opens every device that is needed, and starts no thread. */
int gluur_mpp_open(struct gluur_mpp **out)
{
    struct gluur_mpp *m;
    MppBuffer trial = NULL;
    int ret;

    start_library();
    if ((ret = mpp_check_support_format(MPP_CTX_ENC, MPP_VIDEO_CodingAVC)))
        return ret;
    if (service < 0)
        service = open("/dev/mpp_service", O_RDWR | O_CLOEXEC);
    if (service < 0)
        return MPP_ERR_OPEN_FILE;
    m = calloc(1, sizeof(*m));
    if (!m)
        return MPP_ERR_NOMEM;
    /* Not in the cache of the processor: normally only devices touch these pictures. */
    if ((ret = mpp_buffer_group_get_internal(&m->group, MPP_BUFFER_TYPE_DMA_HEAP)) ||
        (ret = mpp_buffer_get(m->group, &trial, 4096))) {
        close_all(m);
        return ret;
    }
    mpp_buffer_put(trial);
    *out = m;
    return 0;
}

/* Makes the encoder, with a thread. */
static int make(struct gluur_mpp *m)
{
    MppPollType patience = PATIENCE_MS;
    int ret;

    if (m->ctx)
        return 0;
    if ((ret = mpp_create(&m->ctx, &m->api)) ||
        (ret = m->api->control(m->ctx, MPP_SET_INPUT_TIMEOUT, &patience)) ||
        (ret = m->api->control(m->ctx, MPP_SET_OUTPUT_TIMEOUT, &patience)) ||
        (ret = mpp_init(m->ctx, MPP_CTX_ENC, MPP_VIDEO_CodingAVC)) ||
        (ret = mpp_enc_cfg_init(&m->cfg)) ||
        (ret = m->api->control(m->ctx, MPP_ENC_GET_CFG, m->cfg))) {
        if (m->ctx)
            mpp_destroy(m->ctx);
        if (m->cfg)
            mpp_enc_cfg_deinit(m->cfg);
        m->ctx = NULL;
        m->cfg = NULL;
    }
    return ret;
}

void gluur_mpp_stop(struct gluur_mpp *m)
{
    if (m->packet)
        mpp_packet_deinit(&m->packet);
    if (m->ctx)
        m->api->reset(m->ctx);
    drop_buffers(m);
}

int gluur_mpp_start(struct gluur_mpp *m, const struct gluur_mpp_setup *s)
{
    static const int formats[] = {MPP_FMT_YUV420SP, MPP_FMT_YUV422_UYVY, MPP_FMT_YUV422_YUYV};
    MppEncHeaderMode headers = MPP_ENC_HEADER_MODE_EACH_IDR;
    /* Otherwise its version and settings are in the stream. */
    MppEncSeiMode notes = MPP_ENC_SEI_MODE_DISABLE;
    MppEncCfg c;
    int ret;

    if (s->format < 0 || s->format > 2)
        return MPP_ERR_VALUE;
    if ((ret = make(m)))
        return ret;
    c = m->cfg;
    m->width = s->width;
    m->height = s->height;
    m->stride = s->stride;
    m->format = formats[s->format];
    const struct { const char *name; int value; } all[] = {
        {"prep:width", s->width},
        {"prep:height", s->height},
        {"prep:hor_stride", s->stride},
        {"prep:ver_stride", s->height},
        {"prep:format", m->format},
        {"prep:range", s->range},
        {"prep:colorprim", s->primaries},
        {"prep:colortrc", s->curve},
        {"prep:colorspace", s->matrix},
        {"rc:mode", MPP_ENC_RC_MODE_VBR},
        {"rc:bps_target", s->bits_per_second},
        {"rc:bps_max", s->bits_per_second / 16 * 17},
        {"rc:bps_min", s->bits_per_second / 16},
        {"rc:fps_in_flex", 0},
        {"rc:fps_in_num", s->fps},
        {"rc:fps_in_denom", 1},
        {"rc:fps_out_flex", 0},
        {"rc:fps_out_num", s->fps},
        {"rc:fps_out_denom", 1},
        {"rc:gop", s->group},
        /* A picture that was asked for always comes. */
        {"rc:drop_mode", MPP_ENC_RC_DROP_FRM_DISABLED},
        {"rc:qp_init", 26},
        {"rc:qp_min", 10},
        {"rc:qp_max", 51},
        {"rc:qp_min_i", 10},
        {"rc:qp_max_i", 51},
        {"rc:qp_ip", 2},
        /* Main, like all our encoders. */
        {"h264:profile", 77},
        {"h264:level", s->level},
        {"h264:cabac_en", 1},
        {"h264:cabac_idc", 0},
        {"h264:trans8x8", 0},
    };
    for (size_t i = 0; i < sizeof(all) / sizeof(*all); i++)
        if ((ret = mpp_enc_cfg_set_s32(c, all[i].name, all[i].value)))
            return ret;
    if ((ret = m->api->control(m->ctx, MPP_ENC_SET_CFG, c)) ||
        (ret = m->api->control(m->ctx, MPP_ENC_SET_HEADER_MODE, &headers)) ||
        (ret = m->api->control(m->ctx, MPP_ENC_SET_SEI_CFG, &notes)) ||
        (ret = m->api->control(m->ctx, MPP_ENC_SET_IDR_FRAME, NULL)))
        return ret;
    drop_buffers(m);
    for (int i = 0; i < BUFFERS; i++)
        if ((ret = mpp_buffer_get(m->group, &m->buffers[i], s->size)))
            return ret;
    return 0;
}

int gluur_mpp_buffer(struct gluur_mpp *m, int i, void **memory, size_t *size, int *fd)
{
    if (i < 0 || i >= BUFFERS || !m->buffers[i])
        return MPP_ERR_VALUE;
    if (memory && !(*memory = mpp_buffer_get_ptr(m->buffers[i])))
        return MPP_ERR_NOMEM;
    *size = mpp_buffer_get_size(m->buffers[i]);
    *fd = mpp_buffer_get_fd(m->buffers[i]);
    return 0;
}

int gluur_mpp_complete(struct gluur_mpp *m)
{
    return m->api->control(m->ctx, MPP_ENC_SET_IDR_FRAME, NULL);
}

/* Encodes this buffer and waits for the result. It stays there until the next call. */
int gluur_mpp_encode(struct gluur_mpp *m, int i, const void **data, size_t *length)
{
    MppFrame frame = NULL;
    int ret;

    if (m->packet)
        mpp_packet_deinit(&m->packet);
    if (i < 0 || i >= BUFFERS || !m->buffers[i])
        return MPP_ERR_VALUE;
    if ((ret = mpp_frame_init(&frame)))
        return ret;
    mpp_frame_set_width(frame, m->width);
    mpp_frame_set_height(frame, m->height);
    mpp_frame_set_hor_stride(frame, m->stride);
    mpp_frame_set_ver_stride(frame, m->height);
    mpp_frame_set_fmt(frame, m->format);
    mpp_frame_set_buffer(frame, m->buffers[i]);
    /* Returns when the picture was read and encoded. After an error the library may still have it, so then it is not freed. */
    if ((ret = m->api->encode_put_frame(m->ctx, frame)))
        return ret;
    mpp_frame_deinit(&frame);
    if ((ret = m->api->encode_get_packet(m->ctx, &m->packet)))
        return ret;
    if (!m->packet)
        return MPP_ERR_TIMEOUT;
    *data = mpp_packet_get_pos(m->packet);
    *length = mpp_packet_get_length(m->packet);
    return 0;
}
