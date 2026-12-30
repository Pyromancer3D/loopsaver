/* Minimal wrapper around the bundled FFmpeg libraries. Only the video stream
 * is ever read: every other stream, audio included, is discarded at the demuxer. */
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/avstring.h>
#include <libavutil/display.h>
#include <libavutil/opt.h>
#include <libswscale/swscale.h>
#include <math.h>
#include <string.h>

#define NS 1000000000LL
static const AVRational NSQ = {1, 1000000000};

typedef struct {
    char *path;
    AVFormatContext *fmt;
    AVCodecContext *cc;
    AVPacket *pkt;
    AVFrame *frame;
    struct SwsContext *sws;
    int sw, sh, sfmt, sspace, srange, dw, dh;
    int stream, draining, is_gif;
    int64_t start;    /* stream time base */
    int64_t dur_ns;   /* one full loop */
    int64_t frame_ns; /* nominal frame length */
} LsDec;

typedef struct {
    int width, height;          /* stored pixels */
    double aspect;              /* display aspect, before rotation */
    int rotation;               /* clockwise degrees needed for display */
    int64_t duration_ns;
    double fps;
    char codec[32];
} LsInfo;

static void close_input(LsDec *d) {
    avcodec_free_context(&d->cc);
    avformat_close_input(&d->fmt);
}

static int open_input(LsDec *d) {
    int r;
    const AVCodec *codec = NULL;
    d->draining = 0;
    if ((r = avformat_open_input(&d->fmt, d->path, NULL, NULL)) < 0) return r;
    if ((r = avformat_find_stream_info(d->fmt, NULL)) < 0) return r;
    if ((r = av_find_best_stream(d->fmt, AVMEDIA_TYPE_VIDEO, -1, -1, &codec, 0)) < 0) return r;
    d->stream = r;
    for (unsigned i = 0; i < d->fmt->nb_streams; i++)
        if ((int)i != d->stream) d->fmt->streams[i]->discard = AVDISCARD_ALL;
    if (!(d->cc = avcodec_alloc_context3(codec))) return AVERROR(ENOMEM);
    if ((r = avcodec_parameters_to_context(d->cc, d->fmt->streams[d->stream]->codecpar)) < 0) return r;
    d->cc->pkt_timebase = d->fmt->streams[d->stream]->time_base;
    d->cc->thread_count = 0;
    d->is_gif = codec->id == AV_CODEC_ID_GIF;
    return avcodec_open2(d->cc, codec, NULL);
}

/* Read every packet header to find the exact loop length. */
static int64_t scan_duration(LsDec *d) {
    AVStream *st = d->fmt->streams[d->stream];
    int64_t lo = INT64_MAX, hi = INT64_MIN;
    while (av_read_frame(d->fmt, d->pkt) >= 0) {
        if (d->pkt->stream_index == d->stream) {
            int64_t t = d->pkt->pts != AV_NOPTS_VALUE ? d->pkt->pts : d->pkt->dts;
            if (t != AV_NOPTS_VALUE) {
                int64_t len = d->pkt->duration > 0 ? d->pkt->duration
                                                   : av_rescale_q(d->frame_ns, NSQ, st->time_base);
                if (t < lo) lo = t;
                if (t + len > hi) hi = t + len;
            }
        }
        av_packet_unref(d->pkt);
    }
    if (hi <= lo) return 0;
    d->start = lo;
    return av_rescale_q(hi - lo, st->time_base, NSQ);
}

void ls_close(LsDec *d) {
    if (!d) return;
    close_input(d);
    sws_freeContext(d->sws);
    av_packet_free(&d->pkt);
    av_frame_free(&d->frame);
    av_free(d->path);
    av_free(d);
}

LsDec *ls_open(const char *path, char *err, int errlen) {
    av_log_set_level(AV_LOG_FATAL);
    LsDec *d = av_mallocz(sizeof *d);
    int r = AVERROR(ENOMEM);
    if (!d) return NULL;
    d->path = av_strdup(path);
    d->pkt = av_packet_alloc();
    d->frame = av_frame_alloc();
    if (!d->path || !d->pkt || !d->frame) goto fail;
    if ((r = open_input(d)) < 0) goto fail;

    AVStream *st = d->fmt->streams[d->stream];
    AVRational fr = av_guess_frame_rate(d->fmt, st, NULL);
    d->frame_ns = fr.num > 0 && fr.den > 0 ? av_rescale(NS, fr.den, fr.num) : NS / 25;
    d->start = st->start_time != AV_NOPTS_VALUE ? st->start_time : 0;

    int is_mov = strstr(d->fmt->iformat->name, "mp4") != NULL;
    int64_t size = d->fmt->pb ? avio_size(d->fmt->pb) : 0;
    if (is_mov && st->duration > 0) {
        d->dur_ns = av_rescale_q(st->duration, st->time_base, NSQ);
    } else {
        if (d->is_gif || d->fmt->duration <= 0 || size < (256LL << 20)) {
            d->dur_ns = scan_duration(d);
            close_input(d);
            if ((r = open_input(d)) < 0) goto fail;
        }
        if (d->dur_ns <= 0 && d->fmt->duration > 0)
            d->dur_ns = av_rescale(d->fmt->duration, NS, AV_TIME_BASE);
    }
    if (d->dur_ns <= 0) d->dur_ns = d->frame_ns;
    return d;
fail:
    av_strerror(r, err, errlen);
    ls_close(d);
    return NULL;
}

void ls_info(LsDec *d, LsInfo *o) {
    AVStream *st = d->fmt->streams[d->stream];
    AVRational sar = av_guess_sample_aspect_ratio(d->fmt, st, NULL);
    memset(o, 0, sizeof *o);
    o->width = d->cc->width;
    o->height = d->cc->height;
    o->aspect = (double)o->width / (o->height ? o->height : 1);
    if (sar.num > 0 && sar.den > 0) o->aspect *= av_q2d(sar);
    const AVPacketSideData *sd = av_packet_side_data_get(
        st->codecpar->coded_side_data, st->codecpar->nb_coded_side_data, AV_PKT_DATA_DISPLAYMATRIX);
    if (sd && sd->size >= 36) {
        double a = -av_display_rotation_get((const int32_t *)sd->data);
        if (!isnan(a)) o->rotation = (((int)lround(a / 90.0) % 4 + 4) % 4) * 90;
    }
    o->duration_ns = d->dur_ns;
    o->fps = (double)NS / d->frame_ns;
    av_strlcpy(o->codec, avcodec_get_name(d->cc->codec_id), sizeof o->codec);
}

/* 1 = frame ready, 0 = end of file, <0 = error */
int ls_next(LsDec *d, int64_t *pts_ns, int64_t *len_ns) {
    if (!d->cc || !d->fmt) return AVERROR(EIO); /* a reopen failed earlier */
    AVStream *st = d->fmt->streams[d->stream];
    for (;;) {
        av_frame_unref(d->frame);
        int r = avcodec_receive_frame(d->cc, d->frame);
        if (r == 0) {
            int64_t t = d->frame->best_effort_timestamp;
            if (t == AV_NOPTS_VALUE) t = d->start;
            *pts_ns = av_rescale_q(t - d->start, st->time_base, NSQ);
            *len_ns = d->frame->duration > 0 ? av_rescale_q(d->frame->duration, st->time_base, NSQ)
                                             : d->frame_ns;
            return 1;
        }
        if (r == AVERROR_EOF) return 0;
        if (r != AVERROR(EAGAIN)) return r;
        if (d->draining) return 0;
        r = av_read_frame(d->fmt, d->pkt);
        if (r < 0) {
            d->draining = 1;
            avcodec_send_packet(d->cc, NULL);
            continue;
        }
        if (d->pkt->stream_index == d->stream) avcodec_send_packet(d->cc, d->pkt);
        av_packet_unref(d->pkt);
    }
}

/* Go to the keyframe at or before pos_ns. */
int ls_seek(LsDec *d, int64_t pos_ns) {
    if (!d->is_gif && d->cc && d->fmt) {
        AVStream *st = d->fmt->streams[d->stream];
        int64_t ts = d->start + av_rescale_q(pos_ns, NSQ, st->time_base);
        if (av_seek_frame(d->fmt, d->stream, ts, AVSEEK_FLAG_BACKWARD) >= 0) {
            avcodec_flush_buffers(d->cc);
            d->draining = 0;
            return 0;
        }
    }
    close_input(d);
    return open_input(d);
}

static void no_free(void *o, uint8_t *p) { (void)o; (void)p; }

/* Convert the current frame to XRGB8888 at dw x dh. */
int ls_convert(LsDec *d, uint8_t *dst, int stride, int dw, int dh) {
    AVFrame *f = d->frame;
    int space = f->colorspace, r;
    int full = f->color_range == AVCOL_RANGE_JPEG;
    if (space == AVCOL_SPC_UNSPECIFIED) space = f->height >= 720 ? AVCOL_SPC_BT709 : AVCOL_SPC_SMPTE170M;
    if (!d->sws || d->sw != f->width || d->sh != f->height || d->sfmt != f->format ||
        d->sspace != space || d->srange != full || d->dw != dw || d->dh != dh) {
        sws_freeContext(d->sws);
        if (!(d->sws = sws_alloc_context())) return AVERROR(ENOMEM);
        av_opt_set_int(d->sws, "srcw", f->width, 0);
        av_opt_set_int(d->sws, "srch", f->height, 0);
        av_opt_set_int(d->sws, "src_format", f->format, 0);
        av_opt_set_int(d->sws, "dstw", dw, 0);
        av_opt_set_int(d->sws, "dsth", dh, 0);
        av_opt_set_int(d->sws, "dst_format", AV_PIX_FMT_BGR0, 0);
        av_opt_set_int(d->sws, "sws_flags", SWS_BILINEAR, 0);
        av_opt_set_int(d->sws, "threads", 0, 0);
        if ((r = sws_init_context(d->sws, NULL, NULL)) < 0) {
            sws_freeContext(d->sws);
            d->sws = NULL;
            return r;
        }
        sws_setColorspaceDetails(d->sws, sws_getCoefficients(space), full,
                                 sws_getCoefficients(SWS_CS_DEFAULT), 1, 0, 1 << 16, 1 << 16);
        d->sw = f->width; d->sh = f->height; d->sfmt = f->format;
        d->sspace = space; d->srange = full; d->dw = dw; d->dh = dh;
    }
    AVFrame *o = av_frame_alloc();
    if (!o) return AVERROR(ENOMEM);
    o->format = AV_PIX_FMT_BGR0;
    o->width = dw;
    o->height = dh;
    o->data[0] = dst;
    o->linesize[0] = stride;
    o->buf[0] = av_buffer_create(dst, (size_t)stride * dh, no_free, NULL, 0);
    r = o->buf[0] ? sws_scale_frame(d->sws, o, f) : AVERROR(ENOMEM);
    av_frame_free(&o);
    return r < 0 ? r : 0;
}
