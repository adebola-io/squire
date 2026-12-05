//! Encrypted tunnel between two paired Squire installations.
//!
//! One Noise session per tunnel carries a yamux multiplexer over the relay's
//! binary frames, and every yamux stream is one ordinary HTTP connection to
//! the target's desktop router. The relay only forwards opaque payloads.

use crate::{
    desktop, remote::pairing_string::fingerprint, state::AppState, store::paired_devices as pairing,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use aws_lc_rs::kem::{Ciphertext, DecapsulationKey, EncapsulationKey, ML_KEM_768};
use bytes::Bytes;
use futures_util::{future::poll_fn, SinkExt, StreamExt};
use hkdf::Hkdf;
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use snow::{Builder as NoiseBuilder, HandshakeState, TransportState};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
    net::TcpStream,
    sync::{mpsc, OwnedSemaphorePermit, Semaphore},
    task::JoinSet,
    time::timeout,
};
use tokio_tungstenite::tungstenite::Message;
use tokio_util::{
    compat::{FuturesAsyncReadCompatExt, TokioAsyncReadCompatExt},
    sync::CancellationToken,
};
use uuid::Uuid;

pub(crate) use crate::remote::pairing_string::PublicKey;

/// Bound into the Noise prologue together with the preamble and ML-KEM ciphertext.
pub(crate) const PROLOGUE: &[u8] = b"squire/paired-device/v2";
const PAIR_PATTERN: &str = "Noise_KXpsk0_25519_ChaChaPoly_SHA256";
const PINNED_PATTERN: &str = "Noise_KKpsk0_25519_ChaChaPoly_SHA256";
const PAIR_PSK_INFO: &[u8] = b"squire/paired-device/v2/pair-psk0";
const PINNED_PSK_INFO: &[u8] = b"squire/paired-device/v2/pinned-psk0";
const CONTROLLER_READY: &[u8] = b"squire-paired/controller-ready";
const VERSION: u8 = 2;
const MLKEM_EK_LEN: usize = 1184;
const MLKEM_CT_LEN: usize = 1088;
const PREAMBLE_LEN: usize = 2 + 32 + MLKEM_EK_LEN;
/// Handshake and transport message cap, from the relay protocol.
pub(crate) const NOISE_LIMIT: usize = 65_535;
/// One Noise record: what fits in a single outer binary frame.
pub(crate) const RECORD_PLAIN: usize = 16 * 1024;
const RECORD_CIPHER: usize = RECORD_PLAIN + 16;
/// Decrypted bytes handed to the multiplexer, and back out per record.
/// 256 KiB comfortably covers the bandwidth-delay product of 100+ ms WAN links.
const PIPE_CAPACITY: usize = 256 * 1024;
/// Streams one tunnel may carry: 63 controller request slots (32 viewer
/// upgrades, 16 other long-lived upgrades, 15 transient requests) and one probe
/// slot. See `remote::proxy`.
pub(crate) const MAX_STREAMS: usize = 64;
/// yamux starts a stream at 256 KiB and grows it from measured traffic. The
/// aggregate cap is the 16 MiB default stream reservation plus 8 MiB of
/// growth headroom, so autotuning has room to grow; measured, not assumed.
const STREAM_WINDOW: usize = 256 * 1024;
const RECEIVE_WINDOW_CAP: usize = MAX_STREAMS * STREAM_WINDOW + 8 * 1024 * 1024;
/// What a target holds for one tunnel before its carrier decrypts it. yamux
/// never lets the controller run further ahead of this side's reads than the
/// receive window, so a burst of requests queues here; the headroom covers
/// record and frame overhead. Only a controller ignoring flow control fills it.
const INBOX_BYTES: usize = RECEIVE_WINDOW_CAP + 4 * 1024 * 1024;
pub(crate) const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(15);
const SEND_STALL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Pair,
    Pinned,
}

impl Mode {
    fn byte(self) -> u8 {
        match self {
            Self::Pair => 0,
            Self::Pinned => 1,
        }
    }

    fn pattern(self) -> &'static str {
        match self {
            Self::Pair => PAIR_PATTERN,
            Self::Pinned => PINNED_PATTERN,
        }
    }
}

/// The exact cleartext message sent before the ML-KEM ciphertext and Noise
/// handshake: version (1), mode (1), controller X25519 key (32), and ephemeral
/// ML-KEM-768 encapsulation key (1184).
/// Lookup selects a candidate key; it does not authenticate it.
pub(crate) struct Preamble {
    bytes: Vec<u8>,
    pub(crate) mode: Mode,
    pub(crate) controller: PublicKey,
}

impl Preamble {
    pub(crate) fn new(mode: Mode, controller: PublicKey, mlkem_ek: &[u8]) -> Result<Self> {
        ensure!(
            mlkem_ek.len() == MLKEM_EK_LEN,
            "ML-KEM encapsulation key must be exactly {MLKEM_EK_LEN} bytes"
        );
        let mut bytes = Vec::with_capacity(PREAMBLE_LEN);
        bytes.push(VERSION);
        bytes.push(mode.byte());
        bytes.extend_from_slice(&controller);
        bytes.extend_from_slice(mlkem_ek);
        Ok(Self {
            bytes,
            mode,
            controller,
        })
    }

    pub(crate) fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.len() == PREAMBLE_LEN,
            "tunnel preamble must be exactly {PREAMBLE_LEN} bytes"
        );
        ensure!(bytes[0] == VERSION, "unsupported tunnel preamble version");
        let mode = match bytes[1] {
            0 => Mode::Pair,
            1 => Mode::Pinned,
            _ => bail!("unsupported tunnel preamble mode"),
        };
        Self::new(mode, bytes[2..34].try_into()?, &bytes[34..])
    }

    fn mlkem_ek(&self) -> &[u8] {
        &self.bytes[34..]
    }

    fn prologue(&self, mlkem_ct: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(PROLOGUE.len() + self.bytes.len() + mlkem_ct.len());
        out.extend_from_slice(PROLOGUE);
        out.extend_from_slice(&self.bytes);
        out.extend_from_slice(mlkem_ct);
        out
    }
}

pub(crate) type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

/// The outer carrier of Noise records: relay frames on a target, the tunnel
/// socket on a controller.
pub(crate) enum FrameSource {
    Relay(RelaySource),
    Socket {
        stream: futures_util::stream::SplitStream<Socket>,
        closed: Arc<AtomicBool>,
    },
}

impl FrameSource {
    async fn recv(&mut self) -> Result<Bytes> {
        match self {
            Self::Relay(relay) => {
                let record = relay
                    .inbound
                    .recv()
                    .await
                    .context("tunnel closed by the relay")?;
                relay.queued.fetch_sub(record.len(), Ordering::AcqRel);
                Ok(record)
            }
            Self::Socket { stream, closed } => loop {
                match stream.next().await {
                    Some(Ok(Message::Binary(bytes))) => {
                        ensure!(
                            !bytes.is_empty() && bytes.len() <= NOISE_LIMIT,
                            "bad tunnel record size"
                        );
                        return Ok(bytes);
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    Some(Ok(Message::Close(frame))) => {
                        closed.store(true, Ordering::Relaxed);
                        match frame
                            .map(|f| f.reason.to_string())
                            .filter(|r| !r.is_empty())
                        {
                            Some(reason) => bail!("the other device closed the tunnel: {reason}"),
                            None => bail!("the other device closed the tunnel"),
                        }
                    }
                    None => {
                        closed.store(true, Ordering::Relaxed);
                        bail!("the other device closed the tunnel");
                    }
                    Some(Ok(other)) => bail!("expected a binary tunnel record, got {other:?}"),
                    Some(Err(error)) => {
                        closed.store(true, Ordering::Relaxed);
                        return Err(error.into());
                    }
                }
            },
        }
    }
}

pub(crate) enum FrameSink {
    Relay {
        id: Uuid,
        outbound: mpsc::Sender<(Uuid, Bytes)>,
    },
    Socket {
        sink: futures_util::stream::SplitSink<Socket, Message>,
        closed: Arc<AtomicBool>,
    },
}

impl FrameSink {
    async fn send(&mut self, payload: Bytes) -> Result<()> {
        match self {
            Self::Relay { id, outbound } => outbound
                .send((*id, payload))
                .await
                .map_err(|_| anyhow!("relay socket closed")),
            Self::Socket { sink, closed } => {
                // A record produced after the peer's close has nowhere to go.
                if !closed.load(Ordering::Relaxed)
                    && sink.send(Message::Binary(payload)).await.is_err()
                {
                    closed.store(true, Ordering::Relaxed);
                }
                Ok(())
            }
        }
    }

    async fn close(&mut self) -> Result<()> {
        // The relay device socket belongs to the supervisor, which closes it on its own.
        if let Self::Socket { sink, closed } = self {
            if !closed.swap(true, Ordering::Relaxed) {
                let _ = sink.close().await;
            }
        }
        Ok(())
    }
}

pub(crate) struct Frames {
    source: FrameSource,
    sink: FrameSink,
}

impl Frames {
    pub(crate) fn from_socket(socket: Socket) -> Self {
        let (sink, stream) = socket.split();
        let closed = Arc::new(AtomicBool::new(false));
        Self {
            source: FrameSource::Socket {
                stream,
                closed: closed.clone(),
            },
            sink: FrameSink::Socket { sink, closed },
        }
    }
}

/// One tunnel's queue of records from the relay, bounded in bytes.
pub(crate) fn relay_inbox() -> (RelayInbox, RelaySource) {
    let (records, inbound) = mpsc::unbounded_channel();
    let queued = Arc::new(AtomicUsize::new(0));
    (
        RelayInbox {
            records,
            queued: queued.clone(),
        },
        RelaySource { inbound, queued },
    )
}

/// The device socket's end of a tunnel's queue. Pushing never waits, so one
/// slow tunnel cannot stall the socket every tunnel shares.
pub(crate) struct RelayInbox {
    records: mpsc::UnboundedSender<Bytes>,
    queued: Arc<AtomicUsize>,
}

pub(crate) enum Refusal {
    Overflow,
    Closed,
}

impl RelayInbox {
    pub(crate) fn push(&self, record: Bytes) -> std::result::Result<(), Refusal> {
        let size = record.len();
        // The device socket is the only producer, so this check cannot race.
        if self.queued.load(Ordering::Acquire) + size > INBOX_BYTES {
            return Err(Refusal::Overflow);
        }
        self.queued.fetch_add(size, Ordering::AcqRel);
        self.records.send(record).map_err(|_| Refusal::Closed)
    }
}

/// Records a target received from the relay through its device socket.
pub(crate) struct RelaySource {
    inbound: mpsc::UnboundedReceiver<Bytes>,
    queued: Arc<AtomicUsize>,
}

fn handshake(
    private: &[u8; 32],
    peer: Option<&PublicKey>,
    secret: Option<&[u8; 16]>,
    mlkem_secret: &[u8],
    mlkem_ct: &[u8],
    preamble: &Preamble,
    initiator: bool,
) -> Result<HandshakeState> {
    let prologue = preamble.prologue(mlkem_ct);
    let mut builder = NoiseBuilder::new(preamble.mode.pattern().parse()?)
        .prologue(&prologue)?
        .local_private_key(private)?;
    if !initiator || preamble.mode == Mode::Pinned {
        builder = builder.remote_public_key(peer.context("missing selected peer")?)?;
    }
    // Mix the ephemeral ML-KEM-768 shared secret (plus the pairing secret on
    // first-time pairing) into Noise `psk0` so session keys are hybrid PQ.
    let mut psk = [0; 32];
    match preamble.mode {
        Mode::Pinned => {
            Hkdf::<Sha256>::new(Some(PROLOGUE), mlkem_secret)
                .expand(PINNED_PSK_INFO, &mut psk)
                .map_err(|_| anyhow!("invalid HKDF length"))?;
        }
        Mode::Pair => {
            let pairing_secret = secret.context("pairing secret is gone")?;
            let mut ikm = Vec::with_capacity(mlkem_secret.len() + pairing_secret.len());
            ikm.extend_from_slice(mlkem_secret);
            ikm.extend_from_slice(pairing_secret);
            Hkdf::<Sha256>::new(Some(PROLOGUE), &ikm)
                .expand(PAIR_PSK_INFO, &mut psk)
                .map_err(|_| anyhow!("invalid HKDF length"))?;
        }
    }
    builder = builder.psk(0, &psk)?;
    Ok(if initiator {
        builder.build_initiator()?
    } else {
        builder.build_responder()?
    })
}

async fn exchange(
    frames: &mut Frames,
    mut noise: HandshakeState,
) -> Result<(TransportState, PublicKey)> {
    let mut buffer = vec![0; NOISE_LIMIT];
    while !noise.is_handshake_finished() {
        if noise.is_my_turn() {
            let n = noise.write_message(&[], &mut buffer)?;
            frames
                .sink
                .send(Bytes::copy_from_slice(&buffer[..n]))
                .await?;
        } else {
            let message = timeout(HANDSHAKE_DEADLINE, frames.source.recv())
                .await
                .context("handshake message did not arrive")??;
            ensure!(
                noise.read_message(&message, &mut buffer)? == 0,
                "unexpected handshake payload"
            );
        }
    }
    let remote = noise
        .get_remote_static()
        .context("missing authenticated static key")?
        .try_into()?;
    Ok((noise.into_transport_mode()?, remote))
}

async fn send_record(frames: &mut Frames, noise: &mut TransportState, data: &[u8]) -> Result<()> {
    ensure!(data.len() <= RECORD_PLAIN, "plaintext exceeds record limit");
    let mut buffer = vec![0; RECORD_CIPHER];
    let n = noise.write_message(data, &mut buffer)?;
    buffer.truncate(n);
    frames.sink.send(buffer.into()).await
}

/// One authenticated record, the basis of both confirmations.
async fn receive_record(frames: &mut Frames, noise: &mut TransportState) -> Result<Vec<u8>> {
    let message = timeout(HANDSHAKE_DEADLINE, frames.source.recv())
        .await
        .context("confirmation did not arrive")??;
    ensure!(
        (16..=RECORD_CIPHER).contains(&message.len()),
        "bad transport record size"
    );
    let mut buffer = vec![0; RECORD_PLAIN];
    let n = noise.read_message(&message, &mut buffer)?;
    buffer.truncate(n);
    Ok(buffer)
}

/// What the target says about itself once the controller is authenticated.
/// Both fields reach the controller inside the tunnel, not through the relay.
#[derive(Serialize, Deserialize)]
pub(crate) struct TargetReady {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) kind: Option<String>,
}

/// Encrypts and decrypts in two independent pumps so a stalled direction
/// cannot hold the other. The lock covers only synchronous `snow` calls.
async fn carry(frames: Frames, noise: TransportState, pipe: DuplexStream) -> Result<()> {
    let Frames {
        mut source,
        mut sink,
    } = frames;
    let noise = Arc::new(Mutex::new(noise));
    let (mut reader, mut writer) = tokio::io::split(pipe);
    let encrypt = async {
        let mut plain = vec![0; RECORD_PLAIN];
        let mut cipher = vec![0; RECORD_CIPHER];
        loop {
            let n = reader.read(&mut plain).await?;
            if n == 0 {
                sink.close().await?;
                return Ok::<_, anyhow::Error>(());
            }
            let n = noise
                .lock()
                .map_err(|_| anyhow!("Noise lock poisoned"))?
                .write_message(&plain[..n], &mut cipher)?;
            timeout(SEND_STALL, sink.send(Bytes::copy_from_slice(&cipher[..n])))
                .await
                .context("tunnel send stalled")??;
        }
    };
    let decrypt = async {
        let mut plain = vec![0; RECORD_PLAIN];
        loop {
            let cipher = source.recv().await?;
            ensure!(
                (16..=RECORD_CIPHER).contains(&cipher.len()),
                "bad transport record size"
            );
            let n = noise
                .lock()
                .map_err(|_| anyhow!("Noise lock poisoned"))?
                .read_message(&cipher, &mut plain)?;
            timeout(SEND_STALL, writer.write_all(&plain[..n]))
                .await
                .context("multiplexer receive stalled")??;
        }
    };
    tokio::select! {
        result = encrypt => result,
        result = decrypt => result,
    }
}

type Mux = yamux::Connection<tokio_util::compat::Compat<DuplexStream>>;

fn mux_connection(io: DuplexStream, mode: yamux::Mode) -> Mux {
    let mut config = yamux::Config::default();
    // Each setter asserts that the window covers 256 KiB for every permitted
    // stream, and the default permits 512. Lowering the stream count first
    // keeps both assertions true; the other order panics on every tunnel.
    config.set_max_num_streams(MAX_STREAMS);
    config.set_max_connection_receive_window(Some(RECEIVE_WINDOW_CAP));
    config.set_split_send_size(RECORD_PLAIN);
    yamux::Connection::new(io.compat(), config, mode)
}

struct ScopedStream {
    inner: tokio_util::compat::Compat<yamux::Stream>,
    cancelled: std::pin::Pin<Box<tokio_util::sync::WaitForCancellationFutureOwned>>,
    _permit: OwnedSemaphorePermit,
}

impl ScopedStream {
    fn check(&mut self, cx: &mut std::task::Context<'_>) -> std::io::Result<()> {
        use std::future::Future;
        if self.cancelled.as_mut().poll(cx).is_ready() {
            return Err(std::io::ErrorKind::ConnectionAborted.into());
        }
        Ok(())
    }
}

impl tokio::io::AsyncRead for ScopedStream {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.check(cx)?;
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for ScopedStream {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        self.check(cx)?;
        std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.check(cx)?;
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.check(cx)?;
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Serves one stream as an HTTP/1.1 connection to the tunnel router.
async fn serve_stream(router: axum::Router, stream: ScopedStream) -> Result<()> {
    let service = TowerToHyperService::new(router);
    hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await?;
    Ok(())
}

async fn serve_mux(
    state: AppState,
    io: DuplexStream,
    cancel: CancellationToken,
    controller: PublicKey,
) -> Result<()> {
    let router = desktop::tunnel_router(state, controller, cancel.clone(), true);
    let mut mux = mux_connection(io, yamux::Mode::Server);
    let mut tasks = JoinSet::new();
    let slots = Arc::new(Semaphore::new(MAX_STREAMS));
    loop {
        tokio::select! {
            inbound = poll_fn(|cx| mux.poll_next_inbound(cx)) => match inbound {
                Some(Ok(stream)) => {
                    if let Ok(permit) = slots.clone().try_acquire_owned() {
                        let stream = ScopedStream {
                            inner: stream.compat(),
                            cancelled: Box::pin(cancel.clone().cancelled_owned()),
                            _permit: permit,
                        };
                        tasks.spawn(serve_stream(router.clone(), stream));
                    }
                }
                Some(Err(error)) => return Err(error.into()),
                None => break,
            },
            // A stream that fails on its own must not end the tunnel.
            Some(result) = tasks.join_next(), if !tasks.is_empty() => {
                if let Ok(Err(error)) = result {
                    tracing::debug!("Paired tunnel stream ended: {error:#}");
                }
            }
        }
    }
    Ok(())
}

/// Target side of one tunnel: preamble, peer lookup, handshake,
/// confirmations, then the multiplexer over the desktop routes.
pub(crate) async fn serve_target(
    state: AppState,
    id: Uuid,
    source: RelaySource,
    outbound: mpsc::Sender<(Uuid, Bytes)>,
    controller: Arc<Mutex<Option<PublicKey>>>,
) -> Result<()> {
    let mut frames = Frames {
        source: FrameSource::Relay(source),
        sink: FrameSink::Relay { id, outbound },
    };
    let (transport, controller_key) = authenticate_target(&state, &mut frames, &controller).await?;
    let cancel = CancellationToken::new();
    let _cleanup = cancel.clone().drop_guard();
    let (io, pipe) = tokio::io::duplex(PIPE_CAPACITY);
    let carrying = carry(frames, transport, pipe);
    let mux = serve_mux(state, io, cancel, controller_key);
    tokio::select! {
        result = carrying => result,
        result = mux => result,
    }
}

async fn authenticate_target(
    state: &AppState,
    frames: &mut Frames,
    controller: &Mutex<Option<PublicKey>>,
) -> Result<(TransportState, PublicKey)> {
    let preamble = timeout(HANDSHAKE_DEADLINE, frames.source.recv())
        .await
        .context("tunnel preamble did not arrive")??;
    let preamble = Preamble::parse(&preamble)?;
    // The supervisor needs the claimed key early to cancel even an
    // in-progress handshake when a pairing is revoked.
    *controller
        .lock()
        .map_err(|_| anyhow!("tunnel lock poisoned"))? = Some(preamble.controller);
    let store = &state.store;
    // Refuse unknown peers before any Noise state exists.
    let mut generation = None;
    let pending = match preamble.mode {
        Mode::Pinned => {
            generation = Some(
                pairing::controller_generation(store, &preamble.controller)
                    .await?
                    .context("controller is not trusted")?,
            );
            None
        }
        Mode::Pair => Some(
            pairing::pending_secret(store, &preamble.controller)
                .await?
                .context("no unexpired pairing for that controller")?,
        ),
    };
    let private = pairing::private_key(store)?;
    let ek = EncapsulationKey::new(&ML_KEM_768, preamble.mlkem_ek())
        .map_err(|_| anyhow!("invalid ML-KEM-768 encapsulation key"))?;
    let (ct, mlkem_secret) = ek
        .encapsulate()
        .map_err(|_| anyhow!("ML-KEM-768 encapsulation failed"))?;
    frames
        .sink
        .send(Bytes::copy_from_slice(ct.as_ref()))
        .await?;
    let noise = handshake(
        &private,
        Some(&preamble.controller),
        pending.as_ref().map(|(_, secret)| secret),
        mlkem_secret.as_ref(),
        ct.as_ref(),
        &preamble,
        false,
    )?;
    let (mut transport, remote) = exchange(frames, noise).await?;
    ensure!(
        remote == preamble.controller,
        "controller key differs from its preamble"
    );
    // KX's first flight alone does not prove possession of the private key.
    ensure!(
        receive_record(frames, &mut transport).await? == CONTROLLER_READY,
        "bad tunnel confirmation"
    );
    match preamble.mode {
        Mode::Pinned => {
            pairing::controller_used(
                store,
                remote,
                generation.context("controller is not trusted")?,
            )
            .await?
        }
        Mode::Pair => {
            pairing::trust_controller(store, remote, pending.context("pairing is gone")?.0).await?
        }
    }
    let ready = TargetReady {
        name: state.remote.device_name().await,
        kind: state.remote.device_kind().await.map(str::to_owned),
    };
    send_record(frames, &mut transport, &serde_json::to_vec(&ready)?).await?;
    tracing::info!(
        "Paired {} session open with {}",
        match preamble.mode {
            Mode::Pair => "pairing",
            Mode::Pinned => "pinned",
        },
        fingerprint(&remote)
    );
    Ok((transport, remote))
}

/// The controller's tunnel socket, upgraded with this installation's bearer
/// token. Only that header authenticates; no cookie is sent.
pub(crate) async fn connect_tunnel_socket(
    account: &crate::account::AccountManager,
    device_id: &str,
) -> Result<Socket> {
    let request = super::websocket::authed_request(
        account,
        &format!("/api/remote/devices/{device_id}/tunnel"),
    )
    .await?;
    let config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(NOISE_LIMIT))
        .max_frame_size(Some(NOISE_LIMIT))
        .write_buffer_size(0)
        .max_write_buffer_size(2 * NOISE_LIMIT);
    let (socket, _) = super::websocket::connect(request, config)
        .await
        .context("the hosted service refused the tunnel connection")?;
    Ok(socket)
}

/// Controller side of the handshake, as the spike proved it.
pub(crate) async fn authenticate_controller(
    frames: &mut Frames,
    private: &[u8; 32],
    public: PublicKey,
    peer: Option<&PublicKey>,
    secret: Option<&[u8; 16]>,
    mode: Mode,
) -> Result<(TransportState, PublicKey, TargetReady)> {
    let dk = DecapsulationKey::generate(&ML_KEM_768)
        .map_err(|_| anyhow!("failed to generate ML-KEM-768 key"))?;
    let ek = dk
        .encapsulation_key()
        .map_err(|_| anyhow!("failed to derive ML-KEM-768 public key"))?
        .key_bytes()
        .map_err(|_| anyhow!("failed to encode ML-KEM-768 public key"))?;
    let preamble = Preamble::new(mode, public, ek.as_ref())?;
    frames
        .sink
        .send(Bytes::copy_from_slice(&preamble.bytes))
        .await?;
    let ct = timeout(HANDSHAKE_DEADLINE, frames.source.recv())
        .await
        .context("ML-KEM ciphertext did not arrive")??;
    ensure!(
        ct.len() == MLKEM_CT_LEN,
        "ML-KEM ciphertext must be exactly {MLKEM_CT_LEN} bytes"
    );
    let mlkem_secret = dk
        .decapsulate(Ciphertext::from(ct.as_ref()))
        .map_err(|_| anyhow!("ML-KEM-768 decapsulation failed"))?;
    let noise = handshake(
        private,
        peer,
        secret,
        mlkem_secret.as_ref(),
        &ct,
        &preamble,
        true,
    )?;
    let (mut transport, remote) = exchange(frames, noise).await?;
    if let Some(peer) = peer {
        ensure!(peer == &remote, "the target key changed");
    }
    send_record(frames, &mut transport, CONTROLLER_READY).await?;
    let ready = serde_json::from_slice(&receive_record(frames, &mut transport).await?)
        .context("bad tunnel confirmation")?;
    Ok((transport, remote, ready))
}

/// The controller's multiplexer: opens streams on request and keeps the
/// connection polled while they are in use. Requests beyond the cap wait
/// here rather than failing.
pub(crate) async fn serve_client_mux(
    mut mux: Mux,
    mut requests: mpsc::Receiver<tokio::sync::oneshot::Sender<yamux::Stream>>,
) -> Result<()> {
    let mut pending: Option<tokio::sync::oneshot::Sender<yamux::Stream>> = None;
    loop {
        if pending.as_ref().is_some_and(|slot| slot.is_closed()) {
            pending = None;
        }
        let step = poll_fn(|cx| {
            if let std::task::Poll::Ready(inbound) = mux.poll_next_inbound(cx) {
                return std::task::Poll::Ready(Step::Inbound(inbound));
            }
            if pending.is_some() {
                if let std::task::Poll::Ready(result) = mux.poll_new_outbound(cx) {
                    return std::task::Poll::Ready(Step::Opened(result));
                }
            }
            std::task::Poll::Pending
        });
        tokio::select! {
            step = step => match step {
                Step::Inbound(Some(Ok(_))) => bail!("the target opened an unexpected stream"),
                Step::Inbound(Some(Err(error))) => return Err(error.into()),
                Step::Inbound(None) => return Ok(()),
                Step::Opened(result) => {
                    if let Some(slot) = pending.take() { let _ = slot.send(result?); }
                }
            },
            request = requests.recv(), if pending.is_none() => match request {
                Some(slot) => pending = Some(slot),
                None => break,
            },
        }
    }
    poll_fn(|cx| mux.poll_close(cx)).await?;
    Ok(())
}

enum Step {
    Inbound(Option<Result<yamux::Stream, yamux::ConnectionError>>),
    Opened(Result<yamux::Stream, yamux::ConnectionError>),
}

/// Runs an authenticated controller tunnel: the carrier and the client mux.
pub(crate) async fn serve_client(
    frames: Frames,
    transport: TransportState,
    requests: mpsc::Receiver<tokio::sync::oneshot::Sender<yamux::Stream>>,
) -> Result<()> {
    let (io, pipe) = tokio::io::duplex(PIPE_CAPACITY);
    let carrying = carry(frames, transport, pipe);
    let mux = serve_client_mux(mux_connection(io, yamux::Mode::Client), requests);
    tokio::select! {
        result = carrying => result,
        result = mux => result,
    }
}
