// Duenne Schicht ueber FFmpeg: Videos untersuchen, verlustfrei oder bildgenau schneiden, aneinanderhaengen, Vorschaubilder.
// Ein Src gehoert immer nur einem Thread. Zeiten sind Sekunden ab dem Anfang der Datei.
#include <windows.h>
#include <math.h>
#include <stdint.h>
#include <libavcodec/avcodec.h>
#include <libavcodec/bsf.h>
#include <libavfilter/avfilter.h>
#include <libavfilter/buffersink.h>
#include <libavfilter/buffersrc.h>
#include <libavformat/avformat.h>
#include <libavutil/audio_fifo.h>
#include <libavutil/avstring.h>
#include <libavutil/cpu.h>
#include <libavutil/display.h>
#include <libavutil/imgutils.h>
#include <libavutil/opt.h>
#include <libavutil/pixdesc.h>
#include <libavutil/time.h>
#include <libswresample/swresample.h>
#include <libswscale/swscale.h>

#define MAXA 8
#define EPS 0.0005
#define ENDLESS 1e17

typedef struct {
    AVFormatContext *fmt;
    AVPacket *pkt;
    int v, a[MAXA], na, rot; // rot: Drehung im Uhrzeigersinn, die der Player anwenden soll
    double offset, dur, fps, from; // from: von hier aus wurde zuletzt ein Keyframe gefunden
    AVCodecContext *tdec, *fdec; // nur fuer Vorschaubilder und Standbilder
    struct Scrub *scrub;
    volatile LONG *cancel;
} Src;
static void scrub_free(Src *s);
static void scrub_stop(Src *s);

typedef struct {
    double dur, fps;
    int w, h, rot, tracks, hdr;
    char vcodec[24], acodec[24];
} FvInfo;

typedef struct { const char *path; double in, out; } FvSeg;
typedef struct {
    const FvSeg *segs; int n;
    const char *target, *ext; // ext bestimmt das Format, target darf anders heissen
    int rot, mute, exact;
    volatile LONG *cancel;
    volatile LONG *progress; // Promille
    char err[256], enc[32];
    int audio_new; // Ton wurde neu kodiert
    int sound;     // nur den Ton speichern
    int side;      // kuerzere Seite hoechstens so viele Pixel, 0 = wie das Original
    double fps;    // hoechstens so viele Bilder je Sekunde, 0 = wie das Original
    int64_t limit; // Zielgroesse in Byte, 0 = keine
    double crop[4]; // links, oben, rechts, unten als Anteil am aufrechten ersten Clip, ohne rot
    int track;     // nur diese Tonspur, -1 = alle
    double gain, fade_in, fade_out; // Lautstaerke (1 = unveraendert) und Blenden in Sekunden
    int w, h;      // Ergebnis: Bildgroesse nach dem Neukodieren
    int anim;      // bewegtes Bild statt Video: 1 GIF, 2 WebP, 3 PNG
} FvJob;

static int interrupted(void *p) { Src *s = p; return s->cancel && *s->cancel; }
static double frame_len(Src *s) { return s->fps > 0 ? 1 / s->fps : 0.04; }
static AVStream *vst(Src *s) { return s->fmt->streams[s->v]; }
static double secs(Src *s, AVStream *st, int64_t t) { return t * av_q2d(st->time_base) - s->offset; }

void fv_close(Src *s) {
    if (!s) return;
    avcodec_free_context(&s->tdec);
    avcodec_free_context(&s->fdec);
    scrub_free(s);
    av_packet_free(&s->pkt);
    avformat_close_input(&s->fmt);
    av_free(s);
}

static const int32_t *matrix(AVCodecParameters *p) {
    const AVPacketSideData *d = av_packet_side_data_get(p->coded_side_data, p->nb_coded_side_data, AV_PKT_DATA_DISPLAYMATRIX);
    return d && d->size >= 36 ? (const int32_t *)d->data : NULL;
}

static int turn(AVCodecParameters *p) {
    const int32_t *m = matrix(p);
    double a = m ? av_display_rotation_get(m) : 0;
    return isnan(a) ? 0 : (((int)lround(-a / 90) % 4 + 4) % 4) * 90;
}

int fv_open(const char *path, Src **out, volatile LONG *cancel) {
    av_log_set_level(getenv("FLICK_FFLOG") ? AV_LOG_INFO : AV_LOG_QUIET);
    Src *s = av_mallocz(sizeof *s);
    if (!s) return AVERROR(ENOMEM);
    s->v = -1; s->cancel = cancel;
    s->pkt = av_packet_alloc();
    s->fmt = avformat_alloc_context();
    if (!s->pkt || !s->fmt) { fv_close(s); return AVERROR(ENOMEM); }
    s->fmt->interrupt_callback = (AVIOInterruptCB){ interrupted, s };
    s->fmt->flags |= AVFMT_FLAG_GENPTS;
    s->fmt->max_analyze_duration = 2 * AV_TIME_BASE;
    int r = avformat_open_input(&s->fmt, path, NULL, NULL);
    if (r >= 0) r = avformat_find_stream_info(s->fmt, NULL);
    if (r < 0) { fv_close(s); return r; }
    const char *f = s->fmt->iformat->name;
    if ((strstr(f, "mpeg") || strstr(f, "flv") || strstr(f, "asf")) && s->fmt->start_time != AV_NOPTS_VALUE)
        s->offset = s->fmt->start_time / (double)AV_TIME_BASE;
    for (unsigned i = 0; i < s->fmt->nb_streams; i++) {
        AVStream *st = s->fmt->streams[i];
        AVCodecParameters *p = st->codecpar;
        st->discard = AVDISCARD_ALL;
        if (p->codec_type == AVMEDIA_TYPE_VIDEO && s->v < 0 && p->width > 0 && !(st->disposition & AV_DISPOSITION_ATTACHED_PIC)) s->v = i;
        if (p->codec_type == AVMEDIA_TYPE_AUDIO && p->codec_id && p->ch_layout.nb_channels > 0 && p->sample_rate > 0 && s->na < MAXA) s->a[s->na++] = i;
    }
    if (s->v < 0) { fv_close(s); return AVERROR_STREAM_NOT_FOUND; }
    AVStream *st = vst(s);
    st->discard = AVDISCARD_DEFAULT;
    AVRational q = st->avg_frame_rate.num ? st->avg_frame_rate : st->r_frame_rate;
    s->fps = q.num && q.den ? av_q2d(q) : 0;
    if (s->fps > 1000) s->fps = 0;
    s->rot = turn(st->codecpar);
    s->dur = st->duration > 0 ? st->duration * av_q2d(st->time_base) : s->fmt->duration > 0 ? s->fmt->duration / (double)AV_TIME_BASE : 0;
    if (s->fmt->duration > 0 && s->dur > s->fmt->duration / (double)AV_TIME_BASE) s->dur = s->fmt->duration / (double)AV_TIME_BASE;
    *out = s;
    return 0;
}

static int is_hdr(AVCodecParameters *p) { return p->color_trc == AVCOL_TRC_SMPTE2084 || p->color_trc == AVCOL_TRC_ARIB_STD_B67; }
static AVRational sar_of(Src *s) {
    AVRational a = av_guess_sample_aspect_ratio(s->fmt, vst(s), NULL);
    return a.num > 0 && a.den > 0 ? a : (AVRational){ 1, 1 };
}

void fv_info(Src *s, FvInfo *i) {
    memset(i, 0, sizeof *i);
    AVCodecParameters *p = vst(s)->codecpar;
    AVRational a = sar_of(s);
    int w = lround(p->width * av_q2d(a)), h = p->height;
    i->dur = s->dur; i->fps = s->fps; i->rot = s->rot; i->tracks = s->na; i->hdr = is_hdr(p);
    i->w = s->rot % 180 ? h : w; i->h = s->rot % 180 ? w : h;
    av_strlcpy(i->vcodec, avcodec_get_name(p->codec_id), sizeof i->vcodec);
    if (s->na) av_strlcpy(i->acodec, avcodec_get_name(s->fmt->streams[s->a[0]]->codecpar->codec_id), sizeof i->acodec);
}

// Ungefaehre Lage der Keyframes, soweit die Datei ein Verzeichnis davon hat.
int fv_keys(Src *s, double *out, int max) {
    AVStream *st = vst(s);
    int n = avformat_index_get_entries_count(st), k = 0;
    if (strstr(s->fmt->iformat->name, "matroska") && n < 2) { // das Verzeichnis wird dort erst beim Springen gelesen
        av_seek_frame(s->fmt, s->v, 0, AVSEEK_FLAG_BACKWARD);
        n = avformat_index_get_entries_count(st);
    }
    double first = 0;
    for (int i = 0; i < n && k < max; i++) {
        const AVIndexEntry *e = avformat_index_get_entry(st, i);
        double t = secs(s, st, e->timestamp);
        if (!i) first = t;
        if (e->flags & AVINDEX_KEYFRAME) out[k++] = first < 0 ? t - first : t;
    }
    return k;
}

static int seek(Src *s, double t) {
    scrub_stop(s); // liest gleich an anderer Stelle weiter
    // Ohne Verzeichnis landet ein Sprung an den Anfang sonst erst beim zweiten Keyframe.
    if (t <= 0 && strstr(s->fmt->iformat->name, "mpeg") && av_seek_frame(s->fmt, -1, 0, AVSEEK_FLAG_BYTE) >= 0) return 0;
    AVStream *st = vst(s);
    int64_t ts = llround((t + s->offset) / av_q2d(st->time_base));
    int r = av_seek_frame(s->fmt, s->v, ts, AVSEEK_FLAG_BACKWARD);
    if (r < 0) r = avformat_seek_file(s->fmt, -1, INT64_MIN, 0, INT64_MAX, 0);
    return r;
}

static int next_video(Src *s) {
    for (;;) {
        av_packet_unref(s->pkt);
        int r = av_read_frame(s->fmt, s->pkt);
        if (r < 0) return r;
        if (s->pkt->stream_index == s->v && s->pkt->pts != AV_NOPTS_VALUE) return 0;
    }
}

// Letztes Bild vor t, mit dem ein verlustfreier Schnitt beginnen kann.
double fv_key_before(Src *s, double t) {
    static const double back[] = { 0, 1, 3, 10, 30, 120 };
    for (int i = 0; i <= 6; i++) {
        double from = i < 6 ? t - back[i] : 0, best = -1;
        if (seek(s, from < 0 ? 0 : from) < 0) return 0;
        while (next_video(s) >= 0) {
            double p = secs(s, vst(s), s->pkt->pts);
            double d = s->pkt->dts != AV_NOPTS_VALUE ? secs(s, vst(s), s->pkt->dts) : p;
            if (s->pkt->flags & AV_PKT_FLAG_KEY && p <= t + EPS) best = p;
            if (d > t + EPS) break;
        }
        s->from = from < 0 ? 0 : from;
        if (best >= 0) return best;
        if (from <= 0) break;
    }
    return 0;
}

// Beginn des Bildes, das zur Zeit t zu sehen ist. Noetig bei Videos mit schwankender Bildrate.
double fv_frame_at(Src *s, double t) {
    double best = -1;
    fv_key_before(s, t);
    if (seek(s, s->from) < 0) return t;
    while (next_video(s) >= 0) {
        double p = secs(s, vst(s), s->pkt->pts), d = s->pkt->dts != AV_NOPTS_VALUE ? secs(s, vst(s), s->pkt->dts) : p;
        if (p <= t + 2 * EPS && p > best) best = p;
        if (d > t + 2 * EPS) break;
    }
    return best >= 0 ? best : t;
}

// Erste Stelle ab t, an der verlustfrei aufgehoert werden kann: Alles bis dahin kommt ohne spaetere Bilder aus.
// ENDLESS heisst bis zum Ende der Datei.
double fv_end_after(Src *s, double t) {
    if (t >= s->dur - frame_len(s) / 2) return ENDLESS;
    // Erst ab einem Keyframe lesen, sonst fehlen Bilder, auf die sich die folgenden beziehen.
    fv_key_before(s, t);
    if (seek(s, s->from) < 0) return ENDLESS;
    int n = 0, cap = 0;
    double *p = NULL, res = ENDLESS;
    int key = 0;
    for (;;) {
        if (next_video(s) < 0) break;
        if (!(key |= s->pkt->flags & AV_PKT_FLAG_KEY)) continue;
        if (n == cap) { double *q = av_realloc_array(p, cap = cap ? cap * 2 : 512, sizeof *p); if (!q) break; p = q; }
        p[n++] = secs(s, vst(s), s->pkt->pts);
        double d = s->pkt->dts != AV_NOPTS_VALUE ? secs(s, vst(s), s->pkt->dts) : p[n - 1];
        if (d > t + 1.5) break;
    }
    // Von hinten: kleinste spaetere Zeit, von vorn: groesste bisherige.
    double *low = av_malloc_array(n + 1, sizeof *low);
    if (low && n) {
        low[n] = ENDLESS;
        for (int i = n - 1; i >= 0; i--) low[i] = FFMIN(low[i + 1], p[i]);
        double top = -ENDLESS;
        for (int i = 0; i < n; i++) {
            if (i && top < low[i] && low[i] >= t - EPS) { res = low[i]; break; }
            top = FFMAX(top, p[i]);
        }
    }
    av_free(low); av_free(p);
    return res;
}

// Geht alle NAL-Einheiten eines H.264- oder HEVC-Pakets durch. fix: HEVC-Einstiegsbilder als Anfang einer neuen Folge
// kennzeichnen (CRA zu BLA), damit die Zaehlung der Bilder an einer Nahtstelle neu beginnt. Liefert den Typ des Einstiegs:
// 2 sauberer Neuanfang, 1 Einstieg mit Rest von frueher, 0 unbekannt
static int nals(Src *s, AVPacket *p, int fix) {
    AVCodecParameters *c = vst(s)->codecpar;
    int hevc = c->codec_id == AV_CODEC_ID_HEVC, res = 0;
    if (!hevc && c->codec_id != AV_CODEC_ID_H264) return 2;
    const uint8_t *e = c->extradata;
    int boxed = c->extradata_size > (hevc ? 22 : 6) && e[0] == 1, len = boxed ? (e[hevc ? 21 : 4] & 3) + 1 : 0;
    for (int i = 0; i < p->size;) {
        int n;
        if (boxed) {
            if (i + len > p->size) break;
            uint32_t z = 0;
            for (int k = 0; k < len; k++) z = z << 8 | p->data[i++];
            if (!z || z > (uint32_t)(p->size - i)) break;
            n = (int)z;
        } else {
            while (i + 3 <= p->size && (p->data[i] || p->data[i + 1] || p->data[i + 2] != 1)) i++;
            if ((i += 3) >= p->size) break;
            n = 1;
        }
        int t = hevc ? p->data[i] >> 1 & 63 : p->data[i] & 31;
        if (hevc && t >= 16 && t <= 21) {
            res = 2;
            if (t == 21 && fix) p->data[i] = (uint8_t)((p->data[i] & 0x81) | 18 << 1);
        } else if (!hevc && (t == 5 || t == 1)) res = FFMAX(res, t == 5 ? 2 : 1);
        i += n;
    }
    return res;
}

// Laesst sich ein Clip, der bei key beginnt, ohne Bildfehler hinter einen anderen haengen?
int fv_clean(Src *s, double key) {
    fv_key_before(s, key);
    if (seek(s, s->from) < 0) return 0;
    while (next_video(s) >= 0) {
        double t = secs(s, vst(s), s->pkt->pts);
        if (s->pkt->flags & AV_PKT_FLAG_KEY && t >= key - EPS) return nals(s, s->pkt, 0) == 2;
        if (t > key + 20) break;
    }
    return 0;
}

static int same_par(AVCodecParameters *a, AVCodecParameters *b) {
    return a->codec_id == b->codec_id && a->extradata_size == b->extradata_size && (!a->extradata_size || !memcmp(a->extradata, b->extradata, a->extradata_size));
}

static int same_video(Src *x, Src *y) {
    AVCodecParameters *a = vst(x)->codecpar, *b = vst(y)->codecpar;
    return same_par(a, b) && a->width == b->width && a->height == b->height && a->format == b->format && x->rot == y->rot && !av_cmp_q(sar_of(x), sar_of(y));
}

static int same_audio(Src *x, Src *y) {
    if (x->na != y->na) return 0;
    for (int i = 0; i < x->na; i++) {
        AVCodecParameters *a = x->fmt->streams[x->a[i]]->codecpar, *b = y->fmt->streams[y->a[i]]->codecpar;
        if (!same_par(a, b) || a->sample_rate != b->sample_rate || a->ch_layout.nb_channels != b->ch_layout.nb_channels) return 0;
    }
    return 1;
}

// Behaelt nur eine Tonspur. Hat die Datei sie nicht, bleibt die erste.
void fv_pick(Src *s, int track) {
    if (track < 0 || !s->na) return;
    s->a[0] = s->a[track < s->na ? track : 0];
    s->na = 1;
}

// Name der Tonspur fuer die Auswahl: Sprache|Titel|Codec|Kanaele. 0, wenn es sie nicht gibt.
int fv_track(Src *s, int i, char *out, int n) {
    if (i >= s->na) return 0;
    AVStream *a = s->fmt->streams[s->a[i]];
    AVDictionaryEntry *l = av_dict_get(a->metadata, "language", NULL, 0), *t = av_dict_get(a->metadata, "title", NULL, 0);
    snprintf(out, n, "%s|%s|%s|%d", l ? l->value : "", t ? t->value : "", avcodec_get_name(a->codecpar->codec_id), a->codecpar->ch_layout.nb_channels);
    return 1;
}

// 1: Video passt nicht, 2: Ton passt nicht, 4: HDR und SDR gemischt
int fv_differ(Src *a, Src *b) {
    return (!same_video(a, b)) | !same_audio(a, b) << 1 | (is_hdr(vst(a)->codecpar) != is_hdr(vst(b)->codecpar)) << 2;
}

// ---------- Container ----------

static int in_mp4(enum AVCodecID c) {
    switch (c) {
    case AV_CODEC_ID_H264: case AV_CODEC_ID_HEVC: case AV_CODEC_ID_AV1: case AV_CODEC_ID_VP9: case AV_CODEC_ID_MPEG4:
    case AV_CODEC_ID_AAC: case AV_CODEC_ID_MP3: case AV_CODEC_ID_AC3: case AV_CODEC_ID_EAC3: case AV_CODEC_ID_OPUS: case AV_CODEC_ID_ALAC: case AV_CODEC_ID_FLAC:
        return 1;
    default: return 0;
    }
}

// Endung fuer den Ton allein. renew: wird zu AAC neu kodiert
const char *fv_ext_sound(Src *s, int renew) {
    if (renew || !s->na) return "m4a";
    switch (s->fmt->streams[s->a[0]]->codecpar->codec_id) {
    case AV_CODEC_ID_AAC: case AV_CODEC_ID_ALAC: return "m4a";
    case AV_CODEC_ID_MP3: return "mp3";
    case AV_CODEC_ID_OPUS: return "opus";
    case AV_CODEC_ID_VORBIS: return "ogg";
    case AV_CODEC_ID_FLAC: return "flac";
    default: return "mka";
    }
}

// Passende Endung fuer das Ergebnis. audio: 0 ohne Ton, 1 kopiert, 2 neu kodiert
const char *fv_ext(Src *s, int exact, int rot, int audio, int share) {
    const char *f = s->fmt->iformat->name, *u = s->fmt->url ? strrchr(s->fmt->url, '.') : NULL;
    int ok = exact || in_mp4(vst(s)->codecpar->codec_id);
    if (audio == 1) for (int i = 0; i < s->na; i++) ok &= in_mp4(s->fmt->streams[s->a[i]]->codecpar->codec_id);
    if (share && ok) return "mp4"; // zum Verschicken laeuft das am ehesten ueberall
    int mov = u && (!_stricmp(u, ".mov") || !_stricmp(u, ".qt"));
    if (strstr(f, "mov") && mov) return "mov";
    if (strstr(f, "mov") && audio == 1 && !ok) return "mov";
    if (strstr(f, "matroska") && !(rot && ok)) {
        int webm = u && !_stricmp(u, ".webm");
        return webm && !exact && audio < 2 ? "webm" : webm && ok ? "mp4" : "mkv";
    }
    return ok ? "mp4" : "mkv";
}

// ---------- Drehen und Einpassen ----------

static void turn_plane(const uint8_t *s, int ss, uint8_t *d, int ds, int w, int h, int e, int rot) {
    for (int y = 0; y < h; y++) {
        const uint8_t *in = s + (ptrdiff_t)y * ss;
        uint8_t *o; ptrdiff_t step;
        if (rot == 90) { o = d + (h - 1 - y) * e; step = ds; }
        else if (rot == 180) { o = d + (ptrdiff_t)(h - 1 - y) * ds + (w - 1) * e; step = -e; }
        else if (rot == 270) { o = d + (ptrdiff_t)(w - 1) * ds + y * e; step = -ds; }
        else { memcpy(d + (ptrdiff_t)y * ds, in, (size_t)w * e); continue; }
        switch (e) {
        case 1: for (int x = 0; x < w; x++, o += step) *o = in[x]; break;
        case 2: for (int x = 0; x < w; x++, o += step) *(uint16_t *)o = ((const uint16_t *)in)[x]; break;
        default: for (int x = 0; x < w; x++, o += step) *(uint32_t *)o = ((const uint32_t *)in)[x];
        }
    }
}

// Dreht ein Rechteck aus Anteilen (links, oben, rechts, unten) mit dem Bild im Uhrzeigersinn.
static void turn_box(const double *c, int rot, double *o) {
    double l = c[0], t = c[1], r = c[2], b = c[3];
    rot %= 360;
    if (rot == 90) { o[0] = 1 - b; o[1] = l; o[2] = 1 - t; o[3] = r; }
    else if (rot == 180) { o[0] = 1 - r; o[1] = 1 - b; o[2] = 1 - l; o[3] = 1 - t; }
    else if (rot == 270) { o[0] = t; o[1] = 1 - r; o[2] = b; o[3] = 1 - l; }
    else { o[0] = l; o[1] = t; o[2] = r; o[3] = b; }
}

static struct SwsContext *scaler(AVFrame *f, int w, int h, enum AVPixelFormat to, int dst_space, int threads) {
    struct SwsContext *c = sws_alloc_context();
    if (!c) return NULL;
    av_opt_set_int(c, "srcw", f->width, 0); av_opt_set_int(c, "srch", f->height, 0); av_opt_set_int(c, "src_format", f->format, 0);
    av_opt_set_int(c, "dstw", w, 0); av_opt_set_int(c, "dsth", h, 0); av_opt_set_int(c, "dst_format", to, 0);
    av_opt_set_int(c, "sws_flags", w < f->width ? SWS_AREA : SWS_BICUBIC, 0);
    av_opt_set_int(c, "threads", threads, 0);
    int guess = f->colorspace != AVCOL_SPC_UNSPECIFIED ? f->colorspace : f->height >= 720 ? AVCOL_SPC_BT709 : AVCOL_SPC_SMPTE170M;
    int full = f->color_range == AVCOL_RANGE_JPEG;
    av_opt_set_int(c, "src_range", full, 0);
    if (sws_init_context(c, NULL, NULL) < 0) { sws_freeContext(c); return NULL; }
    sws_setColorspaceDetails(c, sws_getCoefficients(guess), full, sws_getCoefficients(dst_space), 0, 0, 1 << 16, 1 << 16);
    return c;
}

static AVCodecContext *decoder(AVStream *st, int threads) {
    const AVCodec *c = avcodec_find_decoder(st->codecpar->codec_id);
    AVCodecContext *d = c ? avcodec_alloc_context3(c) : NULL;
    if (!d) return NULL;
    avcodec_parameters_to_context(d, st->codecpar);
    d->pkt_timebase = st->time_base;
    d->thread_count = threads;
    if (avcodec_open2(d, c, NULL) < 0) avcodec_free_context(&d);
    return d;
}

// HDR fuer die Anzeige auf normale Helligkeit bringen, sonst wirkt es grau und flau.
static void tame(AVFrame *f, uint8_t *to, int stride, int w, int h) {
    int pq = f->color_trc == AVCOL_TRC_SMPTE2084;
    if (!pq && f->color_trc != AVCOL_TRC_ARIB_STD_B67) return;
    float lin[256]; uint8_t out[4097];
    for (int i = 0; i < 256; i++) { // 1 ist das Weiss eines normalen Bildes (203 cd/m2)
        double v = i / 255.0;
        if (pq) { double e = pow(v, 1 / 78.84375); lin[i] = pow(FFMAX(e - 0.8359375, 0) / (18.8515625 - 18.6875 * e), 1 / 0.1593017578125) * 10000 / 203; }
        else { double e = v <= 0.5 ? v * v / 3 : (exp((v - 0.55991073) / 0.17883277) + 0.28466892) / 12; lin[i] = pow(e, 1.2) * 1000 / 203; }
    }
    for (int i = 0; i <= 4096; i++) out[i] = lrint(255 * pow(i / 4096.0, 1 / 2.2));
    int wide = f->color_primaries == AVCOL_PRI_BT2020 || f->color_primaries == AVCOL_PRI_UNSPECIFIED;
    for (int y = 0; y < h; y++) for (uint8_t *px = to + (ptrdiff_t)y * stride, *last = px + w * 4; px < last; px += 4) {
        float b = lin[px[0]], g = lin[px[1]], r = lin[px[2]];
        if (wide) {
            float R = 1.6605f * r - 0.5876f * g - 0.0728f * b, G = -0.1246f * r + 1.1329f * g - 0.0083f * b, B = -0.0182f * r - 0.1006f * g + 1.1187f * b;
            r = R; g = G; b = B;
        }
        // Bis 0,75 unveraendert, darueber sanft bis Weiss.
        float m = FFMAX3(r, g, b), k = m > 0.75f ? (1 - 0.0625f / (m - 0.5f)) / m : 1;
        px[0] = out[(int)(av_clipf(b * k, 0, 1) * 4096)]; px[1] = out[(int)(av_clipf(g * k, 0, 1) * 4096)]; px[2] = out[(int)(av_clipf(r * k, 0, 1) * 4096)];
    }
}

static int bgra(Src *s, AVFrame *f, int got, int bw, int bh, uint8_t *buf, int *ow, int *oh) {
    if (!got) { av_frame_free(&f); return -1; }
    int side = s->rot % 180 != 0;
    double sw = f->width * av_q2d(sar_of(s)), sh = f->height;
    double k = FFMIN((side ? bh : bw) / sw, (side ? bw : bh) / sh);
    k = FFMIN(k, 1);
    int w = FFMAX(2, (int)(sw * k)), h = FFMAX(2, (int)(sh * k));
    struct SwsContext *c = scaler(f, w, h, AV_PIX_FMT_BGRA, AVCOL_SPC_BT709, 1);
    uint8_t *tmp = av_malloc((size_t)w * h * 4 + 64);
    int r = -1;
    if (c && tmp) {
        uint8_t *d[4] = { tmp }; int ls[4] = { w * 4 };
        sws_scale(c, (const uint8_t *const *)f->data, f->linesize, 0, f->height, d, ls);
        tame(f, tmp, w * 4, w, h);
        *ow = side ? h : w; *oh = side ? w : h;
        turn_plane(tmp, w * 4, buf, *ow * 4, w, h, 4, s->rot);
        r = 0;
    }
    av_free(tmp);
    sws_freeContext(c);
    av_frame_free(&f);
    return r;
}

// Keyframe vor t als BGRA, hoechstens bw x bh gross. buf fasst bw * bh Pixel.
int fv_thumb(Src *s, double t, int bw, int bh, uint8_t *buf, int *ow, int *oh) {
    if (!s->tdec) {
        if (!(s->tdec = decoder(vst(s), 1))) return -1;
        s->tdec->skip_frame = AVDISCARD_NONKEY;
        s->tdec->skip_loop_filter = AVDISCARD_ALL;
    }
    avcodec_flush_buffers(s->tdec);
    AVFrame *f = av_frame_alloc();
    int r = seek(s, t), got = 0;
    for (int i = 0; r >= 0 && !got && i < 600; i++) {
        int e = next_video(s);
        if (e >= 0 && !(s->pkt->flags & AV_PKT_FLAG_KEY)) continue;
        if (avcodec_send_packet(s->tdec, e < 0 ? NULL : s->pkt) < 0 && e < 0) break;
        // Viele Dekoder geben das Bild erst heraus, wenn nichts mehr nachkommt.
        if (avcodec_receive_frame(s->tdec, f) >= 0) got = 1;
        else if (e >= 0) {
            avcodec_send_packet(s->tdec, NULL);
            got = avcodec_receive_frame(s->tdec, f) >= 0;
            if (!got) avcodec_flush_buffers(s->tdec);
        }
        if (e < 0) break;
    }
    return bgra(s, f, got, bw, bh, buf, ow, oh);
}

// Genau das Bild, das zur Zeit t zu sehen ist.
int fv_still(Src *s, double t, int bw, int bh, uint8_t *buf, int *ow, int *oh) {
    if (!s->fdec && !(s->fdec = decoder(vst(s), 0))) return -1;
    avcodec_flush_buffers(s->fdec);
    AVFrame *f = av_frame_alloc(), *best = av_frame_alloc();
    fv_key_before(s, t);
    int r = f && best ? seek(s, s->from) : -1, got = 0, done = 0;
    while (r >= 0 && !done) {
        int e = next_video(s);
        avcodec_send_packet(s->fdec, e < 0 ? NULL : s->pkt);
        while (!done && avcodec_receive_frame(s->fdec, f) >= 0) {
            if (got && secs(s, vst(s), f->best_effort_timestamp) > t + EPS) done = 1;
            else { av_frame_unref(best); av_frame_move_ref(best, f); got = 1; }
            av_frame_unref(f);
        }
        if (e < 0) break;
    }
    av_frame_free(&f);
    return bgra(s, best, got, bw, bh, buf, ow, oh);
}

// ---------- Scrubben ----------
// Dekodiert vom letzten Bild aus weiter, statt jedes Mal beim Keyframe anzufangen, merkt sich kleine Bilder fuer den
// Rueckweg und liefert unterwegs schon das naechstgelegene Bild.

typedef struct { double p, end; int w, h; uint8_t *px; } Small;
typedef struct Scrub {
    AVCodecContext *dec;
    AVFrame *prev, *hold, *f; // zuletzt herausgekommenes Bild (hold) und das davor
    double pp, hp, skipped, seeked; // Zeiten dazu, letzte ausgelassene Stelle, Ziel des letzten Sprungs
    int live, eof, bw, bh, n;
    double t, sent; int64_t sent_at; // laufender Auftrag, zuletzt gezeigtes Bild
    Small c[400]; size_t bytes;
} Scrub;
#define CACHE (256u << 20)

static void scrub_clear(Scrub *q) {
    for (int i = 0; i < q->n; i++) av_free(q->c[i].px);
    q->n = 0; q->bytes = 0;
}

static void scrub_stop(Src *s) { if (s->scrub) s->scrub->live = 0; }

static void scrub_free(Src *s) {
    Scrub *q = s->scrub;
    if (!q) return;
    scrub_clear(q);
    avcodec_free_context(&q->dec);
    av_frame_free(&q->prev); av_frame_free(&q->hold); av_frame_free(&q->f);
    av_freep(&s->scrub);
}

static Small *scrub_find(Scrub *q, double p) {
    for (int i = 0; i < q->n; i++) if (fabs(q->c[i].p - p) < EPS) return &q->c[i];
    return NULL;
}

// Merkt sich ein Bild in klein. Was am weitesten vom Ziel weg ist, fliegt zuerst raus.
static Small *scrub_keep(Src *s, AVFrame *f, double p, double end) {
    Scrub *q = s->scrub;
    Small *o = scrub_find(q, p);
    if (o) { o->end = end; return o; }
    size_t size = (size_t)q->bw * q->bh * 4;
    while (q->n && (q->n == FF_ARRAY_ELEMS(q->c) || q->bytes + size > CACHE)) {
        int weg = 0;
        for (int i = 1; i < q->n; i++) if (fabs(q->c[i].p - q->t) > fabs(q->c[weg].p - q->t)) weg = i;
        q->bytes -= (size_t)q->c[weg].w * q->c[weg].h * 4;
        av_free(q->c[weg].px);
        q->c[weg] = q->c[--q->n];
    }
    Small n = { p, end, 0, 0, av_malloc(size) };
    AVFrame *r = av_frame_clone(f);
    if (!n.px || !r || bgra(s, r, 1, q->bw, q->bh, n.px, &n.w, &n.h) < 0) { av_free(n.px); return NULL; }
    uint8_t *fit = av_realloc(n.px, (size_t)n.w * n.h * 4);
    if (fit) n.px = fit;
    q->bytes += (size_t)n.w * n.h * 4;
    q->c[q->n++] = n;
    return &q->c[q->n - 1];
}

static int scrub_show(Scrub *q, Small *m, uint8_t *buf, int *ow, int *oh, double *at) {
    if (!m) return -1;
    memcpy(buf, m->px, (size_t)m->w * m->h * 4);
    *ow = m->w; *oh = m->h; *at = q->sent = m->p; q->sent_at = av_gettime_relative();
    return 0;
}

// Liegt zwischen den beiden Zeiten ein Keyframe? Dann lohnt sich der Sprung dorthin.
static int key_between(Src *s, double a, double t) {
    AVStream *st = vst(s);
    int i = av_index_search_timestamp(st, llround((t + s->offset) / av_q2d(st->time_base)), AVSEEK_FLAG_BACKWARD);
    const AVIndexEntry *e = i >= 0 ? avformat_index_get_entry(st, i) : NULL;
    return e ? secs(s, st, e->timestamp) > a + 0.1 : t - a > 2;
}

// Bild zur Zeit t, hoechstens bw x bh gross. So oft aufrufen, bis etwas anderes als 0 oder 2 kommt:
// 1 genau dieses Bild, 2 vorerst ein Bild in der Naehe, 0 noch nichts Neues, < 0 geht nicht.
// full: kein Zwischenstand, nur das genaue Bild in dieser Groesse.
int fv_scrub(Src *s, double t, int full, int bw, int bh, uint8_t *buf, int *ow, int *oh, double *at) {
    Scrub *q = s->scrub;
    if (!q) {
        if (!(q = s->scrub = av_mallocz(sizeof *q))) return -1;
        q->dec = decoder(vst(s), FFMIN(av_cpu_count(), 8));
        q->prev = av_frame_alloc(); q->hold = av_frame_alloc(); q->f = av_frame_alloc();
        q->t = q->sent = -ENDLESS;
    }
    if (!q->dec || !q->prev || !q->hold || !q->f) return -1;
    if (!full && (bw != q->bw || bh != q->bh)) { scrub_clear(q); q->bw = bw; q->bh = bh; }
    int64_t began = av_gettime_relative();
    double len = frame_len(s), rough = FFMAX(len, 1 / 15.0);
    if (!full) {
        Small *m = NULL;
        for (int i = 0; i < q->n; i++) {
            if (q->c[i].p <= t + EPS && t + EPS < q->c[i].end) { scrub_show(q, &q->c[i], buf, ow, oh, at); q->t = t; return 1; }
            if (!m || fabs(q->c[i].p - t) < fabs(m->p - t)) m = &q->c[i];
        }
        if (t != q->t && m && fabs(m->p - t) < 0.15 && fabs(m->p - t) < fabs(q->sent - t)) {
            q->t = t;
            scrub_show(q, m, buf, ow, oh, at);
            return 2;
        }
    }
    int fresh = q->t != t;
    q->t = t;
    // Kann es von hier aus weitergehen?
    int have = q->hold->buf[0] != NULL, before = q->prev->buf[0] && q->pp <= t + EPS;
    int go = q->live && (have ? q->hp <= t + EPS || before : t >= q->seeked);
    if (fresh && go && ((have && q->hp <= t + EPS && key_between(s, q->hp, t)))) go = 0;
    if (!go) {
        static const double back[] = { 0, 1, 3, 10, 30, 120 };
        int i = 0, ok = 0;
        // Nach einem vergeblichen Anlauf weiter vorn beginnen.
        double from = t;
        for (; i <= 6 && !ok; i++) {
            from = i < 6 ? FFMAX(0, t - back[i]) : 0;
            if (seek(s, from) < 0) return -1;
            while (next_video(s) >= 0) if (s->pkt->flags & AV_PKT_FLAG_KEY) { ok = secs(s, vst(s), s->pkt->pts) <= t + EPS; break; }
            if (from <= 0) break;
        }
        if (seek(s, from) < 0) return -1;
        avcodec_flush_buffers(q->dec);
        av_frame_unref(q->prev); av_frame_unref(q->hold);
        q->live = 1; q->eof = 0; q->seeked = from; q->skipped = -ENDLESS;
    }
    int drained = 0;
    for (;;) {
        have = q->hold->buf[0] != NULL; before = q->prev->buf[0] != NULL;
        AVFrame *hit = NULL; double p = 0, end = 0;
        if (have && q->hp > t + EPS) {
            hit = before ? q->prev : q->hold; p = before ? q->pp : q->hp; end = before ? q->hp : q->hp + len;
        } else if (have && drained) { hit = q->hold; p = q->hp; end = ENDLESS; }
        if (hit) {
            if (drained) q->live = 0;
            // Davor wurden Bilder ausgelassen, weil das Ziel vorher weiter hinten lag: erst einmal reicht das hier.
            if (q->skipped > p + EPS && q->skipped + EPS >= t - 2 * len) {
                q->live = 0; q->skipped = -ENDLESS;
                if (full) return 0;
                return scrub_show(q, scrub_keep(s, hit, p, p + EPS * 2), buf, ow, oh, at) < 0 ? -1 : 2;
            }
            if (full) { *at = p; q->sent = p; return bgra(s, av_frame_clone(hit), 1, bw, bh, buf, ow, oh) < 0 ? -1 : 1; }
            return scrub_show(q, scrub_keep(s, hit, p, end), buf, ow, oh, at) < 0 ? -1 : 1;
        }
        if (drained) { q->live = 0; return -1; }
        int r = avcodec_receive_frame(q->dec, q->f);
        if (r >= 0) {
            av_frame_unref(q->prev); av_frame_move_ref(q->prev, q->hold); q->pp = q->hp;
            av_frame_move_ref(q->hold, q->f);
            q->hp = secs(s, vst(s), q->hold->best_effort_timestamp);
            if (full || q->hp > t + EPS) continue;
            int nah = t - q->hp < 2, wait = av_gettime_relative() - q->sent_at > 60000 && fabs(q->hp - t) < fabs(q->sent - t);
            if (nah || wait) {
                int known = 0;
                for (int i = 0; i < q->n && !known; i++) known = fabs(q->c[i].p - q->hp) < rough - EPS;
                Small *m = !known || wait ? scrub_keep(s, q->hold, q->hp, q->hp + len * 0.9) : NULL;
                if (wait && m) { scrub_show(q, m, buf, ow, oh, at); return 2; }
            }
        } else if (r == AVERROR_EOF) drained = 1;
        else if (!q->eof) {
            if (next_video(s) < 0) { q->eof = 1; avcodec_send_packet(q->dec, NULL); }
            else {
                double v = secs(s, vst(s), s->pkt->pts);
                // Auf dem Weg dorthin reichen die Bilder, auf denen andere aufbauen.
                int skip = v < t - 0.25;
                q->dec->skip_frame = skip ? AVDISCARD_NONREF : AVDISCARD_DEFAULT;
                if (skip) q->skipped = FFMAX(q->skipped, v);
                avcodec_send_packet(q->dec, s->pkt);
            }
        } else return -1;
        // Zwischendurch nachsehen lassen, ob es schon ein neueres Ziel gibt.
        if (av_gettime_relative() - began > 25000) return 0;
    }
}

// ---------- Export ----------

typedef struct {
    AVCodecContext *enc;
    AVAudioFifo *fifo;
    AVFrame *frame;
    int64_t total, sent; // Samples hinein und hinaus
    AVCodecContext *dec; SwrContext *swr; // wechseln mit jedem Clip
    AVChannelLayout in; int in_fmt, in_rate, started;
    uint8_t **buf; int buf_n;
} Track;

typedef struct {
    FvJob *j;
    Src **src; // je Clip, gleiche Dateien teilen sich einen
    AVFormatContext *out;
    AVPacket *pkt;
    int vout, aout[MAXA], na, acopy;
    int *extra; int nextra; // weitere Spuren der einzigen Quelle: Eingang -> Ausgang, -1 keine
    int64_t *last; double *alast;
    // Bild neu kodieren
    AVCodecContext *venc;
    int w, h, space; enum AVPixelFormat fmt;
    double W, H, cx, cy, cw, ch, z; // ganze Flaeche, Ausschnitt daraus, Verkleinerung zum Ergebnis
    double fps, due; // hoechste Bildrate, Zeit des naechsten Bildes
    int64_t rate; int arate; // feste Datenraten fuer eine Zielgroesse
    AVFrame *canvas;
    int64_t vlast;
    // GIF: erst die Farben aller Bilder sammeln, dann damit malen
    int pass;
    AVFilterGraph *graph; AVFilterContext *in, *pal, *sink;
    AVFrame *colors;
    Track tr[MAXA];
    double D, total, base; // base: schon erledigte Durchgaenge, nur fuer den Fortschritt
} Ex;

static int fail(FvJob *j, int r, const char *what) {
    if (!j->err[0]) {
        char t[AV_ERROR_MAX_STRING_SIZE] = "";
        if (r && r != -1) av_strerror(r, t, sizeof t);
        snprintf(j->err, sizeof j->err, "%s%s%s", what, t[0] ? ": " : "", t);
    }
    return r < 0 ? r : -1;
}

static int mux(Ex *x, AVPacket *p, int st, AVRational tb) {
    AVStream *o = x->out->streams[st];
    av_packet_rescale_ts(p, tb, o->time_base);
    p->stream_index = st; p->pos = -1;
    if (p->pts == AV_NOPTS_VALUE) p->pts = p->dts;
    if (p->dts == AV_NOPTS_VALUE) p->dts = p->pts;
    if (x->last[st] != AV_NOPTS_VALUE && p->dts <= x->last[st]) p->dts = x->last[st] + 1;
    if (p->pts < p->dts) p->pts = p->dts;
    x->last[st] = p->dts;
    int r = av_interleaved_write_frame(x->out, p);
    return r < 0 ? fail(x->j, r, "Schreiben") : 0;
}

static const char *const ENC[2][4] = { { "h264_nvenc", "h264_amf", "h264_mf", "h264_mf" }, { "hevc_nvenc", "hevc_amf", "hevc_mf", "hevc_mf" } };

static AVCodecContext *video_encoder(Ex *x, const char *name, int hw, AVRational fps, AVCodecParameters *like, int64_t rate) {
    const AVCodec *c = avcodec_find_encoder_by_name(name);
    AVCodecContext *e = c ? avcodec_alloc_context3(c) : NULL;
    if (!e) return NULL;
    e->width = x->w; e->height = x->h;
    e->pix_fmt = strcmp(name, "mpeg4") ? x->fmt : AV_PIX_FMT_YUV420P;
    e->time_base = (AVRational){ 1, 60000 };
    e->framerate = fps;
    e->gop_size = (int)FFMAX(12, lround(av_q2d(fps) * 2));
    if (x->rate) e->gop_size *= 2;
    e->max_b_frames = 0;
    e->bit_rate = rate;
    e->color_range = AVCOL_RANGE_MPEG;
    e->colorspace = x->space;
    e->color_primaries = like->color_primaries; e->color_trc = like->color_trc;
    e->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
    AVDictionary *o = NULL;
    if (x->rate) { // Zielgroesse: Die mittlere Datenrate zaehlt, nicht die Qualitaet
        e->rc_max_rate = rate * 3 / 2; e->rc_buffer_size = (int)FFMIN(rate * 2, INT_MAX);
        if (strstr(name, "nvenc")) {
            av_dict_set(&o, "preset", "p6", 0); av_dict_set(&o, "tune", "hq", 0); av_dict_set(&o, "rc", "vbr", 0);
            av_dict_set(&o, "multipass", "fullres", 0); av_dict_set(&o, "rc-lookahead", "20", 0); av_dict_set(&o, "spatial-aq", "1", 0);
        } else if (strstr(name, "amf")) {
            av_dict_set(&o, "usage", "transcoding", 0); av_dict_set(&o, "quality", "quality", 0); av_dict_set(&o, "rc", "vbr_peak", 0);
        } else if (strstr(name, "_mf")) {
            av_dict_set(&o, "rate_control", "pc_vbr", 0); av_dict_set(&o, "hw_encoding", hw ? "1" : "0", 0);
        } else e->thread_count = 4;
        if (x->fmt == AV_PIX_FMT_P010 && !strstr(name, "_mf")) av_dict_set(&o, "profile", "main10", 0);
    } else if (strstr(name, "nvenc")) {
        av_dict_set(&o, "preset", "p5", 0); av_dict_set(&o, "tune", "hq", 0); av_dict_set(&o, "rc", "vbr", 0);
        av_dict_set(&o, "cq", strstr(name, "hevc") ? "21" : "19", 0);
        e->bit_rate = 0; e->rc_max_rate = rate * 4; e->rc_buffer_size = FFMIN(rate * 8, INT_MAX);
        if (x->fmt == AV_PIX_FMT_P010) av_dict_set(&o, "profile", "main10", 0);
    } else if (strstr(name, "amf")) {
        av_dict_set(&o, "usage", "transcoding", 0); av_dict_set(&o, "quality", "quality", 0);
        av_dict_set(&o, "rc", "cqp", 0); av_dict_set(&o, "qp_i", "19", 0); av_dict_set(&o, "qp_p", "21", 0);
        if (x->fmt == AV_PIX_FMT_P010) av_dict_set(&o, "profile", "main10", 0);
    } else if (strstr(name, "_mf")) {
        av_dict_set(&o, "rate_control", "u_vbr", 0);
        av_dict_set(&o, "hw_encoding", hw ? "1" : "0", 0);
        e->rc_max_rate = rate * 2;
    } else {
        e->thread_count = 4;
        e->flags |= AV_CODEC_FLAG_QSCALE; e->global_quality = 2 * FF_QP2LAMBDA; e->qmin = 1;
    }
    int r = avcodec_open2(e, c, &o);
    av_dict_free(&o);
    if (r < 0) avcodec_free_context(&e);
    return e;
}

static AVFrame *new_frame(int w, int h, int fmt) {
    AVFrame *f = av_frame_alloc();
    if (!f) return NULL;
    f->width = w; f->height = h; f->format = fmt;
    if (av_frame_get_buffer(f, 64) < 0) av_frame_free(&f);
    return f;
}

static void black(AVFrame *f) {
    ptrdiff_t ls[4] = { f->linesize[0], f->linesize[1], f->linesize[2], f->linesize[3] };
    av_image_fill_black(f->data, ls, f->format, AVCOL_RANGE_MPEG, f->width, f->height);
}

// Probelauf: Liefert der Encoder wirklich Bilder? Manche melden sich an und scheitern erst dann. Merkt sich den Dateikopf.
static int trial(AVCodecContext *e, uint8_t **head, int *size) {
    AVPacket *p = av_packet_alloc();
    AVFrame *f = new_frame(e->width, e->height, e->pix_fmt);
    int got = 0;
    *head = NULL; *size = 0;
    for (int i = 0; f && p && i < 12 && !got; i++) {
        if (av_frame_make_writable(f) < 0) break;
        black(f);
        f->pts = (int64_t)i * e->time_base.den * e->framerate.den / FFMAX(1, e->framerate.num);
        if (i < 11 ? avcodec_send_frame(e, f) < 0 : avcodec_send_frame(e, NULL) < 0) break;
        if (avcodec_receive_packet(e, p) >= 0 && p->size > 0) got = 1;
    }
    if (got) {
        const AVPacketSideData *d = av_packet_side_data_get(p->side_data, p->side_data_elems, AV_PKT_DATA_NEW_EXTRADATA);
        const uint8_t *from = e->extradata_size > 0 ? e->extradata : d ? d->data : NULL;
        int n = e->extradata_size > 0 ? e->extradata_size : d ? (int)d->size : 0;
        AVBSFContext *b = NULL;
        if (!from && av_bsf_alloc(av_bsf_get_by_name("extract_extradata"), &b) >= 0) {
            avcodec_parameters_from_context(b->par_in, e);
            if (av_bsf_init(b) >= 0 && av_bsf_send_packet(b, p) >= 0 && av_bsf_receive_packet(b, p) >= 0
                && (d = av_packet_side_data_get(p->side_data, p->side_data_elems, AV_PKT_DATA_NEW_EXTRADATA))) { from = d->data; n = (int)d->size; }
        }
        if (from && (*head = av_mallocz(n + AV_INPUT_BUFFER_PADDING_SIZE))) { memcpy(*head, from, n); *size = n; }
        else got = 0;
        av_bsf_free(&b);
    }
    av_frame_free(&f);
    av_packet_free(&p);
    return got;
}

static int open_anim(Ex *x, AVCodecParameters *to);

static int open_video(Ex *x, AVCodecParameters *to) {
    Src *s = x->src[0];
    AVCodecParameters *p = vst(s)->codecpar;
    const AVPixFmtDescriptor *d = av_pix_fmt_desc_get(p->format);
    int deep = d && d->comp[0].depth > 8;
    // Ist der erste Clip HDR, muss es bei 10 Bit bleiben. Sonst darf notfalls auf 8 Bit gewechselt werden.
    FvInfo i; fv_info(s, &i);
    int side = x->j->rot % 180;
    x->W = FFALIGN(side ? i.h : i.w, 2); x->H = FFALIGN(side ? i.w : i.h, 2);
    double c[4] = { 0, 0, 1, 1 };
    if (x->j->crop[2] > x->j->crop[0] && x->j->crop[3] > x->j->crop[1]) turn_box(x->j->crop, x->j->rot, c);
    x->cx = c[0] * x->W; x->cy = c[1] * x->H;
    x->cw = FFMAX(16, (c[2] - c[0]) * x->W); x->ch = FFMAX(16, (c[3] - c[1]) * x->H);
    x->space = p->color_space != AVCOL_SPC_UNSPECIFIED && p->color_space != AVCOL_SPC_RGB ? p->color_space : p->height >= 720 ? AVCOL_SPC_BT709 : AVCOL_SPC_SMPTE170M;
    double rate_in = s->fps > 0 ? s->fps : 30, small = FFMIN(x->cw, x->ch);
    x->fps = x->j->fps > 0 && x->j->fps < rate_in - 0.01 ? x->j->fps : 0;
    if (x->j->side > 0) small = FFMIN(small, x->j->side);
    if (x->rate) {
        // Reicht die Datenmenge nicht, lieber weniger und dafuer saubere Bilder.
        double shape = FFMAX(x->cw, x->ch) / FFMIN(x->cw, x->ch);
        #define BPP(S, F) (x->rate / ((S) * (S) * shape * (F)))
        double f = x->fps ? x->fps : rate_in;
        if (f > 31 && BPP(small, f) < 0.06) x->fps = f = f > 59 && f < 61 ? rate_in / 2 : 30;
        static const int steps[] = { 1440, 1080, 720, 540, 480, 360, 240 };
        for (int q = 0; q < 7; q++) if (steps[q] < small && BPP(small, f) < 0.045) small = steps[q];
        #undef BPP
    }
    x->z = small / FFMIN(x->cw, x->ch);
    x->w = FFMAX(16, lround(x->cw * x->z / 2) * 2); x->h = FFMAX(16, lround(x->ch * x->z / 2) * 2);
    x->j->w = x->w; x->j->h = x->h;
    if (x->j->anim) return open_anim(x, to);
    AVRational fps = av_d2q(x->fps ? x->fps : rate_in, 1001000);
    // Datenrate fuer Encoder ohne Qualitaetsvorgabe: reichlich, und nie knapper als derselbe Ausschnitt im Original.
    double part = x->cw * x->ch / (x->W * x->H) * x->z * x->z;
    double px = (double)x->w * x->h * FFMIN(av_q2d(fps), 120);
    const char *force = getenv("FLICK_VIDEO_ENCODER");
    // Kleine Dateien zum Verschicken sollen ueberall laufen, dafuer ist H.264 mit 8 Bit am sichersten.
    for (int depth = x->rate && !is_hdr(p) ? 0 : deep; depth >= 0; depth--) {
        if (!depth && deep && is_hdr(p)) break;
        x->fmt = depth ? AV_PIX_FMT_P010 : AV_PIX_FMT_NV12;
        int hevc = depth || (!x->rate && (p->codec_id == AV_CODEC_ID_HEVC || p->codec_id == AV_CODEC_ID_AV1));
        for (int k = 0; k < 9; k++) {
            int h = k < 4 ? hevc : 0, n = k % 4;
            if (k >= 4 && k < 8 && !hevc) continue;
            const char *name = k == 8 ? "mpeg4" : ENC[h][n];
            if (depth && !h) continue;
            if (force && strcmp(force, name)) continue;
            if (!force && n < 2 && k < 8 && h == 0 && (x->w > 4096 || x->h > 4096)) continue;
            int64_t rate = (int64_t)FFMAX(px * (h ? 0.10 : 0.16), p->bit_rate * 1.2 * part);
            rate = x->rate ? FFMIN(x->rate, (int64_t)FFMAX3(px * 0.25, p->bit_rate * 1.5, 500000)) : av_clip64(rate, 2000000, 400000000);
            AVCodecContext *e = video_encoder(x, name, n == 2, fps, p, rate);
            if (!e) continue;
            uint8_t *head; int size;
            int ok = trial(e, &head, &size);
            avcodec_free_context(&e);
            if (ok && (x->venc = video_encoder(x, name, n == 2, fps, p, rate))) {
                avcodec_parameters_from_context(to, x->venc);
                if (!to->extradata_size) { to->extradata = head; to->extradata_size = size; head = NULL; }
                av_free(head);
                to->codec_tag = to->codec_id == AV_CODEC_ID_HEVC && strcmp(x->out->oformat->name, "matroska") ? MKTAG('h', 'v', 'c', '1') : 0;
                // Angaben zur Helligkeit bei HDR gelten weiter.
                for (int q = 0; q < p->nb_coded_side_data; q++) {
                    AVPacketSideData *o = &p->coded_side_data[q];
                    if (o->type != AV_PKT_DATA_MASTERING_DISPLAY_METADATA && o->type != AV_PKT_DATA_CONTENT_LIGHT_LEVEL) continue;
                    AVPacketSideData *nw = av_packet_side_data_new(&to->coded_side_data, &to->nb_coded_side_data, o->type, o->size, 0);
                    if (nw) memcpy(nw->data, o->data, o->size);
                }
                snprintf(x->j->enc, sizeof x->j->enc, "%s%s", name, n == 3 && k < 8 ? " (CPU)" : "");
                x->canvas = new_frame(x->w, x->h, x->fmt);
                return x->canvas ? 0 : AVERROR(ENOMEM);
            }
            av_free(head);
        }
    }
    return fail(x->j, -1, "encoder");
}

static int video_out(Ex *x, AVFrame *f);

// Baut die Kette fuer die GIF-Farben: Durchgang 1 sammelt, Durchgang 2 malt.
static int palette_graph(Ex *x) {
    avfilter_graph_free(&x->graph);
    if (!(x->graph = avfilter_graph_alloc())) return AVERROR(ENOMEM);
    char a[128];
    snprintf(a, sizeof a, "video_size=%dx%d:pix_fmt=%d:time_base=1/100:pixel_aspect=1/1", x->w, x->h, AV_PIX_FMT_BGRA);
    AVFilterContext *mid;
    int r = avfilter_graph_create_filter(&x->in, avfilter_get_by_name("buffer"), "in", a, NULL, x->graph);
    if (r >= 0) r = avfilter_graph_create_filter(&mid, avfilter_get_by_name(x->pass == 1 ? "palettegen" : "paletteuse"), "mid",
        x->pass == 1 ? "reserve_transparent=0:stats_mode=diff" : "dither=sierra2_4a:diff_mode=rectangle", NULL, x->graph);
    if (r >= 0) r = avfilter_graph_create_filter(&x->sink, avfilter_get_by_name("buffersink"), "out", NULL, NULL, x->graph);
    if (r >= 0) r = avfilter_link(x->in, 0, mid, 0);
    if (r >= 0) r = avfilter_link(mid, 0, x->sink, 0);
    if (r >= 0 && x->pass == 2) {
        snprintf(a, sizeof a, "video_size=16x16:pix_fmt=%d:time_base=1/100:pixel_aspect=1/1", AV_PIX_FMT_BGRA);
        r = avfilter_graph_create_filter(&x->pal, avfilter_get_by_name("buffer"), "pal", a, NULL, x->graph);
        if (r >= 0) r = avfilter_link(x->pal, 0, mid, 1);
    }
    if (r >= 0) r = avfilter_graph_config(x->graph, NULL);
    if (r >= 0 && x->pass == 2) {
        x->colors->pts = 0;
        r = av_buffersrc_add_frame_flags(x->pal, x->colors, AV_BUFFERSRC_FLAG_KEEP_REF);
        if (r >= 0) r = av_buffersrc_add_frame(x->pal, NULL);
    }
    return r < 0 ? fail(x->j, r, "GIF") : 0;
}

static int from_graph(Ex *x) {
    for (;;) {
        AVFrame *o = av_frame_alloc();
        if (!o) return AVERROR(ENOMEM);
        int r = av_buffersink_get_frame(x->sink, o);
        if (r < 0) { av_frame_free(&o); return r == AVERROR(EAGAIN) || r == AVERROR_EOF ? 0 : fail(x->j, r, "GIF"); }
        if (x->pass == 1) { av_frame_free(&x->colors); x->colors = o; continue; }
        r = video_out(x, o);
        av_frame_free(&o);
        if (r < 0) return r;
    }
}

static int open_anim(Ex *x, AVCodecParameters *to) {
    static const char *const name[] = { "gif", "libwebp_anim", "apng" };
    int k = x->j->anim - 1;
    const AVCodec *c = avcodec_find_encoder_by_name(name[k]);
    if (!c || !(x->venc = avcodec_alloc_context3(c))) return fail(x->j, -1, "encoder");
    AVCodecContext *e = x->venc;
    e->width = x->w; e->height = x->h;
    e->pix_fmt = k == 0 ? AV_PIX_FMT_PAL8 : k == 1 ? AV_PIX_FMT_BGRA : AV_PIX_FMT_RGB24;
    e->time_base = (AVRational){ 1, k ? 1000 : 100 }; // GIF kennt nur Hundertstel
    e->framerate = av_d2q(x->fps ? x->fps : x->src[0]->fps > 0 ? x->src[0]->fps : 30, 1001000);
    AVDictionary *o = NULL;
    if (k == 1) { av_dict_set(&o, "quality", "78", 0); av_dict_set(&o, "compression_level", "4", 0); av_dict_set(&o, "loop", "0", 0); }
    if (k == 2) { av_dict_set(&o, "pred", "mixed", 0); e->compression_level = 6; }
    int r = avcodec_open2(e, c, &o);
    av_dict_free(&o);
    if (r < 0) return fail(x->j, r, "encoder");
    x->fmt = AV_PIX_FMT_BGRA;
    if (!(x->canvas = new_frame(x->w, x->h, x->fmt))) return AVERROR(ENOMEM);
    snprintf(x->j->enc, sizeof x->j->enc, "%s", name[k]);
    if (!k) { x->pass = 1; if ((r = palette_graph(x)) < 0) return r; }
    return avcodec_parameters_from_context(to, e);
}

static int drain_video(Ex *x) {
    for (;;) {
        int r = avcodec_receive_packet(x->venc, x->pkt);
        if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) return 0;
        if (r < 0) return fail(x->j, r, "Encoder");
        if ((r = mux(x, x->pkt, x->vout, x->venc->time_base)) < 0) return r;
    }
}

typedef struct { struct SwsContext *sws; AVFrame *part; int sw, sh, sf, empty, ox, oy, cut[4]; } Fit; // cut: links, oben, rechts, unten weg

// Legt fest, welcher Teil des Bildes wohin kommt.
static int fit_frame(Ex *x, Fit *t, Src *s, AVFrame *f, int rot) {
    sws_freeContext(t->sws); av_frame_free(&t->part);
    *t = (Fit){ .sw = f->width, .sh = f->height, .sf = f->format };
    int side = rot % 180;
    double w = f->width * av_q2d(sar_of(s)), h = f->height;
    if (side) FFSWAP(double, w, h);
    double k = FFMIN(x->W / w, x->H / h), pw = w * k, ph = h * k, px = (x->W - pw) / 2, py = (x->H - ph) / 2;
    // Was vom Bild im Ausschnitt liegt, auf der ganzen Flaeche.
    double l = FFMAX(px, x->cx), o = FFMAX(py, x->cy), r = FFMIN(px + pw, x->cx + x->cw), u = FFMIN(py + ph, x->cy + x->ch);
    if (r - l < 2 || u - o < 2) { t->empty = 1; return 0; }
    double in[4] = { (l - px) / pw, (o - py) / ph, (r - px) / pw, (u - py) / ph }, b[4];
    turn_box(in, 360 - rot, b);
    t->cut[0] = lround(b[0] * f->width); t->cut[1] = lround(b[1] * f->height);
    t->cut[2] = f->width - lround(b[2] * f->width); t->cut[3] = f->height - lround(b[3] * f->height);
    int ow = av_clip(lround((r - l) * x->z / 2) * 2, 2, x->w), oh = av_clip(lround((u - o) * x->z / 2) * 2, 2, x->h);
    t->ox = av_clip(lround((l - x->cx) * x->z / 2) * 2, 0, x->w - ow); t->oy = av_clip(lround((o - x->cy) * x->z / 2) * 2, 0, x->h - oh);
    AVFrame like = *f; // nur fuer Groesse und Farbangaben
    like.width -= t->cut[0] + t->cut[2]; like.height -= t->cut[1] + t->cut[3];
    t->sws = scaler(&like, side ? oh : ow, side ? ow : oh, x->fmt, x->space, 4);
    t->part = new_frame(side ? oh : ow, side ? ow : oh, x->fmt);
    return t->sws && t->part ? 0 : AVERROR(ENOMEM);
}

// Ein Bild in die Groesse des Ergebnisses bringen, mit schwarzem Rand, wenn das Format nicht passt.
static int put_frame(Ex *x, Fit *t, Src *s, AVFrame *f, double at) {
    int rot = (s->rot + x->j->rot) % 360, side = rot % 180, r = 0;
    if (t->sw != f->width || t->sh != f->height || t->sf != f->format) if ((r = fit_frame(x, t, s, f, rot)) < 0) return fail(x->j, r, "Skalieren");
    if ((r = av_frame_make_writable(x->canvas)) < 0) return fail(x->j, r, "Skalieren");
    AVFrame *c = x->canvas;
    if (t->empty) black(c);
    else {
    r = av_frame_make_writable(t->part);
    AVFrame *cut = r >= 0 ? av_frame_clone(f) : NULL;
    if (!cut) return fail(x->j, AVERROR(ENOMEM), "Skalieren");
    cut->crop_left = t->cut[0]; cut->crop_top = t->cut[1]; cut->crop_right = t->cut[2]; cut->crop_bottom = t->cut[3];
    if ((r = av_frame_apply_cropping(cut, AV_FRAME_CROP_UNALIGNED)) >= 0) r = sws_scale_frame(t->sws, t->part, cut);
    av_frame_free(&cut);
    if (r < 0) return fail(x->j, r, "Skalieren");
    AVFrame *p = t->part;
    int pw = side ? p->height : p->width, ph = side ? p->width : p->height;
    if (x->j->anim) tame(f, p->data[0], p->linesize[0], p->width, p->height);
    int ox = t->ox, oy = t->oy, e = x->j->anim ? 4 : x->fmt == AV_PIX_FMT_P010 ? 2 : 1;
    if (pw != x->w || ph != x->h) black(c);
    turn_plane(p->data[0], p->linesize[0], c->data[0] + oy * c->linesize[0] + ox * e, c->linesize[0], p->width, p->height, e, rot);
    if (!x->j->anim) turn_plane(p->data[1], p->linesize[1], c->data[1] + oy / 2 * c->linesize[1] + ox * e, c->linesize[1], p->width / 2, p->height / 2, 2 * e, rot);
    }
    int64_t pts = llround(at * x->venc->time_base.den);
    if (x->vlast != AV_NOPTS_VALUE && pts <= x->vlast) pts = x->vlast + 1;
    AVFrame *go = c, *conv = NULL;
    if (x->venc->pix_fmt == AV_PIX_FMT_YUV420P) { // nur der Notnagel mpeg4
        if (!(conv = new_frame(x->w, x->h, AV_PIX_FMT_YUV420P))) return -1;
        av_image_copy_plane(conv->data[0], conv->linesize[0], c->data[0], c->linesize[0], x->w, x->h);
        for (int y = 0; y < x->h / 2; y++) for (int q = 0; q < x->w / 2; q++) {
            conv->data[1][y * conv->linesize[1] + q] = c->data[1][y * c->linesize[1] + 2 * q];
            conv->data[2][y * conv->linesize[2] + q] = c->data[1][y * c->linesize[1] + 2 * q + 1];
        }
        go = conv;
    }
    if (x->venc->pix_fmt == AV_PIX_FMT_RGB24) {
        if (!(conv = new_frame(x->w, x->h, AV_PIX_FMT_RGB24))) return -1;
        for (int y = 0; y < x->h; y++) {
            const uint8_t *q = c->data[0] + (ptrdiff_t)y * c->linesize[0]; uint8_t *o = conv->data[0] + (ptrdiff_t)y * conv->linesize[0];
            for (int i = 0; i < x->w; i++, q += 4, o += 3) { o[0] = q[2]; o[1] = q[1]; o[2] = q[0]; }
        }
        go = conv;
    }
    if (x->venc->flags & AV_CODEC_FLAG_QSCALE) go->quality = x->venc->global_quality;
    x->vlast = go->pts = pts;
    if (x->j->anim) go->duration = llround(x->venc->time_base.den / av_q2d(x->venc->framerate));
    if (x->pass) {
        if ((r = av_buffersrc_add_frame_flags(x->in, go, AV_BUFFERSRC_FLAG_KEEP_REF)) < 0) return fail(x->j, r, "GIF");
        return from_graph(x);
    }
    r = video_out(x, go);
    av_frame_free(&conv);
    return r;
}

static int video_out(Ex *x, AVFrame *f) {
    int r;
    while ((r = avcodec_send_frame(x->venc, f)) == AVERROR(EAGAIN)) if ((r = drain_video(x)) < 0) break;
    if (r < 0) return fail(x->j, r, "Encoder");
    return drain_video(x);
}

// Lautstaerke und Blenden. at: Stelle im Ergebnis in Samples
static void loud(Ex *x, float **d, int ch, int n, int64_t at, int rate) {
    FvJob *j = x->j;
    double g = j->gain;
    if (g == 1 && j->fade_in <= 0 && j->fade_out <= 0) return;
    for (int i = 0; i < n; i++) {
        double t = (double)(at + i) / rate, k = g;
        if (j->fade_in > 0 && t < j->fade_in) k *= sin(M_PI / 2 * t / j->fade_in);
        if (j->fade_out > 0 && x->total - t < j->fade_out) k *= sin(M_PI / 2 * FFMAX(0, x->total - t) / j->fade_out);
        for (int c = 0; c < ch; c++) d[c][i] = av_clipf(d[c][i] * (float)k, -1, 1);
    }
}

static int drain_audio(Ex *x, int i, int end) {
    Track *t = &x->tr[i];
    int size = t->enc->frame_size;
    for (;;) {
        int have = av_audio_fifo_size(t->fifo);
        if (have < size && !(end && have)) break;
        int n = FFMIN(have, size), r;
        if ((r = av_frame_make_writable(t->frame)) < 0) return r;
        t->frame->nb_samples = n;
        av_audio_fifo_read(t->fifo, (void **)t->frame->extended_data, n);
        t->frame->pts = t->sent; t->sent += n;
        if ((r = avcodec_send_frame(t->enc, t->frame)) < 0) return fail(x->j, r, "AAC");
        t->frame->nb_samples = size;
        while (avcodec_receive_packet(t->enc, x->pkt) >= 0) if ((r = mux(x, x->pkt, x->aout[i], t->enc->time_base)) < 0) return r;
    }
    if (end) {
        int r;
        avcodec_send_frame(t->enc, NULL);
        while (avcodec_receive_packet(t->enc, x->pkt) >= 0) if ((r = mux(x, x->pkt, x->aout[i], t->enc->time_base)) < 0) return r;
    }
    return 0;
}

static int room(Track *t, int n) {
    if (n <= t->buf_n) return 0;
    if (t->buf) { av_freep(&t->buf[0]); av_freep(&t->buf); }
    t->buf_n = 0;
    int r = av_samples_alloc_array_and_samples(&t->buf, NULL, t->enc->ch_layout.nb_channels, n, t->enc->sample_fmt, 0);
    if (r >= 0) t->buf_n = n;
    return r < 0 ? r : 0;
}

static int silence(Ex *x, int i, int64_t until) {
    Track *t = &x->tr[i];
    while (t->total < until) {
        int n = (int)FFMIN(until - t->total, 4096), r;
        if ((r = room(t, 4096)) < 0) return r;
        av_samples_set_silence(t->buf, 0, n, t->enc->ch_layout.nb_channels, t->enc->sample_fmt);
        if (av_audio_fifo_write(t->fifo, (void **)t->buf, n) < n) return AVERROR(ENOMEM);
        t->total += n;
        if ((r = drain_audio(x, i, 0)) < 0) return r;
    }
    return 0;
}

// Ein Stueck Ton an seine Stelle setzen. at: Zeit im Ergebnis, lo und hi: Grenzen des Clips in Samples
static int put_audio(Ex *x, int i, AVFrame *f, double at, int64_t lo, int64_t hi) {
    Track *t = &x->tr[i];
    int r;
    if (!t->swr || t->in_fmt != f->format || t->in_rate != f->sample_rate || av_channel_layout_compare(&t->in, &f->ch_layout)) {
        swr_free(&t->swr);
        r = swr_alloc_set_opts2(&t->swr, &t->enc->ch_layout, t->enc->sample_fmt, t->enc->sample_rate, &f->ch_layout, f->format, f->sample_rate, 0, NULL);
        if (r < 0 || (r = swr_init(t->swr)) < 0) return fail(x->j, r, "Ton");
        t->in_fmt = f->format; t->in_rate = f->sample_rate;
        av_channel_layout_copy(&t->in, &f->ch_layout);
    }
    int max = swr_get_out_samples(t->swr, f->nb_samples);
    int64_t pos = llround(at * t->enc->sample_rate) - swr_get_delay(t->swr, t->enc->sample_rate);
    if ((r = room(t, FFMAX(max, 4096))) < 0) return r;
    int n = swr_convert(t->swr, t->buf, t->buf_n, (const uint8_t **)f->extended_data, f->nb_samples), skip = 0;
    if (n < 0) return fail(x->j, n, "Ton");
    // Kleine Abweichungen der Zeitstempel sind normal, erst bei groesseren wird nachgestellt.
    int64_t cur = FFMAX(t->total, lo), slack = t->started ? t->enc->sample_rate / 20 : 0;
    t->total = FFMAX(t->total, 0);
    if (pos < cur - slack || (!t->started && pos < cur)) skip = (int)FFMIN(n, cur - pos);
    else if (pos > cur + slack || !t->started) {
        // silence benutzt denselben Puffer
        uint8_t *keep = NULL; int ch = t->enc->ch_layout.nb_channels, b = av_get_bytes_per_sample(t->enc->sample_fmt);
        if (pos > cur && n && !(keep = av_malloc((size_t)n * ch * b))) return AVERROR(ENOMEM);
        if (keep) for (int c = 0; c < ch; c++) memcpy(keep + (size_t)c * n * b, t->buf[c], (size_t)n * b);
        r = silence(x, i, FFMIN(pos, hi));
        if (keep) for (int c = 0; c < ch; c++) memcpy(t->buf[c], keep + (size_t)c * n * b, (size_t)n * b);
        av_free(keep);
        if (r < 0) return r;
    }
    if (n - skip > 0) t->started = 1;
    n = (int)FFMIN(n - skip, hi - t->total);
    if (n <= 0) return 0;
    uint8_t *d[AV_NUM_DATA_POINTERS];
    int b = av_get_bytes_per_sample(t->enc->sample_fmt);
    for (int c = 0; c < t->enc->ch_layout.nb_channels; c++) d[c] = t->buf[c] + (size_t)skip * b;
    loud(x, (float **)d, t->enc->ch_layout.nb_channels, n, t->total, t->enc->sample_rate);
    if (av_audio_fifo_write(t->fifo, (void **)d, n) < n) return AVERROR(ENOMEM);
    t->total += n;
    return drain_audio(x, i, 0);
}

static int open_audio(Ex *x, int i, AVCodecParameters *to) {
    Track *t = &x->tr[i];
    int ch = 0, rate = 0;
    for (int k = 0; k < x->j->n; k++) if (x->src[k]->na > i) {
        AVCodecParameters *p = x->src[k]->fmt->streams[x->src[k]->a[i]]->codecpar;
        ch = FFMAX(ch, p->ch_layout.nb_channels);
        if (!rate) rate = p->sample_rate;
    }
    t->enc = avcodec_alloc_context3(avcodec_find_encoder(AV_CODEC_ID_AAC));
    if (!t->enc) return AVERROR(ENOMEM);
    av_channel_layout_default(&t->enc->ch_layout, ch > 2 && !x->arate ? 6 : ch < 2 ? 1 : 2);
    t->enc->sample_rate = rate == 44100 ? 44100 : 48000;
    t->enc->sample_fmt = AV_SAMPLE_FMT_FLTP;
    t->enc->bit_rate = x->arate ? x->arate : 128000LL * t->enc->ch_layout.nb_channels;
    t->enc->time_base = (AVRational){ 1, t->enc->sample_rate };
    t->enc->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
    int r = avcodec_open2(t->enc, NULL, NULL);
    if (r < 0) return fail(x->j, r, "AAC");
    t->fifo = av_audio_fifo_alloc(AV_SAMPLE_FMT_FLTP, t->enc->ch_layout.nb_channels, 8192);
    t->frame = av_frame_alloc();
    if (!t->fifo || !t->frame) return AVERROR(ENOMEM);
    t->frame->nb_samples = t->enc->frame_size; t->frame->format = AV_SAMPLE_FMT_FLTP; t->frame->sample_rate = t->enc->sample_rate;
    av_channel_layout_copy(&t->frame->ch_layout, &t->enc->ch_layout);
    if ((r = av_frame_get_buffer(t->frame, 0)) < 0) return r;
    return avcodec_parameters_from_context(to, t->enc);
}

static int copy_par(Ex *x, AVStream *from, AVStream *to) {
    int r = avcodec_parameters_copy(to->codecpar, from->codecpar);
    if (r < 0) return r;
    const struct AVCodecTag *const *tags = x->out->oformat->codec_tag;
    unsigned int dummy;
    if (tags && av_codec_get_id(tags, from->codecpar->codec_tag) != from->codecpar->codec_id && av_codec_get_tag2(tags, from->codecpar->codec_id, &dummy))
        to->codecpar->codec_tag = 0;
    if (!tags) to->codecpar->codec_tag = 0;
    // Windows und Apple erwarten diese Kennung.
    if (from->codecpar->codec_id == AV_CODEC_ID_HEVC && tags && !to->codecpar->codec_tag) to->codecpar->codec_tag = MKTAG('h', 'v', 'c', '1');
    to->time_base = from->time_base;
    return 0;
}

static int streams(Ex *x) {
    FvJob *j = x->j;
    Src *s = x->src[0];
    int r, one = 1;
    for (int i = 0; i < j->n; i++) {
        one &= x->src[i] == s;
        if (!j->sound && !j->anim && is_hdr(vst(x->src[i])->codecpar) != is_hdr(vst(s)->codecpar)) return fail(j, -1, "hdr");
        if (!j->sound && !j->exact && !same_video(s, x->src[i])) return fail(j, -1, "mix");
    }
    AVStream *v = j->sound ? NULL : avformat_new_stream(x->out, NULL);
    if (!v && !j->sound) return AVERROR(ENOMEM);
    x->vout = v ? v->index : -1;
    if (!v) {
    } else if (j->exact) {
        if ((r = open_video(x, v->codecpar)) < 0) return r;
        v->time_base = x->venc->time_base;
        v->avg_frame_rate = x->venc->framerate;
    } else {
        if ((r = copy_par(x, vst(s), v)) < 0) return r;
        v->avg_frame_rate = vst(s)->avg_frame_rate;
        v->sample_aspect_ratio = vst(s)->sample_aspect_ratio;
        if (j->rot) {
            av_packet_side_data_remove(v->codecpar->coded_side_data, &v->codecpar->nb_coded_side_data, AV_PKT_DATA_DISPLAYMATRIX);
            int all = (s->rot + j->rot) % 360;
            if (all) {
                AVPacketSideData *d = av_packet_side_data_new(&v->codecpar->coded_side_data, &v->codecpar->nb_coded_side_data, AV_PKT_DATA_DISPLAYMATRIX, 36, 0);
                if (!d) return AVERROR(ENOMEM);
                av_display_rotation_set((int32_t *)d->data, all);
            }
        }
    }
    if (v) v->disposition = AV_DISPOSITION_DEFAULT;
    x->acopy = !x->arate && j->gain == 1 && j->fade_in <= 0 && j->fade_out <= 0;
    for (int i = 0; i < j->n; i++) {
        x->na = FFMAX(x->na, x->src[i]->na);
        x->acopy &= same_audio(s, x->src[i]);
    }
    if (j->mute || j->anim) x->na = 0;
    if (j->sound) { x->na = FFMIN(x->na, 1); if (!x->na) return fail(j, -1, "silent"); }
    int mkv = !strcmp(x->out->oformat->name, "matroska");
    for (int i = 0; i < x->na && x->acopy && !j->sound; i++) {
        enum AVCodecID id = s->fmt->streams[s->a[i]]->codecpar->codec_id;
        // .mov kennt fast alles, was aus einer .mov kommt.
        int own = !strcmp(x->out->oformat->name, "mov") && strstr(s->fmt->iformat->name, "mov");
        x->acopy &= mkv || own || (!strcmp(x->out->oformat->name, "webm") ? avformat_query_codec(x->out->oformat, id, FF_COMPLIANCE_NORMAL) == 1 : in_mp4(id));
    }
    for (int i = 0; i < x->na; i++) {
        AVStream *a = avformat_new_stream(x->out, NULL);
        if (!a) return AVERROR(ENOMEM);
        x->aout[i] = a->index;
        AVStream *from = s->na > i ? s->fmt->streams[s->a[i]] : NULL;
        if (x->acopy) { if ((r = copy_par(x, from, a)) < 0) return r; }
        else { if ((r = open_audio(x, i, a->codecpar)) < 0) return r; a->time_base = x->tr[i].enc->time_base; j->audio_new = 1; }
        if (from) { av_dict_copy(&a->metadata, from->metadata, 0); a->disposition = from->disposition; }
    }
    // Untertitel, Schriften: nur solange alles aus einer Datei kommt.
    if (one && !j->sound && !x->rate && !j->anim) {
        x->nextra = s->fmt->nb_streams;
        x->extra = av_malloc_array(x->nextra, sizeof *x->extra);
        if (!x->extra) return AVERROR(ENOMEM);
        for (int i = 0; i < x->nextra; i++) {
            AVStream *from = s->fmt->streams[i];
            AVCodecParameters *p = from->codecpar;
            x->extra[i] = -1;
            int att = p->codec_type == AVMEDIA_TYPE_ATTACHMENT && p->extradata_size;
            if (!att && p->codec_type != AVMEDIA_TYPE_SUBTITLE) continue;
            if (mkv ? avformat_query_codec(x->out->oformat, p->codec_id, FF_COMPLIANCE_NORMAL) == 0 && !att : p->codec_id != AV_CODEC_ID_MOV_TEXT) continue;
            AVStream *o = avformat_new_stream(x->out, NULL);
            if (!o || (r = copy_par(x, from, o)) < 0) return AVERROR(ENOMEM);
            av_dict_copy(&o->metadata, from->metadata, 0);
            o->disposition = from->disposition;
            if (!att) x->extra[i] = o->index;
        }
    }
    av_dict_copy(&x->out->metadata, s->fmt->metadata, 0);
    static const char *const drop[] = { "encoder", "major_brand", "minor_version", "compatible_brands", "DURATION" };
    for (int i = 0; i < 5; i++) av_dict_set(&x->out->metadata, drop[i], NULL, 0);
    return 0;
}

static void progress(Ex *x, double at) {
    LONG p = x->total > 0 ? (LONG)av_clip((int)((at + x->base) / x->total * 1000), 0, 999) : 0;
    if (p > *x->j->progress) *x->j->progress = p;
}

static int segment(Ex *x, int k) {
    FvJob *j = x->j;
    Src *s = x->src[k];
    double in = j->segs[k].in, out = j->segs[k].out, vend = 0;
    int r = 0, started = j->sound, count = 0, vdone = j->sound, adone[MAXA] = { 0 };
    AVCodecContext *vd = NULL;
    AVFrame *f = av_frame_alloc();
    Fit fit = { 0 };
    if (!f) return AVERROR(ENOMEM);
    AVStream *v = vst(s);
    for (unsigned i = 0; i < s->fmt->nb_streams; i++) s->fmt->streams[i]->discard = AVDISCARD_ALL;
    if (!j->sound) v->discard = AVDISCARD_DEFAULT;
    for (int i = 0; i < x->na && i < s->na; i++) s->fmt->streams[s->a[i]]->discard = AVDISCARD_DEFAULT;
    for (int i = 0; i < x->nextra; i++) if (x->extra[i] >= 0) s->fmt->streams[i]->discard = AVDISCARD_DEFAULT;
    if (j->exact && !j->sound && !(vd = decoder(v, 0))) { r = fail(j, -1, "decoder"); goto end; }
    if (!x->acopy) for (int i = 0; i < x->na && i < s->na; i++) {
        if (!(x->tr[i].dec = decoder(s->fmt->streams[s->a[i]], 1))) { r = fail(j, -1, "decoder"); goto end; }
        x->tr[i].started = 0;
    }
    // Nicht jede Datei hat ein Verzeichnis. Die Suche hat den passenden Einstieg schon gefunden.
    if (j->sound) s->from = FFMAX(0, in - 0.5); else fv_key_before(s, in);
    if ((r = seek(s, s->from)) < 0) { fail(j, r, "Springen"); goto end; }
    double fl = frame_len(s);
    for (;;) {
        if (*j->cancel) { r = AVERROR_EXIT; break; }
        av_packet_unref(s->pkt);
        int e = av_read_frame(s->fmt, s->pkt);
        if (e < 0 && e != AVERROR_EOF) { r = fail(j, e, "Lesen"); break; }
        if (e < 0) av_packet_unref(s->pkt);
        AVPacket *p = s->pkt;
        int si = e < 0 ? -1 : p->stream_index;
        AVStream *st = si >= 0 ? s->fmt->streams[si] : NULL;
        if (st && p->pts == AV_NOPTS_VALUE && !(si == s->v && j->exact)) continue;
        double t = st && p->pts != AV_NOPTS_VALUE ? secs(s, st, p->pts) : 0;
        double d = st && p->dts != AV_NOPTS_VALUE ? secs(s, st, p->dts) : t;
        int64_t shift = st ? llround((in + s->offset - x->D) / av_q2d(st->time_base)) : 0;
        if ((e < 0 || si == s->v) && !vdone) {
            if (!j->exact) {
                if (e < 0 || d >= out - EPS) vdone = 1;
                else {
                    // Bilder vor dem Keyframe, die erst nach ihm gespeichert sind, brauchen Bilder von noch frueher.
                    if (!started && p->flags & AV_PKT_FLAG_KEY && t >= in - EPS) {
                        started = 1;
                        if (k && (r = av_packet_make_writable(p)) < 0) break;
                        if (k) nals(s, p, 1);
                    }
                    if (started && t >= in - EPS && t < out - EPS) {
                        vend = FFMAX(vend, t - in + (p->duration > 0 ? p->duration * av_q2d(st->time_base) : fl));
                        progress(x, x->D + t - in);
                        // Am Anfang fehlt manchmal die Dekodierzeit, sie liegt um die Umsortierung der Bilder vor der Anzeige.
                        if (p->dts == AV_NOPTS_VALUE || t < d) p->dts = FFMIN(p->pts, llround((in + s->offset + (count - v->codecpar->video_delay) * fl) / av_q2d(st->time_base)));
                        count++;
                        p->pts -= shift; p->dts -= shift;
                        p->flags &= ~AV_PKT_FLAG_DISCARD;
                        if ((r = mux(x, p, x->vout, st->time_base)) < 0) break;
                    }
                }
            } else {
                int q = avcodec_send_packet(vd, e < 0 ? NULL : p); // beschaedigte Stellen ueberspringt der Decoder
                (void)q;
                while (!vdone && avcodec_receive_frame(vd, f) >= 0) {
                    if (f->best_effort_timestamp == AV_NOPTS_VALUE) { av_frame_unref(f); continue; }
                    double at = secs(s, v, f->best_effort_timestamp);
                    if (at >= out - EPS) vdone = 1;
                    else if (at >= in - EPS) {
                        vend = FFMAX(vend, at - in + fl);
                        progress(x, x->D + at - in);
                        started = 1;
                        if (x->fps) { // ueberzaehlige Bilder auslassen
                            double T = x->D + at - in;
                            if (T < x->due - fl * 0.5) { av_frame_unref(f); continue; }
                            while (x->due <= T + fl * 0.5) x->due += 1 / x->fps;
                        }
                        if ((r = put_frame(x, &fit, s, f, x->D + FFMAX(at - in, 0))) < 0) break;
                    }
                    av_frame_unref(f);
                }
                if (r < 0) break;
                if (e < 0) vdone = 1;
            }
        }
        if (j->sound && st) progress(x, x->D + t - in);
        for (int i = 0; i < x->na && i < s->na; i++) {
            if (si >= 0 && si != s->a[i]) continue;
            if (adone[i]) continue;
            if (x->acopy) {
                if (e < 0) { adone[i] = 1; continue; }
                double len = p->duration > 0 ? p->duration * av_q2d(st->time_base) : 0.02;
                // Der Vorlauf ganz am Anfang der Datei gehoert dazu, er wird beim Abspielen uebersprungen.
                int lead = !k && in < EPS && t < 0 && x->out->oformat->codec_tag != NULL;
                if (t + len / 2 >= out) { adone[i] = 1; continue; }
                if (!lead && (t + len / 2 < in || p->flags & AV_PKT_FLAG_DISCARD)) continue;
                double at = x->D + t - in;
                if (at < x->alast[i] - len / 2) continue;
                x->alast[i] = at + len;
                p->pts -= shift; if (p->dts != AV_NOPTS_VALUE) p->dts -= shift;
                p->flags &= ~AV_PKT_FLAG_DISCARD;
                if ((r = mux(x, p, x->aout[i], st->time_base)) < 0) break;
            } else {
                Track *a = &x->tr[i];
                if (e >= 0 && t > out + 0.5) { adone[i] = 1; continue; }
                int rate = a->enc->sample_rate;
                int64_t lo = llround(x->D * rate), hi = out >= ENDLESS ? INT64_MAX : llround((x->D + out - in) * rate);
                avcodec_send_packet(a->dec, e < 0 ? NULL : p);
                while (avcodec_receive_frame(a->dec, f) >= 0) {
                    AVStream *as = s->fmt->streams[s->a[i]];
                    double at = f->best_effort_timestamp == AV_NOPTS_VALUE ? NAN : secs(s, as, f->best_effort_timestamp);
                    if (!isnan(at) && at + (double)f->nb_samples / f->sample_rate > in) r = put_audio(x, i, f, x->D + at - in, lo, hi);
                    av_frame_unref(f);
                    if (r < 0) break;
                }
                if (e < 0) adone[i] = 1;
            }
            if (r < 0) break;
        }
        if (r < 0) break;
        if (si >= 0 && si < x->nextra && x->extra[si] >= 0 && t >= in - EPS && t < out) {
            p->pts -= shift; p->dts = p->pts;
            double left = out - t;
            if (p->duration > 0 && p->duration * av_q2d(st->time_base) > left) p->duration = (int64_t)(left / av_q2d(st->time_base));
            if ((r = mux(x, p, x->extra[si], st->time_base)) < 0) break;
        }
        int all = vdone;
        for (int i = 0; i < x->na && i < s->na; i++) all &= adone[i];
        // Spuren, die frueher aufhoeren, sollen nicht die ganze restliche Datei lesen lassen.
        if (e < 0 || all || (vdone && d > out + 3)) break;
    }
    if (r >= 0 && !started) r = fail(j, -1, "empty");
    if (r >= 0) {
        x->D += out >= ENDLESS ? vend : out - in;
        if (!x->acopy) for (int i = 0; i < x->na && r >= 0; i++) r = silence(x, i, llround(x->D * x->tr[i].enc->sample_rate));
    }
end:
    for (int i = 0; i < x->na; i++) { avcodec_free_context(&x->tr[i].dec); swr_free(&x->tr[i].swr); }
    avcodec_free_context(&vd);
    sws_freeContext(fit.sws);
    av_frame_free(&fit.part);
    av_frame_free(&f);
    return r;
}

// 0 = fertig, sonst steht der Grund in err. Bei Abbruch bleibt err leer.
int fv_export(FvJob *j) {
    Ex x = { .j = j, .vlast = AV_NOPTS_VALUE };
    int r = AVERROR(ENOMEM), opened = 0;
    j->err[0] = j->enc[0] = 0; j->audio_new = 0;
    x.src = av_calloc(j->n, sizeof *x.src);
    x.pkt = av_packet_alloc();
    if (!x.src || !x.pkt || j->n < 1) goto end;
    for (int i = 0; i < j->n; i++) {
        for (int k = 0; k < i && !x.src[i]; k++) if (!strcmp(j->segs[i].path, j->segs[k].path)) x.src[i] = x.src[k];
        if (!x.src[i]) {
            if ((r = fv_open(j->segs[i].path, &x.src[i], j->cancel)) < 0) { fail(j, r, "Lesen"); goto end; }
            fv_pick(x.src[i], j->track);
        }
        x.total += FFMIN(j->segs[i].out, x.src[i]->dur) - j->segs[i].in;
    }
    const char *ext = j->ext;
    const char *kind = j->anim ? (const char *[]){ "gif", "webp", "apng" }[j->anim - 1] : !_stricmp(ext, "m4a") ? "ipod" : !_stricmp(ext, "opus") || !_stricmp(ext, "ogg") ? "ogg" : !_stricmp(ext, "mp3") || !_stricmp(ext, "flac") ? ext : !_stricmp(ext, "mkv") || !_stricmp(ext, "mka") ? "matroska" : !_stricmp(ext, "webm") ? "webm" : !_stricmp(ext, "mov") ? "mov" : "mp4";
    if ((r = avformat_alloc_output_context2(&x.out, NULL, kind, j->target)) < 0) { fail(j, r, "Schreiben"); goto end; }
    x.out->strict_std_compliance = FF_COMPLIANCE_UNOFFICIAL;
    if (j->limit > 0 && !j->anim && j->exact && x.total > 0) {
        // Was nach Ton und Verwaltungsdaten uebrig bleibt, bekommt das Bild.
        double all = j->limit * 8.0 * 0.96 / x.total;
        int sound = 0;
        for (int i = 0; i < j->n; i++) sound |= x.src[i]->na > 0 && !j->mute;
        if (sound) x.arate = all > 1500000 ? 160000 : all > 600000 ? 128000 : all > 250000 ? 96000 : 48000;
        x.rate = (int64_t)(all - x.arate * 1.03);
        if (x.rate < 60000) { r = fail(j, -1, "tight"); goto end; }
        // Eine Tonspur reicht zum Verschicken.
        if (j->track < 0) for (int i = 0; i < j->n; i++) fv_pick(x.src[i], 0);
    }
    if ((r = streams(&x)) < 0) { fail(j, r, "Spuren"); goto end; }
    x.last = av_malloc_array(x.out->nb_streams, sizeof *x.last);
    x.alast = av_calloc(MAXA, sizeof *x.alast);
    if (!x.last || !x.alast) { r = AVERROR(ENOMEM); goto end; }
    for (unsigned i = 0; i < x.out->nb_streams; i++) x.last[i] = AV_NOPTS_VALUE;
    for (int i = 0; i < MAXA; i++) x.alast[i] = -1e9;
    if ((r = avio_open2(&x.out->pb, j->target, AVIO_FLAG_WRITE, NULL, NULL)) < 0) { fail(j, r, "Schreiben"); goto end; }
    opened = 1;
    AVDictionary *mo = NULL;
    if (x.rate) av_dict_set(&mo, "movflags", "+faststart", 0); // spielt dann schon beim Laden
    if (j->anim) av_dict_set(&mo, j->anim == 3 ? "plays" : "loop", "0", 0); // endlos
    r = avformat_write_header(x.out, &mo);
    av_dict_free(&mo);
    if (r < 0) { fail(j, r, "Schreiben"); goto end; }
    if (x.pass) { // Farben sammeln
        x.total *= 2;
        for (int i = 0; i < j->n; i++) if ((r = segment(&x, i)) < 0) goto end;
        if ((r = av_buffersrc_add_frame(x.in, NULL)) < 0 || (r = from_graph(&x)) < 0) goto end;
        if (!x.colors) { r = fail(j, -1, "empty"); goto end; }
        x.base = x.D; x.D = x.due = 0; x.vlast = AV_NOPTS_VALUE; x.pass = 2;
        if ((r = palette_graph(&x)) < 0) goto end;
    }
    for (int i = 0; i < j->n; i++) if ((r = segment(&x, i)) < 0) goto end;
    if (x.pass && ((r = av_buffersrc_add_frame(x.in, NULL)) < 0 || (r = from_graph(&x)) < 0)) goto end;
    if (x.venc) {
        avcodec_send_frame(x.venc, NULL);
        if ((r = drain_video(&x)) < 0) goto end;
    }
    if (!x.acopy) for (int i = 0; i < x.na; i++) if ((r = drain_audio(&x, i, 1)) < 0) goto end;
    if ((r = av_write_trailer(x.out)) < 0) fail(j, r, "Schreiben");
    else *j->progress = 1000;
end:
    if (x.out && opened) { int c = avio_closep(&x.out->pb); if (c < 0 && r >= 0) r = fail(j, c, "Schreiben"); }
    if (r < 0 && !*j->cancel) fail(j, r, "Export");
    if (*j->cancel) { j->err[0] = 0; r = -1; }
    for (int i = 0; i < MAXA; i++) {
        Track *t = &x.tr[i];
        avcodec_free_context(&t->enc); avcodec_free_context(&t->dec); swr_free(&t->swr);
        if (t->fifo) av_audio_fifo_free(t->fifo);
        av_frame_free(&t->frame);
        if (t->buf) { av_freep(&t->buf[0]); av_freep(&t->buf); }
        av_channel_layout_uninit(&t->in);
    }
    avcodec_free_context(&x.venc);
    av_frame_free(&x.canvas);
    av_frame_free(&x.colors);
    avfilter_graph_free(&x.graph);
    avformat_free_context(x.out);
    for (int i = 0; x.src && i < j->n; i++) {
        int first = 1;
        for (int k = 0; k < i; k++) first &= x.src[k] != x.src[i];
        if (!first) x.src[i] = NULL; // gehoert schon einem frueheren Clip
    }
    for (int i = 0; x.src && i < j->n; i++) fv_close(x.src[i]);
    av_free(x.src); av_free(x.extra); av_free(x.last); av_free(x.alast);
    av_packet_free(&x.pkt);
    return r < 0 ? r : 0;
}
