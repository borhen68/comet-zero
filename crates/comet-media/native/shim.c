/* A small, flat interface to FFmpeg, so that Rust never has to know the layout
 * of its structures. Times are in microseconds from the start of the media. */

#include <libavcodec/avcodec.h>
#include <libavfilter/avfilter.h>
#include <libavfilter/buffersink.h>
#include <libavfilter/buffersrc.h>
#include <libavformat/avformat.h>
#include <libavutil/channel_layout.h>
#include <libavutil/display.h>
#include <libavutil/opt.h>
#include <libavutil/pixdesc.h>
#include <libswscale/swscale.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

/* What every function here answers with. Errors are negative. */
enum { CM_OK = 0, CM_AGAIN = 1, CM_END = 2 };
enum { CM_ERROR = -1, CM_INTERRUPTED = -2 };

#define CM_NO_TIME INT64_MIN
#define IO_BUFFER (64 * 1024)

typedef int (*cm_read_fn)(void *reader, uint8_t *into, int size);
typedef int64_t (*cm_seek_fn)(void *reader, int64_t to, int from_end);

typedef struct {
    AVFormatContext *format;
    AVIOContext *io;
    void *reader;
    cm_read_fn read;
    cm_seek_fn seek;
    int64_t start;
    int piece;
} CmInput;

typedef struct {
    int stream;
    int size;
    int64_t pts;
    int64_t dts;
    int64_t duration;
    int key;
    AVPacket *packet;
} CmPacket;

static int io_read(void *opaque, uint8_t *into, int size) {
    CmInput *in = opaque;
    int n = in->read(in->reader, into, size);
    if (n > 0) return n;
    if (n == 0) return AVERROR_EOF;
    return n == CM_INTERRUPTED ? AVERROR_EXIT : AVERROR(EIO);
}

static int64_t io_seek(void *opaque, int64_t offset, int whence) {
    CmInput *in = opaque;
    int64_t size;
    whence &= ~AVSEEK_FORCE;
    switch (whence) {
    case AVSEEK_SIZE:
        size = in->seek(in->reader, 0, 2);
        return size < 0 ? AVERROR(ENOSYS) : size;
    case SEEK_SET:
        return in->seek(in->reader, offset, 0);
    case SEEK_CUR:
        return in->seek(in->reader, offset, 1);
    case SEEK_END:
        size = in->seek(in->reader, 0, 2);
        return size < 0 ? AVERROR(EIO) : in->seek(in->reader, size + offset, 0);
    default:
        return AVERROR(EINVAL);
    }
}

void cm_quiet(void) { av_log_set_level(AV_LOG_FATAL); }

void cm_input_free(CmInput *in) {
    if (!in) return;
    avformat_close_input(&in->format);
    if (in->io) {
        av_freep(&in->io->buffer);
        avio_context_free(&in->io);
    }
    av_free(in);
}

/* A piece of a stream keeps the times that are written in it, and says enough
 * about itself in its header. */
CmInput *cm_input_open(void *reader, cm_read_fn read, cm_seek_fn seek, int piece) {
    CmInput *in = av_mallocz(sizeof(*in));
    uint8_t *buffer = av_malloc(IO_BUFFER);
    if (!in || !buffer) goto fail;
    in->reader = reader;
    in->read = read;
    in->seek = seek;
    in->piece = piece;
    in->io = avio_alloc_context(buffer, IO_BUFFER, 0, in, io_read, NULL, io_seek);
    if (!in->io) goto fail;
    buffer = NULL;
    in->format = avformat_alloc_context();
    if (!in->format) goto fail;
    in->format->pb = in->io;
    in->format->flags |= AVFMT_FLAG_CUSTOM_IO;
    if (!piece) in->format->flags |= AVFMT_FLAG_GENPTS;
    /* Enough to tell what is inside without making a page wait for it. */
    in->format->probesize = 2 * 1024 * 1024;
    in->format->max_analyze_duration = 2 * AV_TIME_BASE;
    /* This frees the format context when it fails. */
    if (avformat_open_input(&in->format, NULL, NULL, NULL) < 0) goto fail;
    if (piece) return in;
    if (avformat_find_stream_info(in->format, NULL) < 0) goto fail;
    in->start = in->format->start_time == AV_NOPTS_VALUE ? 0 : in->format->start_time;
    return in;
fail:
    av_free(buffer);
    cm_input_free(in);
    return NULL;
}

int64_t cm_input_duration(const CmInput *in) {
    return in->format->duration == AV_NOPTS_VALUE || in->format->duration <= 0
               ? CM_NO_TIME
               : in->format->duration;
}

const char *cm_input_format(const CmInput *in) { return in->format->iformat->name; }

const char *cm_input_title(const CmInput *in) {
    const AVDictionaryEntry *entry = av_dict_get(in->format->metadata, "title", NULL, 0);
    return entry ? entry->value : NULL;
}

/* The stream to play, or -1. A cover picture is not a video. */
int cm_input_stream(const CmInput *in, int video) {
    enum AVMediaType type = video ? AVMEDIA_TYPE_VIDEO : AVMEDIA_TYPE_AUDIO;
    int best = av_find_best_stream(in->format, type, -1, -1, NULL, 0);
    if (best >= 0 && !(in->format->streams[best]->disposition & AV_DISPOSITION_ATTACHED_PIC))
        return best;
    for (unsigned i = 0; i < in->format->nb_streams; i++) {
        const AVStream *stream = in->format->streams[i];
        if (stream->codecpar->codec_type == type &&
            !(stream->disposition & AV_DISPOSITION_ATTACHED_PIC))
            return (int)i;
    }
    return -1;
}

const char *cm_input_codec(const CmInput *in, int stream) {
    return avcodec_get_name(in->format->streams[stream]->codecpar->codec_id);
}

static int64_t to_us(int64_t time, AVRational base, int64_t start) {
    if (time == AV_NOPTS_VALUE) return CM_NO_TIME;
    return av_rescale_q(time, base, AV_TIME_BASE_Q) - start;
}

int cm_input_read(CmInput *in, CmPacket *out) {
    AVPacket *packet = av_packet_alloc();
    if (!packet) return CM_ERROR;
    int error = av_read_frame(in->format, packet);
    if (error < 0) {
        av_packet_free(&packet);
        if (error == AVERROR_EOF) return CM_END;
        return error == AVERROR_EXIT ? CM_INTERRUPTED : CM_ERROR;
    }
    /* This says "leave out the start of the file", but every piece looks like one. */
    if (in->piece)
        av_packet_side_data_remove(packet->side_data, &packet->side_data_elems,
                                   AV_PKT_DATA_SKIP_SAMPLES);
    AVRational base = in->format->streams[packet->stream_index]->time_base;
    out->stream = packet->stream_index;
    out->size = packet->size;
    out->pts = to_us(packet->pts == AV_NOPTS_VALUE ? packet->dts : packet->pts, base, in->start);
    out->dts = to_us(packet->dts == AV_NOPTS_VALUE ? packet->pts : packet->dts, base, in->start);
    out->duration = av_rescale_q(packet->duration, base, AV_TIME_BASE_Q);
    out->key = (packet->flags & AV_PKT_FLAG_KEY) != 0;
    out->packet = packet;
    return CM_OK;
}

void cm_packet_free(AVPacket *packet) { av_packet_free(&packet); }

/* Another owner of the same bytes. */
AVPacket *cm_packet_share(const AVPacket *packet) { return av_packet_clone(packet); }

/* Moves a packet that came from `in` to another time. */
void cm_packet_move(const CmInput *in, AVPacket *packet, int64_t by) {
    AVRational base = in->format->streams[packet->stream_index]->time_base;
    int64_t ticks = av_rescale_q(by, AV_TIME_BASE_Q, base);
    if (packet->pts != AV_NOPTS_VALUE) packet->pts += ticks;
    if (packet->dts != AV_NOPTS_VALUE) packet->dts += ticks;
}

int cm_input_seek(CmInput *in, int64_t to) {
    /* An interrupted read leaves these set, and then nothing is ever read again. */
    in->io->error = 0;
    in->io->eof_reached = 0;
    int64_t time = to + in->start;
    int error = avformat_seek_file(in->format, -1, INT64_MIN, time, time, 0);
    if (error < 0) error = av_seek_frame(in->format, -1, time, AVSEEK_FLAG_BACKWARD);
    if (error < 0) error = av_seek_frame(in->format, -1, time, AVSEEK_FLAG_ANY);
    if (error == AVERROR_EXIT) return CM_INTERRUPTED;
    return error < 0 ? CM_ERROR : CM_OK;
}

static AVCodecContext *open_decoder(const CmInput *in, int index, int threads) {
    const AVStream *stream = in->format->streams[index];
    const AVCodec *codec = avcodec_find_decoder(stream->codecpar->codec_id);
    if (!codec) return NULL;
    AVCodecContext *context = avcodec_alloc_context3(codec);
    if (!context) return NULL;
    context->thread_count = threads;
    if (avcodec_parameters_to_context(context, stream->codecpar) < 0) goto fail;
    context->pkt_timebase = stream->time_base;
    if (avcodec_open2(context, codec, NULL) < 0) goto fail;
    return context;
fail:
    avcodec_free_context(&context);
    return NULL;
}

static int decoder_send(AVCodecContext *codec, const AVPacket *packet) {
    int error = avcodec_send_packet(codec, packet);
    if (error == AVERROR(EAGAIN)) return CM_AGAIN;
    /* A damaged packet costs a frame, not the rest of the video. */
    return error == AVERROR(ENOMEM) ? CM_ERROR : CM_OK;
}

/* Video ------------------------------------------------------------------ */

typedef struct {
    AVCodecContext *codec;
    AVFrame *frame;
    struct SwsContext *scaler;
    AVRational base;
    AVRational aspect;
    int64_t start;
    int turns;
    int from[4];
} CmVideo;

void cm_video_free(CmVideo *v) {
    if (!v) return;
    avcodec_free_context(&v->codec);
    av_frame_free(&v->frame);
    sws_freeContext(v->scaler);
    av_free(v);
}

CmVideo *cm_video_new(const CmInput *in, int index, int threads) {
    const AVStream *stream = in->format->streams[index];
    CmVideo *v = av_mallocz(sizeof(*v));
    if (!v) return NULL;
    v->codec = open_decoder(in, index, threads);
    v->frame = av_frame_alloc();
    if (!v->codec || !v->frame) {
        cm_video_free(v);
        return NULL;
    }
    v->base = stream->time_base;
    v->start = in->start;
    v->aspect = stream->sample_aspect_ratio.num ? stream->sample_aspect_ratio
                                                : stream->codecpar->sample_aspect_ratio;
    const AVPacketSideData *matrix =
        av_packet_side_data_get(stream->codecpar->coded_side_data,
                                stream->codecpar->nb_coded_side_data, AV_PKT_DATA_DISPLAYMATRIX);
    if (matrix && matrix->size >= 9 * sizeof(int32_t)) {
        double angle = av_display_rotation_get((const int32_t *)matrix->data);
        if (!isnan(angle)) v->turns = ((int)lround(-angle / 90.0) % 4 + 4) % 4;
    }
    return v;
}

/* The size of the upright picture, as far as the file tells before decoding. */
void cm_video_size(const CmVideo *v, int *width, int *height) {
    int64_t wide = v->codec->width;
    if (v->aspect.num > 0 && v->aspect.den > 0)
        wide = av_rescale(wide, v->aspect.num, v->aspect.den);
    *width = v->turns % 2 ? v->codec->height : (int)wide;
    *height = v->turns % 2 ? (int)wide : v->codec->height;
}

/* How many quarter turns clockwise the picture still needs. */
int cm_video_turns(const CmVideo *v) { return v->turns; }

int cm_video_send(CmVideo *v, const AVPacket *packet) { return decoder_send(v->codec, packet); }

void cm_video_flush(CmVideo *v) { avcodec_flush_buffers(v->codec); }

static void shown_size(const CmVideo *v, int *width, int *height) {
    *width = v->frame->width;
    *height = v->frame->height;
    if (v->aspect.num > 0 && v->aspect.den > 0 && v->aspect.num != v->aspect.den) {
        int64_t wide = av_rescale(v->frame->width, v->aspect.num, v->aspect.den);
        if (wide > 0 && wide <= 16384) *width = (int)wide;
    }
}

int cm_video_receive(CmVideo *v, int64_t *pts, int64_t *duration, int *width, int *height) {
    int error = avcodec_receive_frame(v->codec, v->frame);
    if (error == AVERROR(EAGAIN)) return CM_AGAIN;
    if (error == AVERROR_EOF) return CM_END;
    if (error < 0) return CM_ERROR;
    *pts = to_us(v->frame->best_effort_timestamp, v->base, v->start);
    *duration = av_rescale_q(v->frame->duration, v->base, AV_TIME_BASE_Q);
    shown_size(v, width, height);
    return CM_OK;
}

/* Writes the frame that was received last, as BGRA without gaps between rows. */
int cm_video_picture(CmVideo *v, uint8_t *into, size_t size) {
    const AVFrame *f = v->frame;
    int width, height;
    shown_size(v, &width, &height);
    if (size < (size_t)width * (size_t)height * 4) return CM_ERROR;
    int full = f->color_range == AVCOL_RANGE_JPEG;
    int space = f->colorspace;
    if (space == AVCOL_SPC_UNSPECIFIED)
        space = f->height >= 720 ? AVCOL_SPC_BT709 : AVCOL_SPC_SMPTE170M;
    int shape[4] = {f->width, f->height, f->format, full * 256 + space};
    if (!v->scaler || memcmp(shape, v->from, sizeof(shape))) {
        sws_freeContext(v->scaler);
        v->scaler = sws_getContext(f->width, f->height, f->format, width, height, AV_PIX_FMT_BGRA,
                                   SWS_BILINEAR, NULL, NULL, NULL);
        if (!v->scaler) return CM_ERROR;
        const int *table = sws_getCoefficients(space);
        sws_setColorspaceDetails(v->scaler, table, full, table, 1, 0, 1 << 16, 1 << 16);
        memcpy(v->from, shape, sizeof(shape));
    }
    uint8_t *planes[4] = {into};
    int strides[4] = {width * 4};
    int rows = sws_scale(v->scaler, (const uint8_t *const *)f->data, f->linesize, 0, f->height,
                         planes, strides);
    return rows == height ? CM_OK : CM_ERROR;
}

/* Sound ------------------------------------------------------------------ */

typedef struct {
    AVCodecContext *codec;
    AVFrame *frame;
    AVFrame *ready;
    AVFilterGraph *graph;
    AVFilterContext *source;
    AVFilterContext *sink;
    AVRational base;
    int64_t start;
    int64_t heard;
    int rate;
    int channels;
    double tempo;
    int from_rate;
    int from_format;
    int from_channels;
    int ended;
} CmAudio;

static void drop_graph(CmAudio *a) {
    avfilter_graph_free(&a->graph);
    a->source = a->sink = NULL;
    a->ended = 0;
}

void cm_audio_free(CmAudio *a) {
    if (!a) return;
    drop_graph(a);
    avcodec_free_context(&a->codec);
    av_frame_free(&a->frame);
    av_frame_free(&a->ready);
    av_free(a);
}

/* Without channels, as many as the media has, up to two. */
CmAudio *cm_audio_new(const CmInput *in, int index, int rate, int channels) {
    CmAudio *a = av_mallocz(sizeof(*a));
    if (!a) return NULL;
    a->codec = open_decoder(in, index, 1);
    a->frame = av_frame_alloc();
    a->ready = av_frame_alloc();
    if (!a->codec || !a->frame || !a->ready) {
        cm_audio_free(a);
        return NULL;
    }
    a->base = in->format->streams[index]->time_base;
    a->start = in->start;
    a->heard = CM_NO_TIME;
    a->rate = rate;
    a->channels = channels ? channels : FFMIN(FFMAX(a->codec->ch_layout.nb_channels, 1), 2);
    a->tempo = 1.0;
    return a;
}

int cm_audio_channels(const CmAudio *a) { return a->channels; }

int cm_audio_send(CmAudio *a, const AVPacket *packet) { return decoder_send(a->codec, packet); }

void cm_audio_flush(CmAudio *a) {
    avcodec_flush_buffers(a->codec);
    drop_graph(a);
}

/* How fast to play, without changing the pitch. */
void cm_audio_tempo(CmAudio *a, double tempo) {
    a->tempo = tempo;
    drop_graph(a);
}

static int make_graph(CmAudio *a) {
    char layout[64], from[256], steps[256];
    AVFilterInOut *in = NULL, *out = NULL;
    const AVFrame *f = a->frame;
    int error = -1;
    drop_graph(a);
    AVChannelLayout known = {0};
    if (f->ch_layout.order == AV_CHANNEL_ORDER_UNSPEC)
        av_channel_layout_default(&known, f->ch_layout.nb_channels);
    else if (av_channel_layout_copy(&known, &f->ch_layout) < 0)
        return CM_ERROR;
    av_channel_layout_describe(&known, layout, sizeof(layout));
    av_channel_layout_uninit(&known);
    snprintf(from, sizeof(from), "time_base=1/%d:sample_rate=%d:sample_fmt=%s:channel_layout=%s",
             f->sample_rate, f->sample_rate, av_get_sample_fmt_name(f->format), layout);
    int length = snprintf(steps, sizeof(steps),
                          "aresample=%d,aformat=sample_fmts=flt:channel_layouts=%s", a->rate,
                          a->channels == 1 ? "mono" : "stereo");
    double left = a->tempo;
    /* One step of this filter goes no lower than half speed. */
    for (; left < 0.5; left /= 0.5)
        length += snprintf(steps + length, sizeof(steps) - length, ",atempo=0.5");
    if (fabs(left - 1.0) > 0.001)
        snprintf(steps + length, sizeof(steps) - length, ",atempo=%f", left);

    a->graph = avfilter_graph_alloc();
    in = avfilter_inout_alloc();
    out = avfilter_inout_alloc();
    if (!a->graph || !in || !out) goto done;
    a->graph->nb_threads = 1;
    if (avfilter_graph_create_filter(&a->source, avfilter_get_by_name("abuffer"), "in", from, NULL,
                                     a->graph) < 0 ||
        avfilter_graph_create_filter(&a->sink, avfilter_get_by_name("abuffersink"), "out", NULL,
                                     NULL, a->graph) < 0)
        goto done;
    out->name = av_strdup("in");
    out->filter_ctx = a->source;
    in->name = av_strdup("out");
    in->filter_ctx = a->sink;
    if (avfilter_graph_parse_ptr(a->graph, steps, &in, &out, NULL) < 0) goto done;
    if (avfilter_graph_config(a->graph, NULL) < 0) goto done;
    a->from_rate = f->sample_rate;
    a->from_format = f->format;
    a->from_channels = f->ch_layout.nb_channels;
    error = 0;
done:
    avfilter_inout_free(&in);
    avfilter_inout_free(&out);
    if (error) drop_graph(a);
    return error ? CM_ERROR : CM_OK;
}

/* The next piece of sound. It stays valid until the next call. `heard` is when
 * the media that went in last began, for noticing gaps. */
int cm_audio_receive(CmAudio *a, const float **samples, int *frames, int64_t *heard) {
    for (;;) {
        if (a->graph) {
            av_frame_unref(a->ready);
            int error = av_buffersink_get_frame(a->sink, a->ready);
            if (error >= 0) {
                *samples = (const float *)a->ready->data[0];
                *frames = a->ready->nb_samples;
                *heard = a->heard;
                return CM_OK;
            }
            if (error == AVERROR_EOF) return CM_END;
            if (error != AVERROR(EAGAIN)) return CM_ERROR;
        }
        int error = avcodec_receive_frame(a->codec, a->frame);
        if (error == AVERROR(EAGAIN)) return CM_AGAIN;
        if (error == AVERROR_EOF) {
            if (!a->graph || a->ended) return CM_END;
            a->ended = 1;
            if (av_buffersrc_add_frame(a->source, NULL) < 0) return CM_ERROR;
            continue;
        }
        if (error < 0) return CM_ERROR;
        if ((!a->graph || a->from_rate != a->frame->sample_rate ||
             a->from_format != a->frame->format ||
             a->from_channels != a->frame->ch_layout.nb_channels) &&
            make_graph(a) < 0)
            return CM_ERROR;
        a->heard = to_us(a->frame->best_effort_timestamp, a->base, a->start);
        a->frame->pts = AV_NOPTS_VALUE;
        if (av_buffersrc_add_frame(a->source, a->frame) < 0) return CM_ERROR;
    }
}
