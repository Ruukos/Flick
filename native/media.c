// Duenne Schicht ueber FFmpeg (Datei lesen, Ton dekodieren) und libass (Untertitel zeichnen).
// Lesen darf nur ein Thread. fm_render und fm_abort duerfen von anderen Threads kommen.
#include <webp/decode.h>
#include <webp/demux.h>
#include <windows.h>
#include <stdint.h>
#include <ass/ass.h>
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/avstring.h>
#include <libavutil/avutil.h>
#include <libavutil/opt.h>
#include <libswresample/swresample.h>

typedef struct {
    int index, kind; // kind: 0 Ton, 1 Untertitel
    int channels, is_default, forced, sdh;
    char codec[24], lang[16], title[128];
} FmStream;

typedef struct { const float *data; int frames; double pts; } FmPacket;
// Bild in einer Flaeche von cw x ch, BGRA mit eingerechneter Deckkraft.
typedef struct { const uint8_t *data; int x, y, w, h, cw, ch, bitmap; } FmImage;

typedef struct Bmp {
    double start, end;
    int x, y, w, h, cw, ch;
    uint8_t *px;
    struct Bmp *next;
} Bmp;

typedef struct {
    AVFormatContext *fmt;
    AVPacket *pkt;
    AVFrame *frame;
    AVCodecContext *adec, *sdec;
    SwrContext *swr;
    int audio, sub, rate, channels, sub_ass, sent_eof;
    uint64_t mask;
    AVChannelLayout in;
    int in_fmt, in_rate;
    float *buf; int buf_frames;
    double offset, skip, next_pts;
    volatile LONG stop;
    CRITICAL_SECTION lock; // schuetzt alles ab hier
    ASS_Library *lib;
    ASS_Renderer *ren;
    ASS_Track *track;
    Bmp *bmps, *last;
    int have, vw, vh;
    uint8_t *out; size_t out_size;
} Media;

static int interrupted(void *p) { return ((Media *)p)->stop != 0; }
static void quiet(int l, const char *f, va_list a, void *d) { (void)l; (void)f; (void)a; (void)d; }
static void tag(AVDictionary *d, const char *k, char *to, size_t n) {
    AVDictionaryEntry *e = av_dict_get(d, k, NULL, 0);
    if (e) av_strlcpy(to, e->value, n);
}

void fm_close(Media *m);

int fm_open(const char *path, Media **out) {
    av_log_set_level(AV_LOG_QUIET);
    Media *m = av_mallocz(sizeof *m);
    if (!m) return -1;
    InitializeCriticalSection(&m->lock);
    m->audio = m->sub = -1;
    m->pkt = av_packet_alloc();
    m->frame = av_frame_alloc();
    m->fmt = avformat_alloc_context();
    if (!m->pkt || !m->frame || !m->fmt) { fm_close(m); return -1; }
    m->fmt->interrupt_callback = (AVIOInterruptCB){ interrupted, m };
    m->fmt->probesize = 4 << 20;
    m->fmt->max_analyze_duration = AV_TIME_BASE;
    int r = avformat_open_input(&m->fmt, path, NULL, NULL);
    if (r >= 0) r = avformat_find_stream_info(m->fmt, NULL);
    if (r < 0) { fm_close(m); return r; }
    // Nur hier beginnt die Zeit nicht bei null.
    if (strstr(m->fmt->iformat->name, "mpegts") && m->fmt->start_time != AV_NOPTS_VALUE)
        m->offset = m->fmt->start_time / (double)AV_TIME_BASE;
    for (unsigned i = 0; i < m->fmt->nb_streams; i++) {
        AVCodecParameters *p = m->fmt->streams[i]->codecpar;
        if (p->codec_type == AVMEDIA_TYPE_VIDEO && !m->vw) { m->vw = p->width; m->vh = p->height; }
        m->fmt->streams[i]->discard = AVDISCARD_ALL;
    }
    *out = m;
    return 0;
}

int fm_stream(Media *m, int i, FmStream *s) {
    if (i < 0 || i >= (int)m->fmt->nb_streams) return -1;
    AVStream *st = m->fmt->streams[i];
    AVCodecParameters *p = st->codecpar;
    memset(s, 0, sizeof *s);
    s->index = i;
    s->kind = p->codec_type == AVMEDIA_TYPE_AUDIO ? 0 : p->codec_type == AVMEDIA_TYPE_SUBTITLE ? 1 : 2;
    // Titelbilder zaehlen nicht als Video.
    if (p->codec_type == AVMEDIA_TYPE_VIDEO && !(st->disposition & AV_DISPOSITION_ATTACHED_PIC)) s->kind = 4;
    if (s->kind < 2 && !avcodec_find_decoder(p->codec_id)) s->kind = 3;
    s->channels = p->ch_layout.nb_channels;
    s->is_default = !!(st->disposition & AV_DISPOSITION_DEFAULT);
    s->forced = !!(st->disposition & AV_DISPOSITION_FORCED);
    s->sdh = !!(st->disposition & AV_DISPOSITION_HEARING_IMPAIRED);
    av_strlcpy(s->codec, avcodec_get_name(p->codec_id), sizeof s->codec);
    tag(st->metadata, "language", s->lang, sizeof s->lang);
    tag(st->metadata, "title", s->title, sizeof s->title);
    return 0;
}

static AVCodecContext *decoder(AVStream *st) {
    const AVCodec *c = avcodec_find_decoder(st->codecpar->codec_id);
    AVCodecContext *d = c ? avcodec_alloc_context3(c) : NULL;
    if (!d) return NULL;
    avcodec_parameters_to_context(d, st->codecpar);
    d->pkt_timebase = st->time_base;
    d->thread_count = 1;
    if (avcodec_open2(d, c, NULL) < 0) avcodec_free_context(&d);
    return d;
}

static void drop_bmps(Media *m) {
    while (m->bmps) { Bmp *n = m->bmps->next; av_free(m->bmps->px); av_free(m->bmps); m->bmps = n; }
    m->last = NULL;
}

static void load_fonts(Media *m) {
    for (unsigned i = 0; i < m->fmt->nb_streams; i++) {
        AVStream *st = m->fmt->streams[i];
        AVCodecParameters *p = st->codecpar;
        if (p->codec_type != AVMEDIA_TYPE_ATTACHMENT || !p->extradata_size) continue;
        char name[260] = "", mime[80] = "";
        tag(st->metadata, "filename", name, sizeof name);
        tag(st->metadata, "mimetype", mime, sizeof mime);
        const char *e = strrchr(name, '.');
        int ext = e && (!_stricmp(e, ".ttf") || !_stricmp(e, ".otf") || !_stricmp(e, ".ttc") || !_stricmp(e, ".otc"));
        if (ext || strstr(mime, "font") || p->codec_id == AV_CODEC_ID_TTF || p->codec_id == AV_CODEC_ID_OTF)
            ass_add_font(m->lib, name[0] ? name : "font", (char *)p->extradata, p->extradata_size);
    }
}

// Zahl der eingebetteten Schriften, nur fuers Protokoll.
int fm_fonts(Media *m) {
    int n = 0;
    for (unsigned i = 0; i < m->fmt->nb_streams; i++)
        n += m->fmt->streams[i]->codecpar->codec_type == AVMEDIA_TYPE_ATTACHMENT;
    return n;
}

// Waehlt Tonspur und Untertitel, -1 heisst keine. Danach muss gesprungen werden.
int fm_select(Media *m, int audio, int sub, int rate, int channels, uint64_t mask) {
    int bad = 0;
    avcodec_free_context(&m->adec);
    avcodec_free_context(&m->sdec);
    swr_free(&m->swr);
    m->in_rate = 0;
    m->rate = rate; m->channels = channels; m->mask = mask;
    if (audio >= 0 && !(m->adec = decoder(m->fmt->streams[audio]))) { audio = -1; bad |= 1; }
    EnterCriticalSection(&m->lock);
    if (m->track) { ass_free_track(m->track); m->track = NULL; }
    drop_bmps(m);
    m->sub_ass = 0;
    if (sub >= 0) {
        AVStream *st = m->fmt->streams[sub];
        enum AVCodecID id = st->codecpar->codec_id;
        const AVCodecDescriptor *desc = avcodec_descriptor_get(id);
        m->sub_ass = id == AV_CODEC_ID_ASS || id == AV_CODEC_ID_SSA;
        if (!m->sub_ass && !(m->sdec = decoder(st))) { sub = -1; bad |= 2; }
        else if (desc && (desc->props & AV_CODEC_PROP_TEXT_SUB)) {
            if (!m->lib && (m->lib = ass_library_init())) {
                ass_set_message_cb(m->lib, quiet, NULL);
                ass_set_extract_fonts(m->lib, 1);
                load_fonts(m);
                if ((m->ren = ass_renderer_init(m->lib))) {
                    ass_set_fonts(m->ren, NULL, "Segoe UI", ASS_FONTPROVIDER_AUTODETECT, NULL, 1);
                    ass_set_storage_size(m->ren, m->vw, m->vh);
                }
            }
            m->track = m->ren ? ass_new_track(m->lib) : NULL;
            if (!m->track) { sub = -1; bad |= 2; }
            else if (m->sub_ass) {
                if (st->codecpar->extradata) ass_process_codec_private(m->track, (char *)st->codecpar->extradata, st->codecpar->extradata_size);
            } else if (m->sdec->subtitle_header) {
                ass_process_codec_private(m->track, (char *)m->sdec->subtitle_header, m->sdec->subtitle_header_size);
                // Schlichte Untertitel ohne eigenes Aussehen: Schrift von Windows, duenner Rand.
                for (int i = 0; i < m->track->n_styles; i++) {
                    ASS_Style *s = &m->track->styles[i];
                    free(s->FontName);
                    s->FontName = _strdup("Segoe UI");
                    s->Outline = 1.0; s->Shadow = 0.4; s->MarginV = 14;
                }
            }
        }
    }
    m->have = 1; // einmal leer melden
    LeaveCriticalSection(&m->lock);
    m->audio = audio; m->sub = sub;
    int matroska = strstr(m->fmt->iformat->name, "matroska") != NULL;
    for (int i = 0; i < (int)m->fmt->nb_streams; i++) {
        AVStream *st = m->fmt->streams[i];
        st->discard = i == audio || i == sub ? AVDISCARD_DEFAULT : AVDISCARD_ALL;
        // Ohne Ton zeigen nur die Schluesselbilder, wie weit gelesen ist.
        if (matroska && audio < 0 && st->codecpar->codec_type == AVMEDIA_TYPE_VIDEO) st->discard = AVDISCARD_NONKEY;
    }
    return bad;
}

int fm_seek(Media *m, double t) {
    // Etwas frueher anfangen, damit schon laufende Untertitel dabei sind.
    double from = t - (m->sub >= 0 ? 10.0 : 0.3);
    if (from < 0) from = 0;
    int r = av_seek_frame(m->fmt, -1, (int64_t)((from + m->offset) * AV_TIME_BASE), AVSEEK_FLAG_BACKWARD);
    if (m->adec) avcodec_flush_buffers(m->adec);
    if (m->sdec) avcodec_flush_buffers(m->sdec);
    swr_free(&m->swr);
    m->in_rate = 0;
    m->skip = t - 0.15;
    m->sent_eof = 0;
    m->next_pts = -1;
    EnterCriticalSection(&m->lock);
    if (m->track) ass_flush_events(m->track);
    drop_bmps(m);
    LeaveCriticalSection(&m->lock);
    return r;
}

static int convert(Media *m, FmPacket *out) {
    AVFrame *f = m->frame;
    if (!m->swr || f->format != m->in_fmt || f->sample_rate != m->in_rate || av_channel_layout_compare(&f->ch_layout, &m->in)) {
        AVChannelLayout to = {0}, from = {0};
        if (av_channel_layout_from_mask(&to, m->mask) < 0 || to.nb_channels != m->channels) av_channel_layout_default(&to, m->channels);
        if (f->ch_layout.order == AV_CHANNEL_ORDER_UNSPEC) av_channel_layout_default(&from, f->ch_layout.nb_channels);
        else av_channel_layout_copy(&from, &f->ch_layout);
        swr_free(&m->swr);
        int r = swr_alloc_set_opts2(&m->swr, &to, AV_SAMPLE_FMT_FLT, m->rate, &from, f->format, f->sample_rate, 0, NULL);
        if (r >= 0) r = swr_init(m->swr);
        av_channel_layout_uninit(&from);
        if (r < 0) { swr_free(&m->swr); return r; }
        av_channel_layout_copy(&m->in, &f->ch_layout);
        m->in_fmt = f->format; m->in_rate = f->sample_rate;
    }
    double tb = av_q2d(m->fmt->streams[m->audio]->time_base);
    double pts = f->best_effort_timestamp != AV_NOPTS_VALUE ? f->best_effort_timestamp * tb - m->offset : m->next_pts;
    double delay = swr_get_delay(m->swr, 1000000) / 1e6;
    m->next_pts = pts + f->nb_samples / (double)f->sample_rate;
    int max = swr_get_out_samples(m->swr, f->nb_samples);
    if (max > m->buf_frames) {
        av_free(m->buf);
        m->buf = av_malloc_array(max, m->channels * sizeof(float));
        m->buf_frames = m->buf ? max : 0;
        if (!m->buf) return AVERROR(ENOMEM);
    }
    uint8_t *o = (uint8_t *)m->buf;
    int n = swr_convert(m->swr, &o, max, (const uint8_t **)f->extended_data, f->nb_samples);
    if (n < 0) return n;
    *out = (FmPacket){ m->buf, n, pts - delay };
    return 0;
}

static void add_bitmap(Media *m, AVSubtitle *s, double pts, double dur) {
    double start = pts + s->start_display_time / 1000.0;
    double end = s->end_display_time && s->end_display_time != UINT32_MAX ? pts + s->end_display_time / 1000.0 : dur > 0 ? pts + dur : start + 60;
    // Jede neue Anzeige beendet die vorige.
    for (Bmp *b = m->bmps; b; b = b->next) if (b->end > start && b->start < start) b->end = start;
    for (unsigned i = 0; i < s->num_rects; i++) {
        AVSubtitleRect *r = s->rects[i];
        if (r->type != SUBTITLE_BITMAP || r->w <= 0 || r->h <= 0 || !r->data[0] || !r->data[1]) continue;
        Bmp *b = av_mallocz(sizeof *b);
        if (!b || !(b->px = av_malloc_array(r->w, r->h * 4))) { av_free(b); return; }
        b->start = start; b->end = end; b->x = r->x; b->y = r->y; b->w = r->w; b->h = r->h;
        b->cw = m->sdec->width > 0 ? m->sdec->width : m->vw;
        b->ch = m->sdec->height > 0 ? m->sdec->height : m->vh;
        const uint32_t *pal = (const uint32_t *)r->data[1];
        for (int y = 0; y < r->h; y++) for (int x = 0; x < r->w; x++) {
            int k = r->data[0][y * r->linesize[0] + x];
            uint32_t c = k < r->nb_colors ? pal[k] : 0, a = c >> 24;
            uint8_t *p = b->px + (y * r->w + x) * 4;
            p[0] = (c & 255) * a / 255; p[1] = (c >> 8 & 255) * a / 255; p[2] = (c >> 16 & 255) * a / 255; p[3] = a;
        }
        if (m->last) m->last->next = b; else m->bmps = b;
        m->last = b;
    }
}

static void subtitle(Media *m, double pts, double dur) {
    AVPacket *p = m->pkt;
    if (m->sub_ass) {
        EnterCriticalSection(&m->lock);
        ass_process_chunk(m->track, (char *)p->data, p->size, (long long)(pts * 1000 + 0.5), (long long)(dur * 1000 + 0.5));
        LeaveCriticalSection(&m->lock);
        return;
    }
    AVSubtitle s = {0};
    int got = 0;
    if (avcodec_decode_subtitle2(m->sdec, &s, &got, p) < 0 || !got) return;
    EnterCriticalSection(&m->lock);
    if (m->track) {
        if (dur <= 0) dur = 3;
        for (unsigned i = 0; i < s.num_rects; i++)
            if (s.rects[i]->ass) ass_process_chunk(m->track, s.rects[i]->ass, strlen(s.rects[i]->ass), (long long)(pts * 1000 + 0.5), (long long)(dur * 1000 + 0.5));
    } else add_bitmap(m, &s, pts, dur);
    LeaveCriticalSection(&m->lock);
    avsubtitle_free(&s);
}

// 1: Ton in out, 2: nur weitergelesen (out->pts), 0: nichts Neues, -1: Ende, -2: Fehler
int fm_read(Media *m, FmPacket *out) {
    *out = (FmPacket){ NULL, 0, -1 };
    if (m->adec && avcodec_receive_frame(m->adec, m->frame) >= 0) {
        int r = convert(m, out);
        av_frame_unref(m->frame);
        return r < 0 || !out->frames ? 0 : 1;
    }
    if (m->sent_eof) return -1;
    int r = av_read_frame(m->fmt, m->pkt);
    if (r == AVERROR_EOF || (r < 0 && m->fmt->pb && avio_feof(m->fmt->pb))) {
        m->sent_eof = 1;
        if (m->adec) { avcodec_send_packet(m->adec, NULL); return 0; }
        return -1;
    }
    if (r < 0) return -2;
    AVPacket *p = m->pkt;
    double tb = av_q2d(m->fmt->streams[p->stream_index]->time_base);
    int64_t ts = p->pts != AV_NOPTS_VALUE ? p->pts : p->dts;
    double pts = ts != AV_NOPTS_VALUE ? ts * tb - m->offset : -1;
    double dur = p->duration * tb;
    r = 0;
    if (p->stream_index == m->audio) {
        if (ts == AV_NOPTS_VALUE || pts + dur >= m->skip) avcodec_send_packet(m->adec, p);
        else { out->pts = pts; r = 2; }
    } else if (p->stream_index == m->sub) {
        if (pts >= 0) subtitle(m, pts, dur);
    } else { out->pts = pts; r = 2; }
    av_packet_unref(p);
    return r;
}

static uint8_t *canvas(Media *m, int w, int h) {
    size_t n = (size_t)w * h * 4;
    if (n > m->out_size) { av_free(m->out); m->out = av_malloc(n); m->out_size = m->out ? n : 0; }
    if (m->out) memset(m->out, 0, n);
    return m->out;
}

static void blend(uint8_t *d, unsigned a, unsigned b, unsigned g, unsigned r) {
    unsigned k = 255 - a;
    d[0] = (b * a + d[0] * k + 127) / 255; d[1] = (g * a + d[1] * k + 127) / 255;
    d[2] = (r * a + d[2] * k + 127) / 255; d[3] = (255 * a + d[3] * k + 127) / 255;
}

// Zeichnet die Untertitel fuer Zeitpunkt t auf eine w x h grosse Flaeche. 0: unveraendert, 1: neues Bild (w = 0: leer).
// out->data gilt bis zum naechsten Aufruf.
int fm_render(Media *m, double t, int w, int h, FmImage *out) {
    int changed = 0;
    memset(out, 0, sizeof *out);
    EnterCriticalSection(&m->lock);
    if (m->track && w > 0 && h > 0) {
        ass_set_frame_size(m->ren, w, h);
        ASS_Image *all = ass_render_frame(m->ren, m->track, (long long)(t * 1000), &changed);
        if (changed || m->have == 1) {
            int x0 = w, y0 = h, x1 = 0, y1 = 0;
            for (ASS_Image *i = all; i; i = i->next) {
                if (!i->w || !i->h || (i->color & 255) == 255) continue;
                x0 = FFMIN(x0, i->dst_x); y0 = FFMIN(y0, i->dst_y);
                x1 = FFMAX(x1, i->dst_x + i->w); y1 = FFMAX(y1, i->dst_y + i->h);
            }
            changed = x1 > x0 || m->have;
            m->have = x1 > x0 ? 2 : 0;
            if (x1 > x0 && canvas(m, x1 - x0, y1 - y0)) {
                *out = (FmImage){ m->out, x0, y0, x1 - x0, y1 - y0, w, h, 0 };
                for (ASS_Image *i = all; i; i = i->next) {
                    unsigned r = i->color >> 24, g = i->color >> 16 & 255, b = i->color >> 8 & 255, a = 255 - (i->color & 255);
                    if (!a) continue;
                    for (int y = 0; y < i->h; y++) {
                        const uint8_t *s = i->bitmap + (size_t)y * i->stride;
                        uint8_t *d = m->out + ((size_t)(i->dst_y - y0 + y) * out->w + i->dst_x - x0) * 4;
                        for (int x = 0; x < i->w; x++, d += 4) if (s[x]) blend(d, (s[x] * a + 127) / 255, b, g, r);
                    }
                }
            }
        }
    } else {
        // Untertitel als fertige Bilder (Blu-ray, DVD).
        while (m->bmps && m->bmps->end < t - 20) {
            Bmp *n = m->bmps->next;
            av_free(m->bmps->px); av_free(m->bmps);
            m->bmps = n;
            if (!n) m->last = NULL;
        }
        int x0 = 1 << 20, y0 = 1 << 20, x1 = 0, y1 = 0, key = 0, cw = 0, ch = 0;
        for (Bmp *b = m->bmps; b; b = b->next) {
            if (t < b->start || t >= b->end) continue;
            x0 = FFMIN(x0, b->x); y0 = FFMIN(y0, b->y); x1 = FFMAX(x1, b->x + b->w); y1 = FFMAX(y1, b->y + b->h);
            cw = b->cw; ch = b->ch;
            key = key * 31 + (int)((uintptr_t)b >> 4) + (int)(b->start * 1000);
        }
        if (x1 > x0 && (key = key | 4) != m->have && canvas(m, x1 - x0, y1 - y0)) {
            *out = (FmImage){ m->out, x0, y0, x1 - x0, y1 - y0, cw, ch, 1 };
            for (Bmp *b = m->bmps; b; b = b->next) {
                if (t < b->start || t >= b->end) continue;
                for (int y = 0; y < b->h; y++)
                    memcpy(m->out + ((size_t)(b->y - y0 + y) * out->w + b->x - x0) * 4, b->px + (size_t)y * b->w * 4, b->w * 4);
            }
            m->have = key; changed = 1;
        } else if (x1 <= x0 && m->have) { m->have = 0; changed = 1; }
    }
    LeaveCriticalSection(&m->lock);
    return changed != 0;
}

void fm_abort(Media *m) { InterlockedExchange(&m->stop, 1); }

void fm_close(Media *m) {
    if (!m) return;
    avcodec_free_context(&m->adec);
    avcodec_free_context(&m->sdec);
    swr_free(&m->swr);
    av_channel_layout_uninit(&m->in);
    if (m->track) ass_free_track(m->track);
    if (m->ren) ass_renderer_done(m->ren);
    if (m->lib) ass_library_done(m->lib);
    drop_bmps(m);
    av_free(m->buf);
    av_free(m->out);
    av_packet_free(&m->pkt);
    av_frame_free(&m->frame);
    avformat_close_input(&m->fmt);
    DeleteCriticalSection(&m->lock);
    av_free(m);
}

// Entpackt einen Eintrag aus einem Zip (reines Deflate). 0 nur, wenn Laenge und Pruefsumme stimmen.
#include <zlib.h>
int fm_inflate(const uint8_t *in, unsigned n, uint8_t *out, unsigned size, unsigned crc) {
    z_stream z = {0};
    if (inflateInit2(&z, -15) != Z_OK) return -1;
    z.next_in = (Bytef *)in; z.avail_in = n;
    z.next_out = out; z.avail_out = size;
    int r = inflate(&z, Z_FINISH);
    unsigned long got = z.total_out;
    inflateEnd(&z);
    return r == Z_STREAM_END && got == size && crc32(0, out, size) == crc ? 0 : -1;
}

// ---------- Animiertes WebP ----------

void *fm_webp_open(const uint8_t *d, size_t n, int *w, int *h, int *count) {
    WebPAnimDecoderOptions o;
    WebPAnimInfo i;
    WebPData data = {d, n};
    if (!WebPAnimDecoderOptionsInit(&o)) return NULL;
    o.color_mode = MODE_bgrA;
    o.use_threads = 1;
    WebPAnimDecoder *a = WebPAnimDecoderNew(&data, &o);
    if (a && !WebPAnimDecoderGetInfo(a, &i)) {
        WebPAnimDecoderDelete(a);
        a = NULL;
    }
    if (a) *w = i.canvas_width, *h = i.canvas_height, *count = i.frame_count;
    return a;
}

int fm_webp_next(void *a, const uint8_t **px, int *end) {
    uint8_t *p;
    if (!WebPAnimDecoderGetNext(a, &p, end)) return 0;
    *px = p;
    return 1;
}

void fm_webp_rewind(void *a) { WebPAnimDecoderReset(a); }
void fm_webp_close(void *a) { WebPAnimDecoderDelete(a); }
