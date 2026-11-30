//! Controller side of paired control: one tunnel per target, and the reverse
//! proxy that carries every request and socket over it.

use crate::{
    account::AccountManager,
    desktop::ROUTE_PREFIX,
    remote::{
        direct::{self, DirectAnswer, QuicBiStream},
        now_ms,
        pairing_string::{fingerprint, PublicKey},
        tunnel::{self, Frames, Mode},
    },
    store::{paired_devices as pairing, Store},
};
use anyhow::Result as AnyResult;
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt as _;
use hyper::{
    header::{HeaderMap, HeaderName, HeaderValue},
    upgrade::Upgraded,
    StatusCode,
};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fmt,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicI64, Ordering},
        Arc, Mutex as StdMutex,
    },
    task::{Context as TaskContext, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::{mpsc, oneshot, watch, Mutex, OwnedSemaphorePermit, Semaphore},
    time::timeout,
};
use tokio_tungstenite::{
    tungstenite::{protocol::Role, Error as WsError, Message},
    WebSocketStream,
};
use tokio_util::{compat::FuturesAsyncReadCompatExt, sync::CancellationToken};

/// How long a request waits for a free stream on a busy tunnel.
const STREAM_WAIT: Duration = Duration::from_secs(20);
/// Controller request admission per tunnel, classified by validated route:
/// 32 viewer upgrades (single WebSocket per viewer), 16 other long-lived
/// upgrades, 15 transient requests, and one probe slot.
pub(crate) const VIEWER_UPGRADES: usize = 32;
const OTHER_UPGRADES: usize = 16;
const TRANSIENT: usize = 15;
/// How often a live tunnel is asked whether it still answers.
const PROBE_EVERY: Duration = Duration::from_secs(15);
/// How long that probe waits for its answer before the tunnel is dropped.
const PROBE_WAIT: Duration = Duration::from_secs(10);
/// How long a request waits for a tunnel that is not open yet.
const CONNECT_WAIT: Duration = Duration::from_secs(10);
const MIN_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// A tunnel nobody used for this long stops reconnecting.
const IDLE: Duration = Duration::from_secs(600);
/// The authority the target sees on tunnelled requests. The tunnel is the
/// authentication, so no real host is claimed.
const TUNNEL_AUTHORITY: &str = "paired-device.invalid";
/// Hop-by-hop headers, which belong to one connection and not to the request.
const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Sentences the controller hands to the UI as they are.
const OFFLINE: &str = "That device is offline.";
const NOT_PAIRED: &str = "That device isn't paired with this one.";
const UNREACHABLE: &str = "Couldn't reach that device. Try again.";
const SLOW: &str = "That device is taking too long to answer.";
const STOPPED: &str = "That device stopped answering. Try again.";
const CLOSED: &str = "the tunnel is closed";
const NO_PAIRING_STARTED: &str = "Create a pairing string on this device first.";
const PAIRING_REFUSED: &str = "That device didn't accept the pairing. \
     Check that the string was pasted on the right device.";
/// Typed refusal for a viewer upgrade with no free viewer slot.
const VIEWER_CAPACITY: &str = "viewer_capacity";

/// A refused request: a sentence for the person, detail for the log.
#[derive(Debug)]
pub(crate) struct Refused {
    sentence: &'static str,
    detail: String,
    status: StatusCode,
}

impl Refused {
    fn new(sentence: &'static str, detail: impl fmt::Display) -> Self {
        Self {
            sentence,
            detail: detail.to_string(),
            status: StatusCode::BAD_GATEWAY,
        }
    }

    /// The tunnel ended before this request was given a stream.
    fn closed() -> Self {
        Self::new(STOPPED, CLOSED)
    }

    fn is_closed(&self) -> bool {
        self.sentence == STOPPED && self.detail == CLOSED
    }

    pub(crate) fn sentence(&self) -> &'static str {
        self.sentence
    }

    pub(crate) fn status(&self) -> StatusCode {
        self.status
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.detail)
    }
}

/// Which admission partition a forwarded request uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Class {
    Viewer,
    Upgrade,
    Transient,
}

/// Classifies by the validated target route, never by caller headers alone:
/// `/desktop/browser/:kind/:id/tabs/:tab/live` is a viewer upgrade.
fn classify(target: &str, upgrade: bool) -> Class {
    if !upgrade {
        return Class::Transient;
    }
    let path = target.split('?').next().unwrap_or_default();
    let segments: Vec<&str> = path.split('/').collect();
    // ["", "desktop", "browser", kind, id, "tabs", tab, "live"]
    let viewer = segments.len() == 8
        && segments[0].is_empty()
        && segments[1] == ROUTE_PREFIX.trim_start_matches('/')
        && segments[2] == "browser"
        && matches!(segments[3], "conversation" | "thread")
        && segments[5] == "tabs"
        && segments[7] == "live"
        && [segments[4], segments[6]]
            .iter()
            .all(|segment| !segment.is_empty() && segment.len() <= 128);
    if viewer {
        Class::Viewer
    } else {
        Class::Upgrade
    }
}

/// Per-class stream slots for a tunnel: `[Viewer, Upgrade, Transient]`.
struct Slots([Arc<Semaphore>; 3]);

impl Slots {
    fn new() -> Self {
        Self([
            Arc::new(Semaphore::new(VIEWER_UPGRADES)),
            Arc::new(Semaphore::new(OTHER_UPGRADES)),
            Arc::new(Semaphore::new(TRANSIENT)),
        ])
    }
    fn of(&self, class: Class) -> &Arc<Semaphore> {
        match class {
            Class::Viewer => &self.0[0],
            Class::Upgrade => &self.0[1],
            Class::Transient => &self.0[2],
        }
    }
    fn close(&self) {
        self.0.iter().for_each(|s| s.close());
    }
}

/// One stream over either the direct P2P QUIC connection (preferred when punched)
/// or the Cloudflare relay yamux tunnel (automatic fallback).
pub(crate) enum TunnelStream {
    Relay(tokio_util::compat::Compat<yamux::Stream>),
    Direct(QuicBiStream),
}

impl AsyncRead for TunnelStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match &mut *self {
            Self::Relay(s) => Pin::new(s).poll_read(cx, buf),
            Self::Direct(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for TunnelStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match &mut *self {
            Self::Relay(s) => Pin::new(s).poll_write(cx, buf),
            Self::Direct(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        match &mut *self {
            Self::Relay(s) => Pin::new(s).poll_flush(cx),
            Self::Direct(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<std::io::Result<()>> {
        match &mut *self {
            Self::Relay(s) => Pin::new(s).poll_shutdown(cx),
            Self::Direct(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

type DirectSlot = StdMutex<Option<(quinn::Endpoint, quinn::Connection)>>;

fn close_direct(direct: &DirectSlot, reason: &[u8]) {
    if let Ok(mut slot) = direct.lock() {
        if let Some((ep, _)) = slot.take() {
            ep.close(0u32.into(), reason);
        }
    }
}

/// One pinned tunnel to a target: free streams on request, kept open while it
/// is in use, shared by every request that names the same computer.
pub(crate) struct Session {
    streams: mpsc::Sender<oneshot::Sender<yamux::Stream>>,
    direct: Arc<DirectSlot>,
    direct_settled: watch::Receiver<bool>,
    slots: Slots,
    waiting: Arc<Semaphore>,
    alive: Arc<AtomicBool>,
    reply: watch::Receiver<bool>,
    cancel: CancellationToken,
}

impl Session {
    /// A free stream on this tunnel, held until the caller drops it. Viewer
    /// upgrades acquire immediately or fail with a typed `viewer_capacity`;
    /// ordinary requests keep their bounded wait.
    async fn stream(
        self: &Arc<Self>,
        class: Class,
    ) -> Result<(TunnelStream, OwnedSemaphorePermit), Refused> {
        if class == Class::Viewer {
            let permit = self
                .slots
                .of(Class::Viewer)
                .clone()
                .try_acquire_owned()
                .map_err(|_| Refused {
                    sentence: VIEWER_CAPACITY,
                    detail: "no free viewer upgrade slot".into(),
                    status: StatusCode::SERVICE_UNAVAILABLE,
                })?;
            // If direct P2P QUIC negotiation just started, wait briefly (up to 450 ms)
            // so the very first `/live` browser video socket rides QUIC instead of
            // staying pinned to the Cloudflare relay for its entire lifetime.
            if !*self.direct_settled.borrow() {
                let mut settled = self.direct_settled.clone();
                let _ = timeout(Duration::from_millis(450), settled.wait_for(|done| *done)).await;
            }
            return Ok((self.open_stream().await?, permit));
        }
        let _waiting = self
            .waiting
            .clone()
            .try_acquire_owned()
            .map_err(|_| Refused::new(SLOW, "too many waiting requests"))?;
        let waiting = async {
            let permit = self
                .slots
                .of(class)
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| Refused::closed())?;
            Ok((self.open_stream().await?, permit))
        };
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err(Refused::closed()),
            result = timeout(STREAM_WAIT, waiting) => result
                .map_err(|_| Refused::new(SLOW, "no free stream in time"))?,
        }
    }

    async fn open_stream(&self) -> Result<TunnelStream, Refused> {
        if !self.alive() {
            return Err(Refused::closed());
        }
        let direct_conn = self
            .direct
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|(_, conn)| conn.clone()));
        if let Some(conn) = direct_conn {
            if conn.close_reason().is_none() {
                if let Ok((send, recv)) = conn.open_bi().await {
                    return Ok(TunnelStream::Direct(QuicBiStream::new(send, recv)));
                }
            }
            close_direct(&self.direct, b"fallback");
        }
        self.open_relay_stream().await.map(TunnelStream::Relay)
    }

    async fn open_relay_stream(
        &self,
    ) -> Result<tokio_util::compat::Compat<yamux::Stream>, Refused> {
        if !self.alive() {
            return Err(Refused::closed());
        }
        let (slot, stream) = oneshot::channel();
        self.streams
            .send(slot)
            .await
            .map_err(|_| Refused::closed())?;
        stream
            .await
            .map(FuturesAsyncReadCompatExt::compat)
            .map_err(|_| Refused::closed())
    }

    async fn relay_http(
        &self,
        request: hyper::Request<axum::body::Body>,
    ) -> AnyResult<hyper::Response<hyper::body::Incoming>> {
        let stream = self.open_relay_stream().await.map_err(anyhow::Error::msg)?;
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        Ok(sender.send_request(request).await?)
    }

    fn alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed) && !self.cancel.is_cancelled()
    }

    /// Resolves once this tunnel is gone.
    async fn closed(&self) {
        let mut reply = self.reply.clone();
        let _ = reply.wait_for(|closed| *closed).await;
    }

    /// Ends the tunnel now, for a request that stopped being answered.
    fn kill(&self) {
        self.slots.close();
        self.cancel.cancel();
        close_direct(&self.direct, b"killed");
    }
}

/// The tunnel state of one target, shared by every request to it.
#[derive(Clone)]
struct Target {
    live: watch::Receiver<Option<Arc<Session>>>,
    used: Arc<AtomicI64>,
    peer: PublicKey,
    cancel: CancellationToken,
    /// Why the last open attempt failed, for the request that waited for it.
    failure: Arc<StdMutex<Option<&'static str>>>,
}

impl Target {
    /// The reason to give a request that waited for a tunnel that never came.
    fn refusal(&self, detail: &'static str) -> Refused {
        let sentence = self
            .failure
            .lock()
            .ok()
            .and_then(|failure| *failure)
            .unwrap_or(OFFLINE);
        Refused::new(sentence, detail)
    }
}

pub struct Proxy {
    store: Arc<Store>,
    account: Arc<AccountManager>,
    public_key: PublicKey,
    targets: Mutex<HashMap<String, Target>>,
    changes: Mutex<()>,
    pairings: StdMutex<HashMap<String, Arc<CancellationToken>>>,
}

impl Proxy {
    pub fn new(store: Arc<Store>, account: Arc<AccountManager>) -> AnyResult<Arc<Self>> {
        Ok(Arc::new(Self {
            public_key: pairing::identity_public_key(&store)?,
            store,
            account,
            targets: Mutex::new(HashMap::new()),
            changes: Mutex::new(()),
            pairings: StdMutex::new(HashMap::new()),
        }))
    }

    async fn pinned_key(&self, device: &str) -> Result<PublicKey, Refused> {
        pairing::pinned_key(&self.store, device.to_owned())
            .await
            .map_err(|error| Refused::new(UNREACHABLE, error))?
            .ok_or_else(|| Refused::new(NOT_PAIRED, "this device has no pin for that device"))
    }

    /// Completes a pairing this installation started: one KXpsk2 handshake
    /// keyed with the invitation's secret, then the target's key is pinned.
    pub(crate) async fn pair(
        self: &Arc<Self>,
        device: &str,
        named: Option<(String, Option<String>)>,
    ) -> Result<Value, Refused> {
        let changes = self.changes.lock().await;
        let cancel = Arc::new(CancellationToken::new());
        {
            let mut attempts = self.pairings.lock().unwrap();
            attempts.retain(|_, token| !token.is_cancelled());
            if attempts.contains_key(device) {
                return Err(Refused::new(SLOW, "pairing is already running"));
            }
            attempts.insert(device.to_owned(), cancel.clone());
        }
        let _cleanup = cancel.as_ref().clone().drop_guard();
        drop(changes);
        let pairing = async {
            let invitation = pairing::open_invitation(&self.store)
                .await
                .map_err(|error| Refused::new(UNREACHABLE, error))?
                .ok_or_else(|| Refused::new(NO_PAIRING_STARTED, "no open invitation"))?;
            let private = pairing::private_key(&self.store)
                .map_err(|error| Refused::new(NO_PAIRING_STARTED, error))?;
            let (target, ready) = timeout(tunnel::HANDSHAKE_DEADLINE, async {
                let socket = tunnel::connect_tunnel_socket(&self.account, device)
                    .await
                    .map_err(hosted_refusal)?;
                let mut frames = Frames::from_socket(socket);
                let (_, remote, ready) = tunnel::authenticate_controller(
                    &mut frames,
                    &private,
                    self.public_key,
                    None,
                    Some(&invitation.secret),
                    Mode::Pair,
                )
                .await
                .map_err(|error| Refused::new(PAIRING_REFUSED, error))?;
                Ok::<(PublicKey, tunnel::TargetReady), Refused>((remote, ready))
            })
            .await
            .map_err(|_| Refused::new(UNREACHABLE, "pairing timed out"))??;
            // The account list names the computer when it is listed; otherwise the
            // name the target gave inside the tunnel is the only one there is.
            let (name, kind) = named.unwrap_or((ready.name, ready.kind));
            let _changes = self.changes.lock().await;
            if cancel.is_cancelled() {
                return Err(Refused::new(NOT_PAIRED, "pairing was cancelled"));
            }
            pairing::pin_target(
                &self.store,
                target,
                name.clone(),
                kind,
                invitation.id.clone(),
                device.to_owned(),
            )
            .await
            .map_err(|error| Refused::new(PAIRING_REFUSED, error))?;
            Ok(json!({
                "paired": true,
                "deviceId": device,
                "name": name,
                "fingerprint": fingerprint(&target),
            }))
        };
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(Refused::new(NOT_PAIRED, "pairing was cancelled")),
            result = pairing => result,
        };
        let mut attempts = self.pairings.lock().unwrap();
        if attempts
            .get(device)
            .is_some_and(|current| Arc::ptr_eq(current, &cancel))
        {
            attempts.remove(device);
        }
        result
    }

    pub(crate) async fn unpair(&self, selector: String) -> AnyResult<pairing::Removed> {
        let _changes = self.changes.lock().await;
        let removed = pairing::unpair(&self.store, selector).await?;
        for (_, attempt) in self.pairings.lock().unwrap().drain() {
            attempt.cancel();
        }
        self.targets.lock().await.retain(|_, target| {
            if target.peer != removed.public_key {
                return true;
            }
            target.cancel.cancel();
            if let Some(session) = target.live.borrow().as_ref() {
                session.kill();
            }
            false
        });
        Ok(removed)
    }

    /// Forwards one request over the tunnel to `device`, streaming the request
    /// body in and the response body out, and relaying an upgrade if asked.
    pub(crate) async fn forward(
        self: &Arc<Self>,
        device: &str,
        target: String,
        request: axum::extract::Request,
    ) -> Result<axum::response::Response, Refused> {
        if request.headers().contains_key(hyper::header::UPGRADE) {
            return self.upgrade(device, target, request).await;
        }
        let (stream, slot) = self.stream(device, Class::Transient).await?;
        let (parts, body) = request.into_parts();
        let mut outgoing = hyper::Request::builder()
            .method(parts.method)
            .version(parts.version)
            .uri(target)
            .body(body)
            .map_err(|error| Refused::new(UNREACHABLE, error))?;
        copy_headers(&parts.headers, outgoing.headers_mut(), true);
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|error| Refused::new(UNREACHABLE, error))?;
        tokio::spawn(async move {
            let _ = connection.await;
            drop(slot);
        });
        // No deadline of its own: a slow handler keeps its stream, and a dead
        // tunnel is caught by the probe, which fails this connection too.
        let response = sender.send_request(outgoing).await.map_err(|error| {
            Refused::new(
                STOPPED,
                format!("no response from the other device: {error}"),
            )
        })?;
        Ok(response_from(response))
    }

    /// Relays an upgraded socket: bytes for most, WebSocket messages for the
    /// event socket, whose account and remote events stay where they happened.
    async fn upgrade(
        self: &Arc<Self>,
        device: &str,
        target: String,
        mut request: axum::extract::Request,
    ) -> Result<axum::response::Response, Refused> {
        let (stream, slot) = self.stream(device, classify(&target, true)).await?;
        let client = hyper::upgrade::on(&mut request);
        let (parts, _) = request.into_parts();
        let mut outgoing = hyper::Request::builder()
            .method(parts.method)
            .version(parts.version)
            .uri(target.clone())
            .body(axum::body::Body::empty())
            .map_err(|error| Refused::new(UNREACHABLE, error))?;
        // An upgrade request carries its handshake headers untouched.
        copy_headers(&parts.headers, outgoing.headers_mut(), false);
        let slot = Arc::new(slot);
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|error| Refused::new(UNREACHABLE, error))?;
        // Upgrades need the connection driven in upgrade mode. The slot outlives
        // both this task and the relay, whichever finishes last.
        let driven = slot.clone();
        tokio::spawn(async move {
            let _ = connection.with_upgrades().await;
            drop(driven);
        });
        let mut response = sender.send_request(outgoing).await.map_err(|error| {
            Refused::new(
                STOPPED,
                format!("no answer to the upgrade request: {error}"),
            )
        })?;
        if response.status() != StatusCode::SWITCHING_PROTOCOLS {
            return Ok(response_from(response));
        }
        let other = hyper::upgrade::on(&mut response);
        let mut answer =
            axum::response::Response::builder().status(StatusCode::SWITCHING_PROTOCOLS);
        for (name, value) in response.headers() {
            if name != hyper::header::CONTENT_LENGTH {
                answer = answer.header(name, value);
            }
        }
        let answer = answer
            .body(axum::body::Body::empty())
            .map_err(|error| Refused::new(UNREACHABLE, error))?;
        let events = target.split('?').next() == Some(format!("{ROUTE_PREFIX}/events").as_str());
        tokio::spawn(async move {
            let relayed = async {
                let (client, other) = tokio::try_join!(client, other)?;
                if events {
                    relay_events(client, other).await
                } else {
                    let mut client = TokioIo::new(client);
                    let mut other = TokioIo::new(other);
                    tokio::io::copy_bidirectional(&mut client, &mut other).await?;
                    Ok(())
                }
            };
            if let Err(error) = relayed.await {
                tracing::debug!("Paired socket ended: {error}");
            }
            drop(slot);
        });
        Ok(answer)
    }

    /// A free stream to `device`. A tunnel that ends before handing one out
    /// has carried nothing of this request, so the request waits for the next
    /// tunnel instead of failing.
    async fn stream(
        self: &Arc<Self>,
        device: &str,
        class: Class,
    ) -> Result<(TunnelStream, OwnedSemaphorePermit), Refused> {
        let deadline = tokio::time::Instant::now() + CONNECT_WAIT;
        loop {
            let session = self.session(device).await?;
            match session.stream(class).await {
                Err(refused) if refused.is_closed() && tokio::time::Instant::now() < deadline => {
                    session.closed().await;
                }
                result => return result,
            }
        }
    }

    /// The live session for `device`, waiting for a tunnel that is still being
    /// opened, or replacing one that just ended, rather than starting a second.
    async fn session(self: &Arc<Self>, device: &str) -> Result<Arc<Session>, Refused> {
        let target = self.target(device).await?;
        target.used.store(now_ms(), Ordering::Relaxed);
        let mut live = target.live.clone();
        let current = |live: &mut watch::Receiver<Option<Arc<Session>>>| {
            live.borrow_and_update()
                .clone()
                .filter(|session| session.alive())
        };
        if let Some(session) = current(&mut live) {
            return Ok(session);
        }
        loop {
            match timeout(CONNECT_WAIT, live.changed()).await {
                Ok(Ok(())) => {
                    if let Some(session) = current(&mut live) {
                        return Ok(session);
                    }
                }
                Ok(Err(_)) => return Err(target.refusal("the tunnel task stopped")),
                Err(_) => return Err(target.refusal("no tunnel within the wait")),
            }
        }
    }

    async fn target(self: &Arc<Self>, device: &str) -> Result<Target, Refused> {
        let _changes = self.changes.lock().await;
        let peer = self.pinned_key(device).await?;
        let mut targets = self.targets.lock().await;
        if let Some(target) = targets.get(device) {
            if target.live.has_changed().is_ok() {
                return Ok(target.clone());
            }
        }
        let (ended, live) = watch::channel(None);
        let target = Target {
            live,
            used: Arc::new(AtomicI64::new(now_ms())),
            peer,
            cancel: CancellationToken::new(),
            failure: Arc::default(),
        };
        targets.insert(device.to_owned(), target.clone());
        let proxy = self.clone();
        let name = device.to_owned();
        let (cancel, used, failure) = (
            target.cancel.clone(),
            target.used.clone(),
            target.failure.clone(),
        );
        tokio::spawn(async move { proxy.supervise(name, ended, used, cancel, failure).await });
        Ok(target)
    }

    /// Keeps one tunnel open for `device`, reconnecting with bounded backoff
    /// until the target is unreachable and nobody has used it for a while.
    async fn supervise(
        self: Arc<Self>,
        device: String,
        ended: watch::Sender<Option<Arc<Session>>>,
        used: Arc<AtomicI64>,
        cancel: CancellationToken,
        failure: Arc<StdMutex<Option<&'static str>>>,
    ) {
        let running = async {
            let mut backoff = MIN_BACKOFF;
            loop {
                match self.open(&device, cancel.child_token()).await {
                    Ok(session) => {
                        backoff = MIN_BACKOFF;
                        if let Ok(mut slot) = failure.lock() {
                            *slot = None;
                        }
                        ended.send_replace(Some(session.clone()));
                        tokio::select! {
                            () = session.closed() => {}
                            () = probe(&device, &session) => {}
                        }
                        session.kill();
                        ended.send_replace(None);
                        tokio::time::sleep(MIN_BACKOFF).await;
                    }
                    Err(error) => {
                        tracing::info!("Tunnel to {device} is not open: {error}");
                        if let Ok(mut slot) = failure.lock() {
                            *slot = Some(error.sentence());
                        }
                        if idled(&used) {
                            break;
                        }
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(MAX_BACKOFF);
                    }
                }
                if idled(&used) {
                    break;
                }
            }
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => {},
            () = running => {},
        }
        if let Some(session) = ended.borrow().as_ref() {
            session.kill();
        }
        ended.send_replace(None);
    }

    async fn open(&self, device: &str, cancel: CancellationToken) -> Result<Arc<Session>, Refused> {
        let peer = self.pinned_key(device).await?;
        let private =
            pairing::private_key(&self.store).map_err(|error| Refused::new(NOT_PAIRED, error))?;
        let socket = timeout(
            tunnel::HANDSHAKE_DEADLINE,
            tunnel::connect_tunnel_socket(&self.account, device),
        )
        .await
        .map_err(|_| Refused::new(OFFLINE, "the tunnel socket timed out"))?
        .map_err(hosted_refusal)?;
        let mut frames = Frames::from_socket(socket);
        let (transport, _, _) = timeout(
            tunnel::HANDSHAKE_DEADLINE,
            tunnel::authenticate_controller(
                &mut frames,
                &private,
                self.public_key,
                Some(&peer),
                None,
                Mode::Pinned,
            ),
        )
        .await
        .map_err(|_| Refused::new(UNREACHABLE, "the tunnel handshake timed out"))?
        .map_err(|error| Refused::new(UNREACHABLE, error))?;
        let (streams, requests) = mpsc::channel(tunnel::MAX_STREAMS);
        let (ended, reply) = watch::channel(false);
        let (direct_done, direct_settled) = watch::channel(direct::disabled());
        let alive = Arc::new(AtomicBool::new(true));
        let direct = Arc::new(StdMutex::new(None));
        let session = Arc::new(Session {
            streams,
            direct: direct.clone(),
            direct_settled,
            // Request partitions; the probe opens its stream outside them, so
            // one stream always stays available for liveness.
            slots: Slots::new(),
            waiting: Arc::new(Semaphore::new(tunnel::MAX_STREAMS)),
            alive: alive.clone(),
            reply,
            cancel: cancel.clone(),
        });
        let named = device.to_owned();
        let cleanup_direct = direct.clone();
        tokio::spawn(async move {
            // Served on a task of its own so a panic is reported and the
            // session still ends, which is what starts the next tunnel.
            let mut running = tokio::spawn(tunnel::serve_client(frames, transport, requests));
            tokio::select! {
                joined = &mut running => match joined {
                    Ok(Ok(())) => tracing::info!("Paired tunnel to {named} ended"),
                    Ok(Err(error)) => tracing::info!("Paired tunnel to {named} ended: {error:#}"),
                    Err(error) => tracing::error!("Paired tunnel to {named} crashed: {error}"),
                },
                () = cancel.cancelled() => running.abort(),
            }
            alive.store(false, Ordering::Relaxed);
            close_direct(&cleanup_direct, b"session_ended");
            ended.send_replace(true);
        });
        if !direct::disabled() {
            let (direct_device, direct_session) = (device.to_owned(), session.clone());
            tokio::spawn(async move {
                upgrade_direct(&direct_device, &direct_session, direct_done).await;
            });
        }
        Ok(session)
    }
}

/// Attempts a background direct P2P QUIC upgrade over the authenticated relay tunnel.
/// On success, future streams (including browser video & chat) bypass the Cloudflare
/// relay completely. On failure (blocked UDP / symmetric NAT), stays on the relay.
async fn upgrade_direct(device: &str, session: &Arc<Session>, direct_done: watch::Sender<bool>) {
    let attempt = async {
        let prepared = direct::PreparedClient::prepare().await?;
        let request = hyper::Request::builder()
            .method(hyper::Method::POST)
            .uri(direct::DIRECT_OFFER_PATH)
            .header(hyper::header::HOST, TUNNEL_AUTHORITY)
            .header(hyper::header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(serde_json::to_vec(&prepared.offer)?))?;
        let response = timeout(Duration::from_secs(5), session.relay_http(request))
            .await
            .map_err(|_| anyhow::anyhow!("direct-offer signaling timed out"))??;
        anyhow::ensure!(
            response.status() == StatusCode::OK,
            "target declined direct P2P upgrade ({})",
            response.status()
        );
        let bytes = response.into_body().collect().await?.to_bytes();
        let answer: DirectAnswer = serde_json::from_slice(&bytes)?;
        prepared.finish(answer).await
    };
    match attempt.await {
        Ok((endpoint, conn)) => {
            if !session.alive() {
                endpoint.close(0u32.into(), b"session_closed");
                direct_done.send_replace(true);
                return;
            }
            tracing::info!(
                "Direct P2P QUIC tunnel active to {device} ({}, rtt={}ms; bypassing relay)",
                conn.remote_address(),
                conn.rtt().as_millis(),
            );
            if let Ok(mut slot) = session.direct.lock() {
                *slot = Some((endpoint, conn.clone()));
            }
            direct_done.send_replace(true);
            let watcher = session.clone();
            let dev = device.to_owned();
            tokio::spawn(async move {
                tokio::select! {
                    reason = conn.closed() => {
                        tracing::info!("Direct P2P QUIC tunnel to {dev} closed ({reason}); falling back to relay");
                    }
                    () = watcher.cancel.cancelled() => {}
                }
                close_direct(&watcher.direct, b"closed");
            });
        }
        Err(error) => {
            direct_done.send_replace(true);
            tracing::info!("Direct P2P QUIC unavailable for {device} ({error:#}); using relay");
        }
    }
}

/// Keeps proving that a live tunnel still answers: a stream, `GET /ping`, and a
/// bounded wait. Probing over the relay keeps the fallback path warm while QUIC
/// maintains its own 10 s keep-alive.
async fn probe(device: &str, session: &Arc<Session>) {
    let ping_uri = format!("{ROUTE_PREFIX}/ping");
    loop {
        tokio::time::sleep(PROBE_EVERY).await;
        let checked = async {
            let request = hyper::Request::builder()
                .method(hyper::Method::GET)
                .uri(&ping_uri)
                .header(hyper::header::HOST, TUNNEL_AUTHORITY)
                .body(axum::body::Body::empty())?;
            Ok::<_, anyhow::Error>(session.relay_http(request).await?.status())
        };
        let failure = match timeout(PROBE_WAIT, checked).await {
            Ok(Ok(StatusCode::NO_CONTENT)) => None,
            Ok(Ok(status)) => Some(format!("the probe answered {status}")),
            Ok(Err(error)) => Some(format!("{error:#}")),
            Err(_) => Some("the probe did not answer in time".to_owned()),
        };
        if let Some(detail) = failure {
            tracing::warn!("Tunnel to {device} failed its probe: {detail}");
            session.kill();
            return;
        }
    }
}

/// A hosted refusal of the tunnel socket: only "no such connected device"
/// means the other computer is simply offline.
fn hosted_refusal(error: anyhow::Error) -> Refused {
    let offline = error.downcast_ref::<WsError>().is_some_and(
        |error| matches!(error, WsError::Http(r) if r.status() == StatusCode::NOT_FOUND),
    );
    Refused::new(if offline { OFFLINE } else { UNREACHABLE }, error)
}

fn response_from(response: hyper::Response<hyper::body::Incoming>) -> axum::response::Response {
    let (parts, body) = response.into_parts();
    let mut response = axum::response::Response::from_parts(parts, axum::body::Body::new(body));
    for name in HOP_BY_HOP {
        response.headers_mut().remove(HeaderName::from_static(name));
    }
    response
}

fn copy_headers(headers: &HeaderMap, target: &mut HeaderMap, strip_hop_by_hop: bool) {
    for (name, value) in headers {
        if name == hyper::header::HOST || (strip_hop_by_hop && HOP_BY_HOP.contains(&name.as_str()))
        {
            continue;
        }
        target.append(name.clone(), value.clone());
    }
    target.insert(
        hyper::header::HOST,
        HeaderValue::from_static(TUNNEL_AUTHORITY),
    );
}

fn idled(used: &AtomicI64) -> bool {
    now_ms().saturating_sub(used.load(Ordering::Relaxed)) > IDLE.as_millis() as i64
}

/// Relays the event socket message by message, keeping the other computer's
/// own events there; binary frames pass through untouched.
async fn relay_events(client: Upgraded, other: Upgraded) -> AnyResult<()> {
    let mut client =
        WebSocketStream::from_raw_socket(TokioIo::new(client), Role::Server, None).await;
    let mut other = WebSocketStream::from_raw_socket(TokioIo::new(other), Role::Client, None).await;
    loop {
        tokio::select! {
            message = other.next() => {
                let Some(Ok(message)) = message else { break };
                if belongs_here(&message) && client.send(message).await.is_err() {
                    break;
                }
            }
            message = client.next() => {
                let Some(Ok(message)) = message else { break };
                if other.send(message).await.is_err() {
                    break;
                }
            }
        }
    }
    let _ = client.close(None).await;
    let _ = other.close(None).await;
    Ok(())
}

/// The account and Remote Access events of the other computer are about that
/// computer, so they never reach this one. Its index of its own paired
/// computers is the same: pairing is not transitive (plan 041, constraint 2).
fn belongs_here(message: &Message) -> bool {
    let Message::Text(text) = message else {
        return true;
    };
    match serde_json::from_str::<Value>(text) {
        Ok(value) => !matches!(
            value.get("type").and_then(Value::as_str),
            Some(
                "account"
                    | "remote"
                    | "remote.conversations"
                    | "remote.threads"
                    | "remote.routines"
                    | "remote.devices"
            )
        ),
        Err(_) => true,
    }
}
