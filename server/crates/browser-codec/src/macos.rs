//! Safe Rust bindings to Apple VideoToolbox hardware H.264 encoder.
use std::ffi::{c_int, c_void};

#[repr(C)]
struct VtEncoderRaw {
    _opaque: [u8; 0],
}

type VtFrameCb = unsafe extern "C" fn(*mut c_void, *const u8, usize, c_int);

extern "C" {
    fn vt_encoder_create(
        width: c_int,
        height: c_int,
        kbps: c_int,
        cb: VtFrameCb,
        ctx: *mut c_void,
    ) -> *mut VtEncoderRaw;
    fn vt_encoder_set_bitrate(enc: *mut VtEncoderRaw, kbps: c_int);
    fn vt_encoder_encode_ycbcr(
        enc: *mut VtEncoderRaw,
        ycbcr: *const u8,
        src_width: c_int,
        force_keyframe: c_int,
    ) -> c_int;
    fn vt_encoder_destroy(enc: *mut VtEncoderRaw);
}

struct VtSink {
    bytes: Vec<u8>,
    keyframe: bool,
}

unsafe extern "C" fn vt_trampoline(ctx: *mut c_void, data: *const u8, len: usize, is_key: c_int) {
    let sink = &mut *(ctx as *mut VtSink);
    sink.bytes.clear();
    if !data.is_null() && len > 0 {
        sink.bytes
            .extend_from_slice(std::slice::from_raw_parts(data, len));
    }
    sink.keyframe = is_key != 0;
}

/// Hardware-accelerated H.264 encoder using Apple VideoToolbox (`~3-4 ms/frame`).
pub struct VideoToolboxEncoder {
    raw: *mut VtEncoderRaw,
    sink: Box<VtSink>,
    width: usize,
    height: usize,
}

unsafe impl Send for VideoToolboxEncoder {}

impl VideoToolboxEncoder {
    pub fn new() -> Self {
        Self {
            raw: std::ptr::null_mut(),
            sink: Box::new(VtSink {
                bytes: Vec::with_capacity(65_536),
                keyframe: false,
            }),
            width: 0,
            height: 0,
        }
    }

    fn ensure_open(
        &mut self,
        width: usize,
        height: usize,
        target_kbps: u32,
    ) -> Result<bool, String> {
        let w = width & !1;
        let h = height & !1;
        if !self.raw.is_null() && self.width == w && self.height == h {
            return Ok(false);
        }
        if !self.raw.is_null() {
            unsafe { vt_encoder_destroy(self.raw) };
            self.raw = std::ptr::null_mut();
        }
        let sink_ptr: *mut VtSink = &mut *self.sink;
        let raw = unsafe {
            vt_encoder_create(
                w as c_int,
                h as c_int,
                target_kbps.clamp(300, 20_000) as c_int,
                vt_trampoline,
                sink_ptr as *mut c_void,
            )
        };
        if raw.is_null() {
            return Err("VideoToolbox encoder creation failed".into());
        }
        self.raw = raw;
        self.width = w;
        self.height = h;
        Ok(true)
    }

    /// Fast single-pass interleaved YCbCr -> NV12 IOSurface -> VideoToolbox H.264.
    pub fn encode_ycbcr(
        &mut self,
        ycbcr: &[u8],
        width: usize,
        height: usize,
        src_width: usize,
        force_idr: bool,
        target_kbps: u32,
    ) -> Result<(bool, Vec<u8>), String> {
        let w = width & !1;
        let h = height & !1;
        if src_width < w || ycbcr.len() < src_width.saturating_mul(h).saturating_mul(3) {
            return Err("ycbcr buffer too small".into());
        }
        let reopened = self.ensure_open(w, h, target_kbps)?;
        unsafe {
            vt_encoder_set_bitrate(self.raw, target_kbps.clamp(300, 20_000) as c_int);
        }
        self.sink.bytes.clear();
        self.sink.keyframe = false;
        let rc = unsafe {
            vt_encoder_encode_ycbcr(
                self.raw,
                ycbcr.as_ptr(),
                src_width as c_int,
                if force_idr || reopened { 1 } else { 0 },
            )
        };
        if rc != 0 {
            return Err(format!("VideoToolbox encode failed: OSStatus {rc}"));
        }
        let mut out = Vec::with_capacity(self.sink.bytes.len().max(16_384));
        std::mem::swap(&mut out, &mut self.sink.bytes);
        Ok((self.sink.keyframe, out))
    }
}

impl Default for VideoToolboxEncoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for VideoToolboxEncoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { vt_encoder_destroy(self.raw) };
            self.raw = std::ptr::null_mut();
        }
    }
}
