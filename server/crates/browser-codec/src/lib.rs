//! Hot-path JPEG -> YCbCr/I420 conversion and native H.264 encoding.
//!
//! Kept in its own path crate so `[profile.dev.package.squire-browser-codec]`
//! builds at `opt-level = 3` even during `pnpm run dev`, preventing `-O0`
//! pixel-packing loops from turning 2 ms JPEG decoding into 40-300 ms stalls.
#[cfg(target_os = "macos")]
pub mod macos;

use openh264::{
    encoder::{
        BitRate, Complexity, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, QpRange,
        RateControlMode, UsageType,
    },
    formats::YUVSource,
    OpenH264API,
};
use openh264_sys2::{
    SBitrateInfo, ENCODER_OPTION_BITRATE, ENCODER_OPTION_MAX_BITRATE, ENCODER_OPTION_TRACE_LEVEL,
    SPATIAL_LAYER_0, WELS_LOG_QUIET,
};
use std::os::raw::{c_int, c_void};
use zune_core::{colorspace::ColorSpace, options::DecoderOptions};
use zune_jpeg::JpegDecoder;

/// Compile-time full-range [0..255] -> video-range [16..235] luma LUT.
const Y_FULL_TO_VIDEO: [u8; 256] = {
    let mut lut = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        lut[i] = (16 + (i * 219 + 127) / 255) as u8;
        i += 1;
    }
    lut
};

/// Compile-time full-range [0..255] -> video-range [16..240] chroma LUT.
const UV_FULL_TO_VIDEO: [u8; 256] = {
    let mut lut = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        lut[i] = (16 + (i * 224 + 127) / 255) as u8;
        i += 1;
    }
    lut
};

/// Decodes a JPEG into a caller-owned interleaved YCbCr scratch buffer.
pub fn decode_jpeg_ycbcr_into(
    jpeg: &[u8],
    scratch: &mut Vec<u8>,
) -> Result<(usize, usize, usize), String> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::YCbCr);
    let mut decoder = JpegDecoder::new_with_options(std::io::Cursor::new(jpeg), options);
    decoder
        .decode_headers()
        .map_err(|error| format!("jpeg header failed: {error:?}"))?;
    let (src_w, src_h) = decoder
        .dimensions()
        .ok_or_else(|| "jpeg missing dimensions".to_string())?;
    if src_w < 2 || src_h < 2 {
        return Err("jpeg dimensions too small".into());
    }
    let needed = decoder
        .output_buffer_size()
        .ok_or_else(|| "jpeg output size unavailable".to_string())?;
    if scratch.len() < needed {
        scratch.resize(needed, 0);
    }
    decoder
        .decode_into(&mut scratch[..needed])
        .map_err(|error| format!("jpeg decode failed: {error:?}"))?;
    Ok((src_w & !1, src_h & !1, src_w))
}

/// Reusable planar I420 frame buffer (even dimensions required by H.264).
/// Does not own the interleaved YCbCr decode scratch buffer so double-buffered
/// pipelines only allocate one scratch buffer on the decode thread.
pub struct I420Buf {
    w: usize,
    h: usize,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

impl I420Buf {
    pub fn new(w: usize, h: usize) -> Self {
        let w = (w & !1).max(2);
        let h = (h & !1).max(2);
        Self {
            w,
            h,
            y: vec![16; w * h],
            u: vec![128; (w / 2) * (h / 2)],
            v: vec![128; (w / 2) * (h / 2)],
        }
    }

    pub fn width(&self) -> usize {
        self.w
    }

    pub fn height(&self) -> usize {
        self.h
    }

    fn ensure_size(&mut self, w: usize, h: usize) {
        let w = (w & !1).max(2);
        let h = (h & !1).max(2);
        let y_len = w * h;
        let uv_len = (w / 2) * (h / 2);
        if self.w == w
            && self.h == h
            && self.y.len() == y_len
            && self.u.len() == uv_len
            && self.v.len() == uv_len
        {
            return;
        }
        self.w = w;
        self.h = h;
        self.y.resize(y_len, 16);
        self.u.resize(uv_len, 128);
        self.v.resize(uv_len, 128);
    }

    /// Packs interleaved full-range BT.601 YCbCr into limited-range planar I420.
    pub fn pack_from_ycbcr(&mut self, ycbcr: &[u8], w: usize, h: usize, src_w: usize) {
        let w = (w & !1).max(2);
        let h = (h & !1).max(2);
        self.ensure_size(w, h);
        let cw = w / 2;
        let stride = src_w * 3;
        for row in 0..h {
            let src_row = &ycbcr[row * stride..row * stride + w * 3];
            let y_row = &mut self.y[row * w..(row + 1) * w];
            if row & 1 == 0 {
                let u_row = &mut self.u[(row / 2) * cw..(row / 2 + 1) * cw];
                let v_row = &mut self.v[(row / 2) * cw..(row / 2 + 1) * cw];
                let (src_pairs, _) = src_row.as_chunks::<6>();
                let (y_pairs, _) = y_row.as_chunks_mut::<2>();
                for ((src_pair, y_pair), (u_dst, v_dst)) in src_pairs
                    .iter()
                    .zip(y_pairs.iter_mut())
                    .zip(u_row.iter_mut().zip(v_row.iter_mut()))
                {
                    y_pair[0] = Y_FULL_TO_VIDEO[src_pair[0] as usize];
                    y_pair[1] = Y_FULL_TO_VIDEO[src_pair[3] as usize];
                    *u_dst = UV_FULL_TO_VIDEO[src_pair[1] as usize];
                    *v_dst = UV_FULL_TO_VIDEO[src_pair[2] as usize];
                }
            } else {
                let (src_pixels, _) = src_row.as_chunks::<3>();
                for (src_px, y_dst) in src_pixels.iter().zip(y_row.iter_mut()) {
                    *y_dst = Y_FULL_TO_VIDEO[src_px[0] as usize];
                }
            }
        }
    }

    /// Decodes a JPEG into planar limited-range I420 using a caller-owned scratch buffer.
    pub fn fill_from_jpeg_with_scratch(
        &mut self,
        jpeg: &[u8],
        scratch: &mut Vec<u8>,
    ) -> Result<(usize, usize), String> {
        let (w, h, src_w) = decode_jpeg_ycbcr_into(jpeg, scratch)?;
        self.pack_from_ycbcr(scratch, w, h, src_w);
        Ok((w, h))
    }
}

impl YUVSource for I420Buf {
    fn dimensions(&self) -> (usize, usize) {
        (self.w, self.h)
    }
    fn strides(&self) -> (usize, usize, usize) {
        (self.w, self.w / 2, self.w / 2)
    }
    fn y(&self) -> &[u8] {
        &self.y
    }
    fn u(&self) -> &[u8] {
        &self.u
    }
    fn v(&self) -> &[u8] {
        &self.v
    }
}

/// Cisco OpenH264 real-time encoder with dynamic bitrate updates.
pub struct OpenH264Encoder {
    enc: Option<Encoder>,
    width: usize,
    height: usize,
    applied_kbps: u32,
    threads: u16,
}

impl OpenH264Encoder {
    pub fn new() -> Self {
        Self {
            enc: None,
            width: 0,
            height: 0,
            applied_kbps: 0,
            threads: 1,
        }
    }

    fn ensure_open(
        &mut self,
        width: usize,
        height: usize,
        target_kbps: u32,
    ) -> Result<bool, String> {
        if self.enc.is_some() && self.width == width && self.height == height {
            return Ok(false);
        }
        let kbps = target_kbps.clamp(300, 12_000);
        // `CameraVideoRealTime` + `Complexity::Low` + `RateControlMode::Bitrate` stays fast
        // (~4-11 ms/frame) during full-screen 60 Hz scrolling; the 150 ms paintover pass
        // sharpens text once motion settles.
        let config = EncoderConfig::new()
            .usage_type(UsageType::CameraVideoRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .bitrate(BitRate::from_bps(kbps * 1000))
            .max_frame_rate(FrameRate::from_hz(60.0))
            .complexity(Complexity::Low)
            .qp(QpRange::new(18, 38))
            .scene_change_detect(false)
            .background_detection(false)
            .adaptive_quantization(false)
            .num_threads(self.threads)
            .intra_frame_period(IntraFramePeriod::from_num_frames(0))
            .skip_frames(false);
        let mut enc = Encoder::with_api_config(OpenH264API::from_source(), config)
            .map_err(|error| format!("openh264 init failed: {error}"))?;
        let mut quiet: c_int = WELS_LOG_QUIET as c_int;
        unsafe {
            enc.raw_api().set_option(
                ENCODER_OPTION_TRACE_LEVEL,
                &mut quiet as *mut c_int as *mut c_void,
            );
        }
        self.enc = Some(enc);
        self.width = width;
        self.height = height;
        self.applied_kbps = kbps;
        Ok(true)
    }

    fn apply_bitrate(&mut self, target_kbps: u32) {
        let kbps = target_kbps.clamp(300, 12_000);
        let diff = (kbps as f64 - self.applied_kbps as f64).abs();
        if self.applied_kbps > 0 && diff <= self.applied_kbps as f64 * 0.04 {
            return;
        }
        let Some(enc) = self.enc.as_mut() else {
            return;
        };
        let bps = (kbps as i32).saturating_mul(1000);
        let max_bps = (kbps.saturating_mul(5) / 4).min(15_000) as i32 * 1000;
        let mut max_info = SBitrateInfo {
            iLayer: SPATIAL_LAYER_0,
            iBitrate: max_bps.max(bps),
        };
        let mut tgt_info = SBitrateInfo {
            iLayer: SPATIAL_LAYER_0,
            iBitrate: bps,
        };
        unsafe {
            enc.raw_api().set_option(
                ENCODER_OPTION_MAX_BITRATE,
                &mut max_info as *mut SBitrateInfo as *mut c_void,
            );
            enc.raw_api().set_option(
                ENCODER_OPTION_BITRATE,
                &mut tgt_info as *mut SBitrateInfo as *mut c_void,
            );
        }
        self.applied_kbps = kbps;
    }

    pub fn encode(
        &mut self,
        yuv: &I420Buf,
        force_idr: bool,
        target_kbps: u32,
    ) -> Result<(bool, Vec<u8>), String> {
        let reopened = self.ensure_open(yuv.w, yuv.h, target_kbps)?;
        self.apply_bitrate(target_kbps);
        let enc = self.enc.as_mut().expect("encoder opened");
        if force_idr && !reopened {
            enc.force_intra_frame();
        }
        let bitstream = enc
            .encode(yuv)
            .map_err(|error| format!("openh264 encode failed: {error}"))?;
        let keyframe = matches!(
            bitstream.frame_type(),
            openh264::encoder::FrameType::IDR | openh264::encoder::FrameType::I
        );
        Ok((keyframe, bitstream.to_vec()))
    }
}

impl Default for OpenH264Encoder {
    fn default() -> Self {
        Self::new()
    }
}
