//! Native browser video pipeline:
//! - macOS: CDP screencast -> `zune-jpeg` -> Apple VideoToolbox hardware H.264
//!   (single-pass NV12 + BT.601 LUT + SPS VUI 0-frame reorder patch, ~3-4 ms).
//! - Linux / Windows / Android: CDP screencast -> `zune-jpeg` -> planar I420
//!   (BT.601 limited-range LUT) -> Cisco OpenH264 (`CameraVideoRealTime`,
//!   ~4-11 ms, 55-60 FPS on low-RAM VMs).
//!
//! Uses a 2-stage pipeline (decode thread + encode thread swapping reusable
//! buffers) to overlap JPEG decode with H.264 encode for higher throughput,
//! plus a 150 ms settled paintover pass to sharpen text once motion stops.
use crate::browser_media::{Codec, MediaFrame};
use bytes::Bytes;
use squire_browser_codec::{decode_jpeg_ycbcr_into, I420Buf, OpenH264Encoder};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::broadcast;

/// Delay after motion stops before sending one crisp paintover pass.
const PAINTOVER_DELAY: Duration = Duration::from_millis(150);
/// Maximum bitrate boost during a paintover sharpening pass (kbps).
const PAINTOVER_BOOST_CAP_KBPS: u32 = 10_000;
/// Cap software motion bitrate so OpenH264 stays fast during 60 FPS scroll.
const SOFTWARE_MOTION_CAP_KBPS: u32 = 4_500;
/// Hardware encoders (VideoToolbox) handle high motion bitrates at ~3-4 ms.
const HARDWARE_MOTION_CAP_KBPS: u32 = 8_000;
/// Broadcast channel depth per tab (~1-2 s of frames).
const BROADCAST_CAP: usize = 64;
/// Default starting bitrate cap (kbps) before `RateCtl` updates it.
const DEFAULT_TARGET_KBPS: u32 = 3_000;

/// One encoded H.264 Annex-B video frame ready to ship to viewers.
pub(crate) struct EncodedVideoFrame {
    pub id: u32,
    pub keyframe: bool,
    pub paintover: bool,
    pub geometry_epoch: u32,
    pub css_width: u16,
    pub css_height: u16,
    pub pixel_width: u16,
    pub pixel_height: u16,
    pub bytes: Bytes,
}

/// Platform H.264 encoder: VideoToolbox HW on macOS, OpenH264 elsewhere.
enum PlatformEncoder {
    #[cfg(target_os = "macos")]
    VideoToolbox(squire_browser_codec::macos::VideoToolboxEncoder),
    OpenH264(Box<OpenH264Encoder>),
}

impl PlatformEncoder {
    fn new() -> Self {
        #[cfg(target_os = "macos")]
        if std::env::var("SQUIRE_DISABLE_VIDEOTOOLBOX").as_deref() != Ok("1") {
            return Self::VideoToolbox(squire_browser_codec::macos::VideoToolboxEncoder::new());
        }
        Self::OpenH264(Box::new(OpenH264Encoder::new()))
    }

    fn is_hardware(&self) -> bool {
        #[cfg(target_os = "macos")]
        if matches!(self, Self::VideoToolbox(_)) {
            return true;
        }
        false
    }

    fn label(&self) -> &'static str {
        match self {
            #[cfg(target_os = "macos")]
            Self::VideoToolbox(_) => "screencast-vt",
            Self::OpenH264(_) => "screencast-openh264",
        }
    }

    fn encode_decoded(
        &mut self,
        buf: &mut DecodedFrame,
        force_idr: bool,
        target_kbps: u32,
        ycbcr_only_flag: &AtomicBool,
    ) -> Result<(bool, Vec<u8>), String> {
        match self {
            #[cfg(target_os = "macos")]
            Self::VideoToolbox(vt) => match vt.encode_ycbcr(
                &buf.ycbcr,
                buf.pixel_width as usize,
                buf.pixel_height as usize,
                buf.src_width,
                force_idr,
                target_kbps,
            ) {
                Ok(out) => Ok(out),
                Err(error) => {
                    tracing::warn!(
                        "VideoToolbox encode failed ({error}); falling back to OpenH264"
                    );
                    *self = Self::OpenH264(Box::new(OpenH264Encoder::new()));
                    ycbcr_only_flag.store(false, Ordering::Release);
                    self.encode_decoded(buf, true, target_kbps, ycbcr_only_flag)
                }
            },
            Self::OpenH264(enc) => {
                let _ = ycbcr_only_flag;
                if buf.ycbcr_only {
                    buf.yuv.pack_from_ycbcr(
                        &buf.ycbcr,
                        buf.pixel_width as usize,
                        buf.pixel_height as usize,
                        buf.src_width,
                    );
                    buf.ycbcr_only = false;
                    buf.ycbcr = Vec::new();
                }
                enc.encode(&buf.yuv, force_idr, target_kbps)
            }
        }
    }
}

/// Reusable decoded pixel buffer handed between Stage 1 (JPEG decode) and
/// Stage 2 (H.264 encode) by double-buffer swap (zero per-frame allocation).
/// On Linux/OpenH264, `ycbcr` stays empty (0 bytes) because `decode_loop` owns
/// a single thread-local scratch buffer.
struct DecodedFrame {
    yuv: I420Buf,
    ycbcr: Vec<u8>,
    src_width: usize,
    ycbcr_only: bool,
    geometry_epoch: u32,
    css_width: u16,
    css_height: u16,
    pixel_width: u16,
    pixel_height: u16,
}

impl DecodedFrame {
    fn new() -> Self {
        Self {
            yuv: I420Buf::new(2, 2),
            ycbcr: Vec::new(),
            src_width: 2,
            ycbcr_only: false,
            geometry_epoch: 0,
            css_width: 2,
            css_height: 2,
            pixel_width: 2,
            pixel_height: 2,
        }
    }
}

#[derive(Default)]
struct Mailbox {
    latest: Option<Arc<MediaFrame>>,
    received: u32,
    dropped: u32,
    stopped: bool,
}

#[derive(Default)]
struct DecodeStats {
    jpeg_ms: f64,
    jpeg_n: u32,
    dropped: u32,
}

struct DecodedPipeState {
    ready: Option<DecodedFrame>,
    spare: Option<DecodedFrame>,
    stats: DecodeStats,
    stopped: bool,
}

#[derive(Default)]
struct EncodeStats {
    frames: u32,
    bytes: usize,
    h264_ms: f64,
    paintovers: u32,
    keys: u32,
}

/// Shared state accessed by callers and both background codec threads.
pub(crate) struct EncoderShared {
    mailbox: Mutex<Mailbox>,
    wake: Condvar,
    pipe: Mutex<DecodedPipeState>,
    pipe_wake: Condvar,
    target_kbps: AtomicU32,
    needs_keyframe: AtomicBool,
    paused: AtomicBool,
    ycbcr_only: AtomicBool,
    frame_id: AtomicU32,
    tx: broadcast::Sender<Arc<EncodedVideoFrame>>,
}

impl EncoderShared {
    fn next_frame_id(&self) -> u32 {
        loop {
            let id = self
                .frame_id
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1);
            if id != 0 {
                return id;
            }
        }
    }

    fn wake_all(&self) {
        self.wake.notify_one();
        self.pipe_wake.notify_one();
    }

    /// Hands the latest captured JPEG frame to the decode thread (latest-wins).
    pub(crate) fn push(&self, frame: Arc<MediaFrame>) {
        if frame.meta.codec != Codec::Jpeg {
            return;
        }
        let mut guard = self.mailbox.lock().expect("encoder mailbox");
        if guard.stopped {
            return;
        }
        guard.received = guard.received.saturating_add(1);
        if guard.latest.replace(frame).is_some() {
            guard.dropped = guard.dropped.saturating_add(1);
        }
        self.wake.notify_one();
    }

    pub(crate) fn request_keyframe(&self) {
        self.needs_keyframe.store(true, Ordering::Release);
        self.wake_all();
    }

    pub(crate) fn set_target_kbps(&self, kbps: u32) {
        self.target_kbps
            .store(kbps.clamp(300, 12_000), Ordering::Relaxed);
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        if self.paused.swap(paused, Ordering::AcqRel) && !paused {
            self.wake_all();
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<Arc<EncodedVideoFrame>> {
        self.request_keyframe();
        self.tx.subscribe()
    }

    fn stop(&self) {
        {
            let mut guard = self.mailbox.lock().expect("encoder mailbox");
            guard.stopped = true;
            guard.latest = None;
            self.wake.notify_all();
        }
        {
            let mut slot = self.pipe.lock().expect("decoded pipe");
            slot.stopped = true;
            slot.ready = None;
            slot.spare = None;
            self.pipe_wake.notify_all();
        }
    }
}

/// Owned RAII handle for a tab's 2-stage H.264 encoder.
/// Stored directly in `TabFrames`; worker threads hold only `Arc<EncoderShared>`,
/// so dropping `TabEncoder` unconditionally stops and wakes both threads.
pub(crate) struct TabEncoder {
    shared: Arc<EncoderShared>,
}

impl TabEncoder {
    pub(crate) fn spawn(tab: String, initial: Option<Arc<MediaFrame>>) -> Self {
        let (tx, _) = broadcast::channel(BROADCAST_CAP);
        let shared = Arc::new(EncoderShared {
            mailbox: Mutex::new(Mailbox {
                latest: initial.filter(|f| f.meta.codec == Codec::Jpeg),
                ..Default::default()
            }),
            wake: Condvar::new(),
            pipe: Mutex::new(DecodedPipeState {
                ready: None,
                spare: Some(DecodedFrame::new()),
                stats: DecodeStats::default(),
                stopped: false,
            }),
            pipe_wake: Condvar::new(),
            target_kbps: AtomicU32::new(DEFAULT_TARGET_KBPS),
            needs_keyframe: AtomicBool::new(true),
            paused: AtomicBool::new(false),
            ycbcr_only: AtomicBool::new(false),
            frame_id: AtomicU32::new(0),
            tx,
        });
        let worker = shared.clone();
        let thread_name = format!("squire-vid-{}", &tab[..tab.len().min(8)]);
        let _ = std::thread::Builder::new()
            .name(thread_name)
            .spawn(move || encode_loop(tab, worker));
        Self { shared }
    }

    pub(crate) fn handle(&self) -> Arc<EncoderShared> {
        self.shared.clone()
    }
}

impl Drop for TabEncoder {
    fn drop(&mut self) {
        self.shared.stop();
    }
}

/// Pin real-time decode/encode threads to Apple Silicon Performance cores so
/// macOS does not demote them onto throttled Efficiency cores under load.
#[cfg(target_os = "macos")]
fn set_realtime_thread_qos() {
    extern "C" {
        fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
    }
    unsafe {
        let _ = pthread_set_qos_class_self_np(0x21, 0);
    }
}

#[cfg(not(target_os = "macos"))]
fn set_realtime_thread_qos() {}

fn decode_loop(tab: String, state: Arc<EncoderShared>, stats_on: bool) {
    set_realtime_thread_qos();
    let mut local = DecodedFrame::new();
    // Single scratch buffer for I420 packing on Linux/OpenH264 (avoids 3x allocation).
    let mut i420_scratch = Vec::new();
    loop {
        let frame = {
            let mut guard = state.mailbox.lock().expect("encoder mailbox");
            loop {
                if guard.stopped {
                    break None;
                }
                if state.paused.load(Ordering::Acquire)
                    && !state.needs_keyframe.load(Ordering::Acquire)
                {
                    guard = state
                        .wake
                        .wait_timeout(guard, Duration::from_millis(250))
                        .expect("encoder mailbox")
                        .0;
                    continue;
                }
                if let Some(frame) = guard.latest.take() {
                    break Some(frame);
                }
                guard = state.wake.wait(guard).expect("encoder mailbox");
            }
        };
        let Some(frame) = frame else {
            break;
        };

        let ycbcr_only = state.ycbcr_only.load(Ordering::Acquire);
        let t_jpeg = Instant::now();
        let decoded = if ycbcr_only {
            decode_jpeg_ycbcr_into(&frame.bytes, &mut local.ycbcr)
        } else {
            local.ycbcr = Vec::new();
            local
                .yuv
                .fill_from_jpeg_with_scratch(&frame.bytes, &mut i420_scratch)
                .map(|(w, h)| (w, h, w))
        };
        match decoded {
            Ok((w, h, src_w)) => {
                let jpeg_ms = if stats_on {
                    t_jpeg.elapsed().as_secs_f64() * 1000.0
                } else {
                    0.0
                };
                local.src_width = src_w;
                local.ycbcr_only = ycbcr_only;
                local.geometry_epoch = frame.meta.geometry_epoch;
                local.css_width = frame.meta.css_width;
                local.css_height = frame.meta.css_height;
                local.pixel_width = w as u16;
                local.pixel_height = h as u16;

                let mut slot = state.pipe.lock().expect("decoded pipe");
                if slot.stopped {
                    break;
                }
                if stats_on {
                    slot.stats.jpeg_ms += jpeg_ms;
                    slot.stats.jpeg_n += 1;
                }
                local = if let Some(prev) = slot.ready.replace(local) {
                    slot.stats.dropped = slot.stats.dropped.saturating_add(1);
                    prev
                } else {
                    slot.spare.take().unwrap_or_else(DecodedFrame::new)
                };
                state.pipe_wake.notify_one();
            }
            Err(error) => {
                tracing::debug!("browser video: skipping unreadable jpeg on {tab}: {error}");
            }
        }
    }
    state.pipe.lock().expect("decoded pipe").stopped = true;
    state.pipe_wake.notify_all();
}

fn encode_loop(tab: String, state: Arc<EncoderShared>) {
    set_realtime_thread_qos();
    let mut encoder = PlatformEncoder::new();
    state
        .ycbcr_only
        .store(encoder.is_hardware(), Ordering::Release);
    let stats_on = std::env::var("SQUIRE_BROWSER_STREAM_STATS").as_deref() == Ok("1");

    {
        let dec_tab = tab.clone();
        let dec_state = state.clone();
        let _ = std::thread::Builder::new()
            .name(format!("squire-dec-{}", &tab[..tab.len().min(8)]))
            .spawn(move || decode_loop(dec_tab, dec_state, stats_on));
    }

    let mut current = DecodedFrame::new();
    let mut have_frame = false;
    let mut paintover_pending = false;
    let mut last_motion = Instant::now();
    let mut stats_at = Instant::now();
    let mut stats = EncodeStats::default();

    loop {
        let (got_new, want_key, run_paintover) = {
            let mut slot = state.pipe.lock().expect("decoded pipe");
            loop {
                if slot.stopped {
                    break (false, false, false);
                }
                if state.paused.load(Ordering::Acquire)
                    && !state.needs_keyframe.load(Ordering::Acquire)
                {
                    let (next_slot, timed_out) = state
                        .pipe_wake
                        .wait_timeout(slot, Duration::from_millis(250))
                        .expect("decoded pipe");
                    slot = next_slot;
                    if !timed_out.timed_out() {
                        continue;
                    }
                }
                if let Some(next_frame) = slot.ready.take() {
                    slot.spare = Some(std::mem::replace(&mut current, next_frame));
                    break (
                        true,
                        state.needs_keyframe.swap(false, Ordering::AcqRel),
                        false,
                    );
                }
                if have_frame && state.needs_keyframe.swap(false, Ordering::AcqRel) {
                    break (false, true, false);
                }
                if have_frame && paintover_pending {
                    let elapsed = last_motion.elapsed();
                    if elapsed >= PAINTOVER_DELAY {
                        break (false, false, true);
                    }
                    slot = state
                        .pipe_wake
                        .wait_timeout(slot, PAINTOVER_DELAY - elapsed)
                        .expect("decoded pipe")
                        .0;
                    continue;
                }
                slot = state.pipe_wake.wait(slot).expect("decoded pipe");
            }
        };

        if state.pipe.lock().expect("decoded pipe").stopped {
            break;
        }
        if !got_new && !want_key && !run_paintover {
            continue;
        }

        let mut paintover = false;
        if got_new {
            have_frame = true;
            last_motion = Instant::now();
            paintover_pending = true;
        } else if run_paintover {
            paintover = true;
            paintover_pending = false;
        }
        if !have_frame {
            continue;
        }

        let base_kbps = state.target_kbps.load(Ordering::Relaxed);
        let motion_cap = if encoder.is_hardware() {
            HARDWARE_MOTION_CAP_KBPS
        } else {
            SOFTWARE_MOTION_CAP_KBPS
        };
        let encode_kbps = if paintover {
            base_kbps
                .saturating_mul(2)
                .clamp(600, PAINTOVER_BOOST_CAP_KBPS)
        } else {
            base_kbps.min(motion_cap)
        };

        let t_enc = Instant::now();
        match encoder.encode_decoded(&mut current, want_key, encode_kbps, &state.ycbcr_only) {
            Ok((keyframe, bytes)) if !bytes.is_empty() => {
                let enc_ms = t_enc.elapsed().as_secs_f64() * 1000.0;
                let byte_len = bytes.len();
                let _ = state.tx.send(Arc::new(EncodedVideoFrame {
                    id: state.next_frame_id(),
                    keyframe,
                    paintover,
                    geometry_epoch: current.geometry_epoch,
                    css_width: current.css_width,
                    css_height: current.css_height,
                    pixel_width: current.pixel_width,
                    pixel_height: current.pixel_height,
                    bytes: Bytes::from(bytes),
                }));
                if stats_on {
                    stats.frames += 1;
                    stats.bytes += byte_len;
                    stats.h264_ms += enc_ms;
                    stats.paintovers += u32::from(paintover);
                    stats.keys += u32::from(keyframe);
                    let dt = stats_at.elapsed().as_secs_f64();
                    if dt >= 1.0 {
                        let (in_frames, dropped_mb) = {
                            let mut mb = state.mailbox.lock().expect("encoder mailbox");
                            (
                                std::mem::take(&mut mb.received),
                                std::mem::take(&mut mb.dropped),
                            )
                        };
                        let dec =
                            std::mem::take(&mut state.pipe.lock().expect("decoded pipe").stats);
                        let cur = std::mem::take(&mut stats);
                        stats_at = Instant::now();
                        tracing::info!(
                            "[browser_stream] mode={} tab={tab} res={}x{} inFps={:.1} outFps={:.1} droppedIn={} jpegMs={:.2} h264Ms={:.2} kbps={:.0} targetKbps={encode_kbps} keys={} paintovers={} paused={}",
                            encoder.label(),
                            current.pixel_width,
                            current.pixel_height,
                            in_frames as f64 / dt,
                            cur.frames as f64 / dt,
                            dropped_mb.saturating_add(dec.dropped),
                            dec.jpeg_ms / dec.jpeg_n.max(1) as f64,
                            cur.h264_ms / cur.frames.max(1) as f64,
                            (cur.bytes as f64 * 8.0) / 1000.0 / dt,
                            cur.keys,
                            cur.paintovers,
                            state.paused.load(Ordering::Relaxed),
                        );
                    }
                }
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!("browser video encode failed on {tab}: {error}");
                state.needs_keyframe.store(true, Ordering::Release);
            }
        }
    }
}
