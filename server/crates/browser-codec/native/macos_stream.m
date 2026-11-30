#import <Foundation/Foundation.h>
#import <CoreVideo/CoreVideo.h>
#import <CoreMedia/CoreMedia.h>
#import <VideoToolbox/VideoToolbox.h>
#import <string.h>
#import <stdlib.h>
#import <time.h>

static int64_t monotonic_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000 + (int64_t)(ts.tv_nsec / 1000000);
}

typedef void (*VtFrameCallback)(void *ctx, const uint8_t *data, size_t len, int is_keyframe);

// Precomputed full-range [0..255] -> video-range LUTs for JFIF JPEG YCbCr -> NV12 (420v):
//   Y_video  = round(16 + Y_full  * 219 / 255)   ([16..235])
//   UV_video = round(16 + UV_full * 224 / 255)   ([16..240])
static uint8_t g_y_full_to_video[256];
static uint8_t g_uv_full_to_video[256];
static dispatch_once_t g_lut_once;

static void init_color_luts(void) {
    dispatch_once(&g_lut_once, ^{
        for (int i = 0; i < 256; i++) {
            g_y_full_to_video[i] = (uint8_t)(16 + (i * 219 + 127) / 255);
            g_uv_full_to_video[i] = (uint8_t)(16 + (i * 224 + 127) / 255);
        }
    });
}

// ============================================================================
// Apple VideoToolbox Hardware H.264 Encoder (Annex-B output, 0-frame delay)
// ============================================================================

typedef struct VtEncoder {
    VTCompressionSessionRef session;
    CVPixelBufferPoolRef nv12_pool;
    int width;
    int height;
    int applied_kbps;
    int64_t start_ms;
    int64_t last_pts_ms;
    VtFrameCallback cb;
    void *ctx;
    uint8_t *out_buf;
    size_t out_cap;
    size_t out_len;
} VtEncoder;

static void vt_buf_ensure(VtEncoder *enc, size_t extra) {
    size_t needed = enc->out_len + extra;
    if (needed <= enc->out_cap) return;
    size_t next = enc->out_cap ? enc->out_cap * 2 : 65536;
    while (next < needed) next *= 2;
    uint8_t *grown = (uint8_t *)realloc(enc->out_buf, next);
    if (!grown) return;
    enc->out_buf = grown;
    enc->out_cap = next;
}

static void vt_buf_append_start_code(VtEncoder *enc) {
    static const uint8_t sc[4] = {0, 0, 0, 1};
    vt_buf_ensure(enc, 4);
    if (enc->out_len + 4 <= enc->out_cap) {
        memcpy(enc->out_buf + enc->out_len, sc, 4);
        enc->out_len += 4;
    }
}

static void vt_buf_append(VtEncoder *enc, const uint8_t *src, size_t len) {
    if (!src || len == 0) return;
    vt_buf_ensure(enc, len);
    if (enc->out_len + len <= enc->out_cap) {
        memcpy(enc->out_buf + enc->out_len, src, len);
        enc->out_len += len;
    }
}

// ============================================================================
// H.264 SPS VUI patcher: appends bitstream_restriction_flag=1 with
// max_num_reorder_frames=0 so WebCodecs hardware decoders (prefer-hardware)
// output every frame immediately with 0-frame DPB reorder delay.
// ============================================================================

typedef struct BitReader {
    const uint8_t *data;
    size_t bits;
    size_t pos;
    int err;
} BitReader;

static uint32_t br_read_bits(BitReader *r, int n) {
    if (r->err || n < 0 || n > 32 || r->pos + (size_t)n > r->bits) {
        r->err = 1;
        return 0;
    }
    uint32_t v = 0;
    for (int i = 0; i < n; i++) {
        size_t idx = r->pos++;
        v = (v << 1) | ((r->data[idx >> 3] >> (7 - (idx & 7))) & 1u);
    }
    return v;
}

static uint32_t br_read_ue(BitReader *r) {
    int zeros = 0;
    while (!r->err && zeros < 32 && br_read_bits(r, 1) == 0) {
        zeros++;
    }
    if (r->err || zeros >= 32) {
        r->err = 1;
        return 0;
    }
    if (zeros == 0) return 0;
    uint32_t suffix = br_read_bits(r, zeros);
    return ((1u << zeros) - 1u) + suffix;
}

static void br_skip_hrd(BitReader *r) {
    uint32_t cpb_cnt_minus1 = br_read_ue(r);
    if (r->err || cpb_cnt_minus1 > 31) {
        r->err = 1;
        return;
    }
    br_read_bits(r, 8);
    for (uint32_t i = 0; i <= cpb_cnt_minus1 && !r->err; i++) {
        br_read_ue(r);
        br_read_ue(r);
        br_read_bits(r, 1);
    }
    br_read_bits(r, 20);
}

typedef struct BitWriter {
    uint8_t data[256];
    size_t pos;
    int err;
} BitWriter;

static void bw_write_bit(BitWriter *w, uint32_t bit) {
    if (w->err || w->pos >= sizeof(w->data) * 8) {
        w->err = 1;
        return;
    }
    if (bit & 1u) {
        w->data[w->pos >> 3] |= (uint8_t)(1u << (7 - (w->pos & 7)));
    }
    w->pos++;
}

static void bw_write_ue(BitWriter *w, uint32_t val) {
    uint32_t code = val + 1u;
    int bits = 0;
    uint32_t tmp = code;
    while (tmp > 1u) {
        tmp >>= 1;
        bits++;
    }
    for (int i = 0; i < bits; i++) bw_write_bit(w, 0);
    for (int i = bits; i >= 0; i--) bw_write_bit(w, (code >> i) & 1u);
}

static void vt_buf_append_sps_patched(VtEncoder *enc, const uint8_t *nal, size_t len) {
    if (!nal || len < 4 || len > 192 || (nal[0] & 0x1fu) != 7u) {
        vt_buf_append(enc, nal, len);
        return;
    }

    uint8_t rbsp[200];
    size_t rbsp_len = 0;
    for (size_t i = 1; i < len; i++) {
        if (i + 1 < len && i >= 2 && nal[i] == 0x03 && nal[i - 1] == 0x00 && nal[i - 2] == 0x00) {
            continue;
        }
        rbsp[rbsp_len++] = nal[i];
    }
    if (rbsp_len < 3) {
        vt_buf_append(enc, nal, len);
        return;
    }

    BitReader r = { rbsp, rbsp_len * 8, 0, 0 };
    uint32_t profile_idc = br_read_bits(&r, 8);
    br_read_bits(&r, 8);
    br_read_bits(&r, 8);
    br_read_ue(&r);

    if (profile_idc == 100 || profile_idc == 110 || profile_idc == 122 || profile_idc == 244 ||
        profile_idc == 44 || profile_idc == 83 || profile_idc == 86 || profile_idc == 118 ||
        profile_idc == 128 || profile_idc == 138 || profile_idc == 139 || profile_idc == 134 ||
        profile_idc == 135) {
        uint32_t chroma = br_read_ue(&r);
        if (chroma == 3) br_read_bits(&r, 1);
        br_read_ue(&r);
        br_read_ue(&r);
        br_read_bits(&r, 1);
        if (br_read_bits(&r, 1)) {
            vt_buf_append(enc, nal, len);
            return;
        }
    }

    br_read_ue(&r);
    uint32_t poc_type = br_read_ue(&r);
    if (poc_type == 0) {
        br_read_ue(&r);
    } else if (poc_type == 1) {
        br_read_bits(&r, 1);
        br_read_ue(&r);
        br_read_ue(&r);
        uint32_t n_cycle = br_read_ue(&r);
        if (n_cycle > 255) {
            vt_buf_append(enc, nal, len);
            return;
        }
        for (uint32_t i = 0; i < n_cycle && !r.err; i++) br_read_ue(&r);
    }
    uint32_t max_num_ref_frames = br_read_ue(&r);
    br_read_bits(&r, 1);
    br_read_ue(&r);
    br_read_ue(&r);
    if (!br_read_bits(&r, 1)) {
        br_read_bits(&r, 1);
    }
    br_read_bits(&r, 1);
    if (br_read_bits(&r, 1)) {
        br_read_ue(&r);
        br_read_ue(&r);
        br_read_ue(&r);
        br_read_ue(&r);
    }

    size_t vui_flag_pos = r.pos;
    uint32_t vui_present = br_read_bits(&r, 1);
    size_t copy_bits = vui_flag_pos;
    int need_vui_prefix = 1;

    if (vui_present) {
        if (br_read_bits(&r, 1)) {
            uint32_t idc = br_read_bits(&r, 8);
            if (idc == 255) {
                br_read_bits(&r, 16);
                br_read_bits(&r, 16);
            }
        }
        if (br_read_bits(&r, 1)) br_read_bits(&r, 1);
        if (br_read_bits(&r, 1)) {
            br_read_bits(&r, 4);
            if (br_read_bits(&r, 1)) br_read_bits(&r, 24);
        }
        if (br_read_bits(&r, 1)) {
            br_read_ue(&r);
            br_read_ue(&r);
        }
        if (br_read_bits(&r, 1)) {
            br_read_bits(&r, 32);
            br_read_bits(&r, 32);
            br_read_bits(&r, 1);
        }
        uint32_t nal_hrd = br_read_bits(&r, 1);
        if (nal_hrd) br_skip_hrd(&r);
        uint32_t vcl_hrd = br_read_bits(&r, 1);
        if (vcl_hrd) br_skip_hrd(&r);
        if (nal_hrd || vcl_hrd) br_read_bits(&r, 1);
        br_read_bits(&r, 1);
        copy_bits = r.pos;
        br_read_bits(&r, 1);
        need_vui_prefix = 0;
    }

    if (r.err) {
        vt_buf_append(enc, nal, len);
        return;
    }

    BitWriter w;
    memset(&w, 0, sizeof(w));
    for (size_t b = 0; b < copy_bits; b++) {
        bw_write_bit(&w, (rbsp[b >> 3] >> (7 - (b & 7))) & 1u);
    }
    if (need_vui_prefix) {
        bw_write_bit(&w, 1);
        for (int i = 0; i < 8; i++) bw_write_bit(&w, 0);
    }
    uint32_t max_ref = max_num_ref_frames > 0 ? max_num_ref_frames : 1u;
    bw_write_bit(&w, 1);
    bw_write_bit(&w, 1);
    bw_write_ue(&w, 0);
    bw_write_ue(&w, 0);
    bw_write_ue(&w, 11);
    bw_write_ue(&w, 11);
    bw_write_ue(&w, 0);       // max_num_reorder_frames = 0 (0-frame decode latency)
    bw_write_ue(&w, max_ref); // max_dec_frame_buffering
    bw_write_bit(&w, 1);
    while ((w.pos & 7u) != 0) bw_write_bit(&w, 0);

    if (w.err) {
        vt_buf_append(enc, nal, len);
        return;
    }

    uint8_t escaped[384];
    size_t out_n = 0;
    escaped[out_n++] = nal[0];
    size_t rbsp_out_bytes = w.pos >> 3;
    int zeros = 0;
    for (size_t i = 0; i < rbsp_out_bytes && out_n + 2 < sizeof(escaped); i++) {
        uint8_t byte = w.data[i];
        if (zeros == 2 && byte <= 0x03) {
            escaped[out_n++] = 0x03;
            zeros = 0;
        }
        escaped[out_n++] = byte;
        zeros = (byte == 0x00) ? (zeros + 1) : 0;
    }
    vt_buf_append(enc, escaped, out_n);
}

static void vt_output_callback(
    void *outputCallbackRefCon,
    void *sourceFrameRefCon,
    OSStatus status,
    VTEncodeInfoFlags infoFlags,
    CMSampleBufferRef sampleBuffer
) {
    (void)sourceFrameRefCon;
    (void)infoFlags;
    if (status != noErr || !sampleBuffer || !CMSampleBufferDataIsReady(sampleBuffer)) {
        return;
    }
    VtEncoder *enc = (VtEncoder *)outputCallbackRefCon;
    if (!enc || !enc->cb) return;

    int is_keyframe = 1;
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, false);
    if (attachments && CFArrayGetCount(attachments) > 0) {
        CFDictionaryRef dict = (CFDictionaryRef)CFArrayGetValueAtIndex(attachments, 0);
        if (dict) {
            CFBooleanRef notSync = (CFBooleanRef)CFDictionaryGetValue(dict, kCMSampleAttachmentKey_NotSync);
            if (notSync && CFBooleanGetValue(notSync)) {
                is_keyframe = 0;
            }
        }
    }

    enc->out_len = 0;

    // Prepend SPS (VUI-patched for 0-frame reorder) and PPS in Annex-B format on every keyframe.
    if (is_keyframe) {
        CMFormatDescriptionRef fmt = CMSampleBufferGetFormatDescription(sampleBuffer);
        if (fmt) {
            size_t ps_count = 0;
            int nal_len_size = 4;
            if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    fmt, 0, NULL, NULL, &ps_count, &nal_len_size) == noErr) {
                for (size_t i = 0; i < ps_count; i++) {
                    const uint8_t *ps_ptr = NULL;
                    size_t ps_size = 0;
                    if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                            fmt, i, &ps_ptr, &ps_size, NULL, NULL) == noErr &&
                        ps_ptr && ps_size > 0) {
                        vt_buf_append_start_code(enc);
                        if ((ps_ptr[0] & 0x1fu) == 7u) {
                            vt_buf_append_sps_patched(enc, ps_ptr, ps_size);
                        } else {
                            vt_buf_append(enc, ps_ptr, ps_size);
                        }
                    }
                }
            }
        }
    }

    CMBlockBufferRef block = CMSampleBufferGetDataBuffer(sampleBuffer);
    if (!block) return;

    size_t total_len = CMBlockBufferGetDataLength(block);
    if (total_len == 0) return;

    char *data_ptr = NULL;
    size_t length_at_offset = 0;
    uint8_t *temp_copy = NULL;
    const uint8_t *avcc = NULL;

    if (CMBlockBufferGetDataPointer(block, 0, &length_at_offset, &total_len, &data_ptr) == noErr &&
        length_at_offset == total_len && data_ptr != NULL) {
        avcc = (const uint8_t *)data_ptr;
    } else {
        temp_copy = (uint8_t *)malloc(total_len);
        if (!temp_copy) return;
        if (CMBlockBufferCopyDataBytes(block, 0, total_len, temp_copy) != noErr) {
            free(temp_copy);
            return;
        }
        avcc = temp_copy;
    }

    size_t offset = 0;
    while (offset + 4 <= total_len) {
        uint32_t nal_len =
            ((uint32_t)avcc[offset] << 24) |
            ((uint32_t)avcc[offset + 1] << 16) |
            ((uint32_t)avcc[offset + 2] << 8) |
            ((uint32_t)avcc[offset + 3]);
        offset += 4;
        if (nal_len == 0 || offset + nal_len > total_len) break;
        vt_buf_append_start_code(enc);
        vt_buf_append(enc, avcc + offset, nal_len);
        offset += nal_len;
    }

    if (temp_copy) free(temp_copy);

    if (enc->out_len > 0) {
        enc->cb(enc->ctx, enc->out_buf, enc->out_len, is_keyframe);
    }
}

void vt_encoder_set_bitrate(VtEncoder *enc, int kbps) {
    if (!enc || !enc->session) return;
    if (kbps < 300) kbps = 300;
    if (kbps > 20000) kbps = 20000;
    if (enc->applied_kbps > 0) {
        int diff = kbps - enc->applied_kbps;
        if (diff < 0) diff = -diff;
        if (diff * 25 <= enc->applied_kbps) return;
    }
    int32_t bps = kbps * 1000;
    CFNumberRef num = CFNumberCreate(NULL, kCFNumberSInt32Type, &bps);
    if (num) {
        VTSessionSetProperty(enc->session, kVTCompressionPropertyKey_AverageBitRate, num);
        CFRelease(num);
    }
    int32_t bytes_per_sec = (int32_t)(((int64_t)bps) / 4);
    double window_sec = 1.0;
    CFNumberRef lim_bytes = CFNumberCreate(NULL, kCFNumberSInt32Type, &bytes_per_sec);
    CFNumberRef lim_secs = CFNumberCreate(NULL, kCFNumberDoubleType, &window_sec);
    if (lim_bytes && lim_secs) {
        const void *vals[2] = {lim_bytes, lim_secs};
        CFArrayRef limits = CFArrayCreate(NULL, vals, 2, &kCFTypeArrayCallBacks);
        if (limits) {
            VTSessionSetProperty(enc->session, kVTCompressionPropertyKey_DataRateLimits, limits);
            CFRelease(limits);
        }
    }
    if (lim_bytes) CFRelease(lim_bytes);
    if (lim_secs) CFRelease(lim_secs);
    enc->applied_kbps = kbps;
}

VtEncoder *vt_encoder_create(int width, int height, int kbps, VtFrameCallback cb, void *ctx) {
    init_color_luts();
    width &= ~1;
    height &= ~1;
    if (width < 2 || height < 2 || !cb) return NULL;

    VtEncoder *enc = (VtEncoder *)calloc(1, sizeof(VtEncoder));
    if (!enc) return NULL;
    enc->width = width;
    enc->height = height;
    enc->cb = cb;
    enc->ctx = ctx;

    NSDictionary *encoderSpec = @{
        (__bridge NSString *)kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: @YES,
    };
    OSStatus st = VTCompressionSessionCreate(
        NULL,
        width,
        height,
        kCMVideoCodecType_H264,
        (__bridge CFDictionaryRef)encoderSpec,
        NULL,
        NULL,
        vt_output_callback,
        enc,
        &enc->session
    );
    if (st != noErr || !enc->session) {
        free(enc);
        return NULL;
    }

    VTSessionSetProperty(enc->session, kVTCompressionPropertyKey_RealTime, kCFBooleanTrue);
    VTSessionSetProperty(enc->session, kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse);
    VTSessionSetProperty(enc->session, kVTCompressionPropertyKey_AllowOpenGOP, kCFBooleanFalse);
    VTSessionSetProperty(enc->session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_Main_AutoLevel);
    VTSessionSetProperty(enc->session, kVTCompressionPropertyKey_H264EntropyMode, kVTH264EntropyMode_CABAC);

    int32_t max_delay = 1;
    CFNumberRef delay_num = CFNumberCreate(NULL, kCFNumberSInt32Type, &max_delay);
    if (delay_num) {
        VTSessionSetProperty(enc->session, kVTCompressionPropertyKey_MaxFrameDelayCount, delay_num);
        CFRelease(delay_num);
    }
    enc->start_ms = monotonic_ms();
    enc->last_pts_ms = -1;

    int32_t max_gop = 0;
    CFNumberRef gop_num = CFNumberCreate(NULL, kCFNumberSInt32Type, &max_gop);
    if (gop_num) {
        VTSessionSetProperty(enc->session, kVTCompressionPropertyKey_MaxKeyFrameInterval, gop_num);
        CFRelease(gop_num);
    }
    int32_t fps = 60;
    CFNumberRef fps_num = CFNumberCreate(NULL, kCFNumberSInt32Type, &fps);
    if (fps_num) {
        VTSessionSetProperty(enc->session, kVTCompressionPropertyKey_ExpectedFrameRate, fps_num);
        CFRelease(fps_num);
    }
    // Tag BT.601 YCbCr matrix (matching JFIF JPEG) + sRGB/BT.709 primaries and
    // feed Apple Silicon's native BiPlanarVideoRange (420v) pool with LUT-scaled levels.
    VTSessionSetProperty(enc->session, kVTCompressionPropertyKey_ColorPrimaries, kCVImageBufferColorPrimaries_ITU_R_709_2);
    VTSessionSetProperty(enc->session, kVTCompressionPropertyKey_TransferFunction, kCVImageBufferTransferFunction_ITU_R_709_2);
    VTSessionSetProperty(enc->session, kVTCompressionPropertyKey_YCbCrMatrix, kCVImageBufferYCbCrMatrix_ITU_R_601_4);

    vt_encoder_set_bitrate(enc, kbps);
    VTCompressionSessionPrepareToEncodeFrames(enc->session);

    NSDictionary *pbAttrs = @{
        (__bridge NSString *)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
        (__bridge NSString *)kCVPixelBufferWidthKey: @(width),
        (__bridge NSString *)kCVPixelBufferHeightKey: @(height),
        (__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey: @{},
    };
    CVPixelBufferPoolCreate(NULL, NULL, (__bridge CFDictionaryRef)pbAttrs, &enc->nv12_pool);

    return enc;
}

static CVPixelBufferRef vt_alloc_nv12(VtEncoder *enc) {
    CVPixelBufferRef pb = NULL;
    CVReturn cr;
    if (enc->nv12_pool) {
        cr = CVPixelBufferPoolCreatePixelBuffer(NULL, enc->nv12_pool, &pb);
    } else {
        cr = CVPixelBufferCreate(
            NULL, enc->width, enc->height,
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, NULL, &pb
        );
    }
    return (cr == kCVReturnSuccess) ? pb : NULL;
}

// Fast single-pass interleaved full-range BT.601 YCbCr (from zune-jpeg) ->
// limited-range NV12 (420v) IOSurface -> VideoToolbox hardware H.264.
int vt_encoder_encode_ycbcr(
    VtEncoder *enc,
    const uint8_t *ycbcr,
    int src_width,
    int force_keyframe
) {
    if (!enc || !enc->session || !ycbcr || src_width < enc->width) return -1;
    CVPixelBufferRef pb = vt_alloc_nv12(enc);
    if (!pb) return -2;

    const uint8_t *y_lut = g_y_full_to_video;
    const uint8_t *uv_lut = g_uv_full_to_video;

    CVPixelBufferLockBaseAddress(pb, 0);
    uint8_t *dst_y = (uint8_t *)CVPixelBufferGetBaseAddressOfPlane(pb, 0);
    size_t dst_sy = CVPixelBufferGetBytesPerRowOfPlane(pb, 0);
    uint8_t *dst_uv = (uint8_t *)CVPixelBufferGetBaseAddressOfPlane(pb, 1);
    size_t dst_suv = CVPixelBufferGetBytesPerRowOfPlane(pb, 1);

    int w = enc->width;
    int h = enc->height;
    size_t src_stride = (size_t)src_width * 3;
    for (int row = 0; row < h; row++) {
        const uint8_t *s = ycbcr + (size_t)row * src_stride;
        uint8_t *dy = dst_y + (size_t)row * dst_sy;
        if ((row & 1) == 0) {
            uint8_t *duv = dst_uv + (size_t)(row >> 1) * dst_suv;
            for (int x = 0; x < w; x += 2) {
                dy[x] = y_lut[s[0]];
                dy[x + 1] = y_lut[s[3]];
                duv[x] = uv_lut[s[1]];
                duv[x + 1] = uv_lut[s[2]];
                s += 6;
            }
        } else {
            for (int x = 0; x < w; x++) {
                dy[x] = y_lut[s[0]];
                s += 3;
            }
        }
    }
    CVPixelBufferUnlockBaseAddress(pb, 0);

    int64_t pts_ms = monotonic_ms() - enc->start_ms;
    if (pts_ms <= enc->last_pts_ms) pts_ms = enc->last_pts_ms + 1;
    enc->last_pts_ms = pts_ms;
    CMTime pts = CMTimeMake(pts_ms, 1000);
    NSDictionary *frameProps = force_keyframe
        ? @{ (__bridge NSString *)kVTEncodeFrameOptionKey_ForceKeyFrame: @YES }
        : nil;
    VTEncodeInfoFlags flags = 0;
    OSStatus st = VTCompressionSessionEncodeFrame(
        enc->session,
        pb,
        pts,
        kCMTimeInvalid,
        (__bridge CFDictionaryRef)frameProps,
        NULL,
        &flags
    );
    if (st == noErr) {
        st = VTCompressionSessionCompleteFrames(enc->session, pts);
    }
    CVPixelBufferRelease(pb);
    return (int)st;
}

void vt_encoder_destroy(VtEncoder *enc) {
    if (!enc) return;
    if (enc->session) {
        VTCompressionSessionInvalidate(enc->session);
        CFRelease(enc->session);
        enc->session = NULL;
    }
    if (enc->nv12_pool) {
        CVPixelBufferPoolRelease(enc->nv12_pool);
        enc->nv12_pool = NULL;
    }
    free(enc->out_buf);
    free(enc);
}
