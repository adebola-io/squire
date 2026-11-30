//! Binary browser media IPC (Node supervisor -> Rust) and viewer wire framing.
//!
//! The supervisor sends complete JPEG/PNG source frames over one authenticated
//! loopback TCP connection using a 32-byte fixed binary header (zero JSON
//! parsing on the frame hot path). Completed frames become immutable shared
//! `Bytes` bounded by `MemoryBudget`.
use crate::util::{decode_hex, hex};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use serde::Deserialize;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpStream},
    sync::Semaphore,
};

pub(crate) const VERSION: u8 = 3;
const HEADER_BYTES: usize = 28;
pub(crate) const MAX_IMAGE: usize = 32 * 1024 * 1024;
const MAX_HANDSHAKE: usize = 512;
const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(1);
const STARTUP_DEADLINE: Duration = Duration::from_secs(10);
const MAX_UNAUTHENTICATED: usize = 4;
const MAX_DIMENSION: u16 = 16_384;

pub(crate) const ENV_ADDRESS: &str = "SQUIRE_BROWSER_MEDIA_ADDR";
pub(crate) const ENV_TOKEN: &str = "SQUIRE_BROWSER_MEDIA_TOKEN";
pub(crate) const ENV_SUPERVISOR: &str = "SQUIRE_BROWSER_MEDIA_SUPERVISOR";

/// Binary frame types sent from Rust to the browser viewer WebSocket.
pub(crate) const BIN_H264: u8 = 0x01;
pub(crate) const BIN_JPEG: u8 = 0x02;
pub(crate) const BIN_PNG: u8 = 0x03;

/// Binary frame header size (server -> browser viewer).
pub(crate) const VIEWER_HEADER_BYTES: usize = 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Codec {
    Jpeg,
    Png,
}

impl Codec {
    pub(crate) fn mime(self) -> &'static str {
        match self {
            Codec::Jpeg => "image/jpeg",
            Codec::Png => "image/png",
        }
    }
}

/// Source identity and geometry of one encoded frame from Node.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct FrameMeta {
    pub capture_epoch: u32,
    pub geometry_epoch: u32,
    pub seq: u32,
    pub codec: Codec,
    pub css_width: u16,
    pub css_height: u16,
    pub pixel_width: u16,
    pub pixel_height: u16,
    /// Explicit exact-detail PNG or initial still frame.
    pub still: bool,
}

impl FrameMeta {
    pub(crate) fn identity(&self) -> (u32, u32) {
        (self.capture_epoch, self.seq)
    }
}

/// Global encoded-memory accounting. A reservation releases when its last
/// `Arc<MediaFrame>` drops.
#[derive(Default)]
pub(crate) struct MemoryBudget {
    used: AtomicUsize,
}

impl MemoryBudget {
    pub(crate) fn reserve(self: &Arc<Self>, bytes: usize) -> Option<Reservation> {
        let cap = if crate::util::low_ram_host() {
            24 * 1024 * 1024
        } else {
            48 * 1024 * 1024
        };
        let mut current = self.used.load(Ordering::Acquire);
        loop {
            let next = current.checked_add(bytes)?;
            if next > cap {
                return None;
            }
            match self
                .used
                .compare_exchange(current, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => {
                    return Some(Reservation {
                        budget: self.clone(),
                        bytes,
                    })
                }
                Err(actual) => current = actual,
            }
        }
    }
}

pub(crate) struct Reservation {
    budget: Arc<MemoryBudget>,
    bytes: usize,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.budget.used.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

/// One complete, immutable encoded source frame from Chromium.
pub(crate) struct MediaFrame {
    pub meta: FrameMeta,
    pub bytes: Bytes,
    _reservation: Reservation,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Handshake {
    v: u8,
    token: String,
    supervisor: String,
}

/// Packs one viewer binary message with a 20-byte fixed header:
///   [0]      frame type (0x01=H.264, 0x02=JPEG, 0x03=PNG)
///   [1]      flags (bit 0 = keyframe, bit 1 = paintover)
///   [2..6]   u32 BE frame_id
///   [6..10]  u32 BE geometry_epoch
///   [10..12] u16 BE css_width
///   [12..14] u16 BE css_height
///   [14..16] u16 BE pixel_width
///   [16..18] u16 BE pixel_height
///   [18..20] reserved (0)
///   [20..]   payload bytes
#[allow(clippy::too_many_arguments)]
pub(crate) fn pack_viewer_frame(
    frame_type: u8,
    flags: u8,
    frame_id: u32,
    geometry_epoch: u32,
    css_width: u16,
    css_height: u16,
    pixel_width: u16,
    pixel_height: u16,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(VIEWER_HEADER_BYTES + payload.len());
    out.put_u8(frame_type);
    out.put_u8(flags);
    out.put_u32(frame_id);
    out.put_u32(geometry_epoch);
    out.put_u16(css_width);
    out.put_u16(css_height);
    out.put_u16(pixel_width);
    out.put_u16(pixel_height);
    out.put_u16(0);
    out.put_slice(payload);
    out
}

/// The receiving side for one supervisor generation.
pub(crate) struct MediaEndpoint {
    listener: TcpListener,
    address: String,
    token: [u8; 32],
    supervisor: String,
}

impl MediaEndpoint {
    pub(crate) async fn bind() -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?.to_string();
        Ok(Self {
            listener,
            address,
            token: rand::random(),
            supervisor: hex(&rand::random::<[u8; 16]>()),
        })
    }

    pub(crate) fn environment(&self) -> [(&'static str, String); 3] {
        [
            (ENV_ADDRESS, self.address.clone()),
            (ENV_TOKEN, hex(&self.token)),
            (ENV_SUPERVISOR, self.supervisor.clone()),
        ]
    }

    pub(crate) fn spawn(
        self,
        frames: crate::browser_viewer::FrameChannels,
        budget: Arc<MemoryBudget>,
        failed: impl FnOnce(String) + Send + 'static,
    ) {
        tokio::spawn(async move {
            let outcome = match self.authenticate().await {
                Ok(stream) => read_media(stream, &frames, &budget).await,
                Err(reason) => Err(reason),
            };
            mark_unavailable(&frames);
            failed(match outcome {
                Ok(()) => "browser media channel closed".into(),
                Err(reason) => reason,
            });
        });
    }

    async fn authenticate(self) -> Result<TcpStream, String> {
        let token = Arc::new(self.token);
        let supervisor = Arc::new(self.supervisor);
        let slots = Arc::new(Semaphore::new(MAX_UNAUTHENTICATED));
        let done = Arc::new(AtomicBool::new(false));
        let (winner, mut accepted) = tokio::sync::mpsc::channel::<TcpStream>(1);
        let deadline = tokio::time::sleep(STARTUP_DEADLINE);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                () = &mut deadline => return Err("browser media handshake timed out".into()),
                Some(stream) = accepted.recv() => return Ok(stream),
                incoming = self.listener.accept() => {
                    let Ok((mut stream, peer)) = incoming else { continue };
                    if !peer.ip().is_loopback() { continue; }
                    let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
                    let (token, supervisor, done, winner) =
                        (token.clone(), supervisor.clone(), done.clone(), winner.clone());
                    tokio::spawn(async move {
                        let _slot = slot;
                        let valid = tokio::time::timeout(
                            HANDSHAKE_DEADLINE,
                            handshake(&mut stream, &token, &supervisor),
                        )
                        .await
                        .unwrap_or(false);
                        if valid && !done.swap(true, Ordering::AcqRel) {
                            let _ = stream.set_nodelay(true);
                            let _ = winner.send(stream).await;
                        }
                    });
                }
            }
        }
    }
}

async fn handshake(stream: &mut TcpStream, token: &[u8; 32], supervisor: &str) -> bool {
    let mut length = [0; 4];
    if stream.read_exact(&mut length).await.is_err() {
        return false;
    }
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > MAX_HANDSHAKE {
        return false;
    }
    let mut body = vec![0; length];
    if stream.read_exact(&mut body).await.is_err() {
        return false;
    }
    let Ok(hello) = serde_json::from_slice::<Handshake>(&body) else {
        return false;
    };
    let Some(presented) = decode_hex::<32>(&hello.token) else {
        return false;
    };
    hello.v == VERSION && bool::from(presented.ct_eq(token)) && hello.supervisor == supervisor
}

async fn read_exact_media(stream: &mut TcpStream, buf: &mut [u8]) -> Result<(), String> {
    stream
        .read_exact(buf)
        .await
        .map(|_| ())
        .map_err(|error| format!("browser media truncated: {error}"))
}

async fn discard_bytes(stream: &mut TcpStream, mut remaining: usize) -> Result<(), String> {
    let mut scratch = [0u8; 16 * 1024];
    while remaining > 0 {
        let take = remaining.min(scratch.len());
        read_exact_media(stream, &mut scratch[..take]).await?;
        remaining -= take;
    }
    Ok(())
}

async fn read_media(
    mut stream: TcpStream,
    frames: &crate::browser_viewer::FrameChannels,
    budget: &Arc<MemoryBudget>,
) -> Result<(), String> {
    let mut len_buf = [0u8; 4];
    let mut head = [0u8; HEADER_BYTES];
    let mut tab_buf = [0u8; 64];
    loop {
        match stream.read_exact(&mut len_buf).await {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(format!("browser media read failed: {error}")),
        }
        let body_len = u32::from_be_bytes(len_buf) as usize;
        if body_len < HEADER_BYTES + 2 || body_len > HEADER_BYTES + 64 + MAX_IMAGE {
            return Err("browser media record has an invalid length".into());
        }
        read_exact_media(&mut stream, &mut head).await?;
        let mut cursor = &head[..];
        let version = cursor.get_u8();
        let codec = match cursor.get_u8() {
            0 => Codec::Jpeg,
            1 => Codec::Png,
            _ => return Err("browser media record has an unknown codec".into()),
        };
        let flags = cursor.get_u8();
        let tab_len = cursor.get_u8() as usize;
        let capture_epoch = cursor.get_u32();
        let geometry_epoch = cursor.get_u32();
        let seq = cursor.get_u32();
        let css_width = cursor.get_u16();
        let css_height = cursor.get_u16();
        let pixel_width = cursor.get_u16();
        let pixel_height = cursor.get_u16();
        let payload_len = cursor.get_u32() as usize;

        if version != VERSION
            || tab_len == 0
            || tab_len > 64
            || HEADER_BYTES + tab_len + payload_len != body_len
            || payload_len == 0
            || payload_len > MAX_IMAGE
            || [css_width, css_height, pixel_width, pixel_height]
                .iter()
                .any(|&d| d == 0 || d > MAX_DIMENSION)
        {
            return Err("browser media header violates its bounds".into());
        }
        read_exact_media(&mut stream, &mut tab_buf[..tab_len]).await?;
        let tab = std::str::from_utf8(&tab_buf[..tab_len])
            .map_err(|_| "browser media tab id is not utf8".to_string())?;

        let reservation = frames
            .lock()
            .expect("browser frames")
            .contains_key(tab)
            .then(|| budget.reserve(payload_len))
            .flatten();
        let Some(reservation) = reservation else {
            discard_bytes(&mut stream, payload_len).await?;
            continue;
        };
        let mut buffer = BytesMut::zeroed(payload_len);
        read_exact_media(&mut stream, &mut buffer).await?;
        let meta = FrameMeta {
            capture_epoch,
            geometry_epoch,
            seq,
            codec,
            css_width,
            css_height,
            pixel_width,
            pixel_height,
            still: (flags & 1) != 0,
        };
        let frame = Arc::new(MediaFrame {
            meta,
            bytes: buffer.freeze(),
            _reservation: reservation,
        });
        crate::browser_viewer::publish_frame(frames, tab, frame);
    }
}

fn mark_unavailable(frames: &crate::browser_viewer::FrameChannels) {
    let mut frames = frames.lock().expect("browser frames");
    for entry in frames.values_mut() {
        entry.latest.send_replace(None);
        entry.encoder = None;
    }
}
