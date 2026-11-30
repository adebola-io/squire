//! Outbound hosted-MCP device connection.
//!
//! The hosted Worker owns the public MCP endpoint. This module keeps one
//! authenticated WebSocket to the Worker while Remote Access is enabled and
//! executes the tool operations it receives through Squire's normal tool path.

use crate::{
    account::{AccountManager, Revoked},
    remote::{
        catalog, now_ms,
        pairing_string::PublicKey,
        protocol::{self, Incoming, NativeError, Outgoing},
        tunnel, websocket,
    },
    state::AppState,
    store::{paired_devices as pairing, Store},
    tools,
};
use anyhow::{bail, Result};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, LazyLock, Mutex as StdMutex, OnceLock},
    time::Duration,
};
use tokio::{
    sync::{broadcast, mpsc, Mutex, OnceCell},
    time::Instant,
};
use tokio_tungstenite::tungstenite::{protocol::WebSocketConfig, Error as WsError, Message};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const UUID_KEY: &str = "installation_uuid";
const CONNECT_PATH: &str = "/api/remote/connect";
const DEVICES_PATH: &str = "/api/remote/devices";
const MIN_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// Connection events kept for the Diagnostics panel.
const MAX_EVENTS: usize = 50;
/// The relay refuses a ninth tunnel; refusing here keeps the two in step.
const MAX_TUNNELS: usize = 8;
/// Records waiting to leave through the device socket, shared by all tunnels.
/// Kept compact (32 records = ~512 KiB) so interactive input never queues
/// behind megabytes of video frames in the shared FIFO.
const TUNNEL_OUTBOX: usize = 32;

pub(crate) static REMOTE_EVENT: LazyLock<Arc<str>> =
    LazyLock::new(|| Arc::from(r#"{"type":"remote"}"#));

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Disabled,
    Connecting,
    Connected,
    Reconnecting,
    SignedOut,
    Revoked,
    Incompatible,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub state: State,
    pub enabled: bool,
    pub account_connected: bool,
    pub device_name: String,
    /// The operating system as people name it, such as "macOS 26.0".
    pub os: String,
    pub mcp_url: String,
    /// This computer's id on the hosted service, once it has registered.
    pub device_id: Option<String>,
    pub protocol_version: u32,
    /// Connection attempts since the last success; 0 while connected.
    pub attempt: u32,
    /// Unix milliseconds when the current socket opened, while connected.
    pub connected_since: Option<i64>,
    /// Unix milliseconds of the last lease this side sent.
    pub last_lease_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub error_at: Option<i64>,
    /// Newest first.
    pub events: Vec<Event>,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    Info,
    Success,
    Error,
}

/// One line in the Diagnostics panel's event list.
#[derive(Debug, Clone, Serialize)]
pub struct Event {
    pub at: i64,
    pub tone: Tone,
    pub text: String,
}

/// An app with a grant to reach this computer, from the hosted service.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteApp {
    pub name: String,
    pub granted_at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteApps {
    /// Unix milliseconds when this computer was first registered.
    pub registered_at: Option<i64>,
    pub apps: Vec<RemoteApp>,
}

struct Inner {
    state: State,
    account_id: Option<String>,
    error: Option<String>,
    error_at: Option<i64>,
    supervisor: Option<CancellationToken>,
    attempt: u32,
    /// Whether the current supervisor has had a socket open; losing one is
    /// "reconnecting", never having had one is still "connecting".
    ever_connected: bool,
    connected_since: Option<i64>,
    last_lease_at: Option<i64>,
    events: VecDeque<Event>,
}

impl Inner {
    fn push_event(&mut self, tone: Tone, text: impl Into<String>) {
        if self.events.len() >= MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(Event {
            at: now_ms(),
            tone,
            text: text.into(),
        });
    }

    fn connecting_state(&self) -> State {
        if self.ever_connected {
            State::Reconnecting
        } else {
            State::Connecting
        }
    }
}

/// "macOS 26.0", "Windows 11 (26100)", "Linux 6.8" — what the account page
/// and the Connections header show for this computer.
fn os_label() -> String {
    let name = match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    };
    match sysinfo::System::os_version() {
        Some(version) if !version.trim().is_empty() => format!("{name} {}", version.trim()),
        _ => name.to_string(),
    }
}

/// One computer on the account, as the hosted service lists it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountDevice {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub kind: Option<String>,
    /// Whether this installation pinned it as a target.
    #[serde(default)]
    pub paired: bool,
}

#[derive(Deserialize)]
struct DeviceList {
    devices: Vec<AccountDevice>,
}

struct InstallationRow {
    account_id: Option<String>,
    enabled: bool,
    device_id: Option<String>,
}

/// One open tunnel through the relay: its record queue, the controller that
/// authenticated it, and the socket messages its teardown must send.
struct Tunnel {
    id: Uuid,
    inbox: tunnel::RelayInbox,
    cancel: CancellationToken,
    controller: Arc<StdMutex<Option<PublicKey>>>,
    /// Why the tunnel is closing, for the relay's message.
    reason: StdMutex<Option<String>>,
    outgoing: mpsc::Sender<Outgoing>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Disposition {
    Retry,
    Stop,
}

struct Call {
    id: String,
    name: String,
    arguments: Value,
    client: String,
}

/// Owns the device identity and its reconnecting hosted connection.
pub struct Manager {
    store: Arc<Store>,
    account: Arc<AccountManager>,
    events: broadcast::Sender<Arc<str>>,
    uuid: OnceLock<String>,
    name: OnceLock<String>,
    identity: OnceCell<super::device_identity::DeviceIdentity>,
    os: LazyLock<String>,
    inner: Mutex<Inner>,
    tunnels: StdMutex<HashMap<Uuid, Arc<Tunnel>>>,
    calls: Arc<Mutex<HashMap<String, CancellationToken>>>,
}

impl Manager {
    pub fn new(
        store: Arc<Store>,
        account: Arc<AccountManager>,
        events: broadcast::Sender<Arc<str>>,
    ) -> Result<Self> {
        Ok(Self {
            store,
            account,
            events,
            uuid: OnceLock::new(),
            name: OnceLock::new(),
            identity: OnceCell::new(),
            os: LazyLock::new(os_label),
            inner: Mutex::new(Inner {
                state: State::Disabled,
                account_id: None,
                error: None,
                error_at: None,
                supervisor: None,
                attempt: 0,
                ever_connected: false,
                connected_since: None,
                last_lease_at: None,
                events: VecDeque::new(),
            }),
            tunnels: StdMutex::new(HashMap::new()),
            calls: Arc::default(),
        })
    }

    /// Starts the connection supervisor and reacts to account changes. The
    /// application state is attached once so tool dispatch can use the same
    /// execution path as local clients.
    pub fn attach(self: &Arc<Self>, state: AppState) {
        let manager = self.clone();
        tokio::spawn(async move {
            let mut events = manager.events.subscribe();
            manager.refresh(state.clone()).await;
            loop {
                match events.recv().await {
                    Ok(event)
                        if event.as_ref() == crate::account::ACCOUNT_EVENT.as_ref()
                            || event.as_ref() == REMOTE_EVENT.as_ref() =>
                    {
                        manager.refresh(state.clone()).await;
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        manager.refresh(state.clone()).await;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    /// Probe hardware only for enabled Remote Access, once per process.
    /// The first hello shares this task if the result is still pending.
    fn warm_device_identity(self: &Arc<Self>) {
        if self.identity.get().is_some() {
            return;
        }
        let manager = self.clone();
        tokio::spawn(async move {
            manager
                .identity
                .get_or_init(super::device_identity::detect)
                .await;
        });
    }

    pub async fn status(&self) -> Result<Status> {
        let row = self.installation()?;
        let account_connected = row.as_ref().is_some_and(|row| row.account_id.is_some());
        let inner = self.inner.lock().await;
        Ok(Status {
            // The socket also stays open for paired control, so report what it is
            // doing rather than what Remote Access alone would do.
            state: if account_connected {
                inner.state
            } else {
                State::SignedOut
            },
            enabled: row.as_ref().is_some_and(|row| row.enabled),
            account_connected,
            device_name: self.device_name().await,
            os: (*self.os).clone(),
            mcp_url: self
                .account
                .endpoint("/mcp")
                .map(|url| url.to_string())
                .unwrap_or_default(),
            device_id: row.and_then(|row| row.device_id),
            protocol_version: protocol::PROTOCOL_VERSION,
            attempt: inner.attempt,
            connected_since: inner.connected_since,
            last_lease_at: inner.last_lease_at,
            error: inner.error.clone(),
            error_at: inner.error_at,
            events: inner.events.iter().rev().cloned().collect(),
        })
    }

    /// The apps with a grant to reach this computer, and when it was
    /// registered. Empty when signed out or never registered.
    pub async fn apps(&self) -> Result<RemoteApps> {
        if !self
            .installation()?
            .is_some_and(|row| row.account_id.is_some())
        {
            return Ok(RemoteApps::default());
        }
        let uuid = self.installation_uuid()?;
        let body = check_hosted(
            self.account
                .post_hosted_json(
                    &format!("{DEVICES_PATH}/apps"),
                    &json!({ "installationUuid": uuid }),
                )
                .await?,
        )
        .await?;
        Ok(serde_json::from_str(&body)?)
    }

    /// Enables or disables hosted access. Enabling registers this installation
    /// with the hosted service before opening a socket; failures stay visible
    /// and retry in the background instead of silently turning the feature off.
    pub async fn set_enabled(self: &Arc<Self>, state: &AppState, enabled: bool) -> Result<Status> {
        let Some(account_id) = self.installation()?.and_then(|row| row.account_id) else {
            bail!("Connect a Squire account before enabling Remote Access");
        };
        {
            let calls = self.calls.lock().await;
            self.set_remote_enabled(enabled).await?;
            if !enabled {
                for cancellation in calls.values() {
                    cancellation.cancel();
                }
            }
        }
        if enabled {
            self.warm_device_identity();
            self.inner.lock().await.error = None;
            if let Err(error) = self.register_device(true).await {
                self.record_error(&format!("{error:#}")).await;
            }
            self.start_supervisor(state.clone(), account_id).await;
        } else {
            if let Err(error) = self.disable_remote_device().await {
                tracing::warn!("Could not disable hosted device: {error:#}");
            }
            // Paired control keeps the relay socket; nothing else does.
            self.refresh(state.clone()).await;
        }
        self.status().await
    }

    async fn refresh(self: &Arc<Self>, state: AppState) {
        let row = match self.installation() {
            Ok(row) => row,
            Err(error) => {
                tracing::warn!("Could not read Remote Access state: {error:#}");
                return;
            }
        };
        let Some(InstallationRow {
            account_id: Some(account_id),
            enabled,
            ..
        }) = row
        else {
            self.settle(State::SignedOut).await;
            return;
        };
        if !enabled
            && !self
                .store
                .read_blocking(pairing::has_pairing)
                .unwrap_or(false)
        {
            self.settle(State::Disabled).await;
            return;
        }
        self.warm_device_identity();
        self.start_supervisor(state.clone(), account_id).await;
    }

    /// The stopped counterpart of `start_supervisor`'s same-account no-op.
    /// Account events arrive in bursts; once stopped in `state`, another one
    /// must not clear the reason the connection stopped (for example, that
    /// this computer was removed from Remote Access) or emit again.
    async fn settle(&self, state: State) {
        {
            let inner = self.inner.lock().await;
            if inner.supervisor.is_none() && inner.state == state {
                return;
            }
        }
        self.stop_supervisor(state, None).await;
    }

    /// Restarting for the same account is a no-op. ACCOUNT_EVENT also fires for
    /// approval progress and is easy to trigger in bursts; a reconnect here
    /// would abort in-flight remote calls for no reason.
    async fn start_supervisor(self: &Arc<Self>, state: AppState, account_id: String) {
        let cancel = CancellationToken::new();
        {
            let mut inner = self.inner.lock().await;
            if inner.supervisor.is_some() && inner.account_id.as_deref() == Some(&account_id) {
                return;
            }
            if let Some(old) = inner.supervisor.take() {
                old.cancel();
            }
            inner.state = State::Connecting;
            inner.account_id = Some(account_id);
            inner.error = None;
            inner.error_at = None;
            inner.attempt = 0;
            inner.ever_connected = false;
            inner.connected_since = None;
            inner.supervisor = Some(cancel.clone());
            inner.push_event(Tone::Info, "Connecting");
        }
        self.emit();
        let manager = self.clone();
        tokio::spawn(async move { manager.supervise(state, cancel).await });
    }

    async fn stop_supervisor(&self, state: State, error: Option<String>) {
        {
            let mut inner = self.inner.lock().await;
            if let Some(cancel) = inner.supervisor.take() {
                cancel.cancel();
            }
            let changed = inner.state != state;
            inner.state = state;
            inner.account_id = None;
            inner.attempt = 0;
            inner.connected_since = None;
            inner.error_at = error.as_ref().map(|_| now_ms());
            match &error {
                Some(message) => inner.push_event(Tone::Error, message.clone()),
                None if changed => inner.push_event(Tone::Info, stopped_label(state)),
                None => {}
            }
            inner.error = error;
        }
        self.emit();
    }

    async fn supervise(self: Arc<Self>, state: AppState, cancel: CancellationToken) {
        let mut backoff = MIN_BACKOFF;
        loop {
            if cancel.is_cancelled() {
                return;
            }
            {
                let mut inner = self.inner.lock().await;
                inner.attempt += 1;
                inner.state = inner.connecting_state();
            }
            self.emit();
            match self.connect_once(&state, &cancel).await {
                Ok(()) if !cancel.is_cancelled() => {
                    backoff = MIN_BACKOFF;
                    {
                        let mut inner = self.inner.lock().await;
                        inner.push_event(Tone::Info, "Connection closed by the hosted service");
                        inner.state = State::Reconnecting;
                        inner.connected_since = None;
                    }
                    self.emit();
                }
                Ok(()) => return,
                Err(ConnectionError {
                    disposition,
                    state,
                    message,
                    disable_remote,
                }) => {
                    if disable_remote {
                        let _ = self.set_remote_enabled(false).await;
                    }
                    if disposition == Disposition::Stop {
                        self.stop_supervisor(state, Some(message)).await;
                        return;
                    }
                    {
                        let mut inner = self.inner.lock().await;
                        inner.state = inner.connecting_state();
                    }
                    self.record_error(&message).await;
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                }
            }
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(backoff) => {}
            }
        }
    }

    async fn connect_once(
        self: &Arc<Self>,
        state: &AppState,
        cancel: &CancellationToken,
    ) -> Result<(), ConnectionError> {
        let token = match self.account.access_token().await {
            Ok(token) => token,
            Err(error) => {
                let revoked = error.downcast_ref::<Revoked>().is_some();
                return Err(ConnectionError {
                    disposition: Disposition::Stop,
                    state: if revoked {
                        State::Revoked
                    } else {
                        State::SignedOut
                    },
                    message: format!("{error:#}"),
                    disable_remote: false,
                });
            }
        };
        let uuid = self
            .installation_uuid()
            .map_err(|error| ConnectionError::retry(State::Connecting, format!("{error:#}")))?;
        let mut request = websocket::ws_request(&self.account, CONNECT_PATH, &token)
            .map_err(|error| ConnectionError::retry(State::Connecting, format!("{error:#}")))?;
        let headers = request.headers_mut();
        headers.insert(
            "X-Squire-Installation",
            uuid.parse().map_err(|_| {
                ConnectionError::retry(State::Connecting, "Invalid installation id")
            })?,
        );
        headers.insert("X-Squire-Protocol", protocol::PROTOCOL_VERSION.into());
        let config = WebSocketConfig::default()
            .read_buffer_size(64 * 1024)
            .write_buffer_size(64 * 1024)
            .max_message_size(Some(protocol::MAX_SOCKET_MESSAGE_BYTES))
            .max_frame_size(Some(protocol::MAX_SOCKET_MESSAGE_BYTES));
        let connected = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            result = websocket::connect(request, config) => result,
        };
        let (socket, _) = match connected {
            Ok(connected) => connected,
            Err(error) => {
                let failure = connect_error(error);
                if failure.state == State::Revoked {
                    if let Err(error) = self.account.session_refused().await {
                        tracing::warn!("Could not record the refused session: {error:#}");
                    }
                }
                return Err(failure);
            }
        };
        {
            let mut inner = self.inner.lock().await;
            inner.state = State::Connected;
            inner.error = None;
            inner.error_at = None;
            inner.attempt = 0;
            inner.ever_connected = true;
            inner.connected_since = Some(now_ms());
            inner.push_event(Tone::Success, "Connected");
        }
        self.emit();
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Ok(()),
            result = self.pump(state, socket) => result,
        };
        for token in self.calls.lock().await.values() {
            token.cancel();
        }
        self.cancel_tunnels_where("this device's relay connection ended", |_| true);
        result
    }

    async fn pump(
        self: &Arc<Self>,
        state: &AppState,
        socket: websocket::Socket,
    ) -> Result<(), ConnectionError> {
        let (mut sink, mut stream) = socket.split();
        // The Worker serves tools/list from the catalog each connection reports.
        let identity = self
            .identity
            .get_or_init(super::device_identity::detect)
            .await
            .clone();
        let hello = serde_json::to_string(&Outgoing::Hello {
            tools: catalog::tools(),
            device: Some(identity),
        })
        .map_err(|error| ConnectionError::retry(State::Reconnecting, format!("{error}")))?;
        if !send(&mut sink, Message::Text(hello.into())).await {
            return Err(ConnectionError::retry(
                State::Reconnecting,
                "Hosted connection failed",
            ));
        }
        let (outgoing, mut messages) = mpsc::channel::<Outgoing>(64);
        let (frames_out, mut frames) = mpsc::channel::<(Uuid, Bytes)>(TUNNEL_OUTBOX);
        let active = self.calls.clone();
        let mut lease = tokio::time::interval(protocol::LEASE_INTERVAL);
        lease.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // The Worker answers every lease. Writes into a half-open connection
        // keep succeeding into the TCP buffer, so silence is the only signal
        // that the hosted side is gone.
        let mut last_heard = Instant::now();
        loop {
            tokio::select! {
                _ = lease.tick() => {
                    if last_heard.elapsed() >= protocol::LEASE_TIMEOUT {
                        return Err(ConnectionError::retry(
                            State::Reconnecting,
                            "The hosted connection stopped responding",
                        ));
                    }
                    // This task is the only reader of `outgoing`. Queueing here
                    // would wait forever behind a full queue, so write directly.
                    if !write(&mut sink, &Outgoing::Lease).await {
                        break;
                    }
                    self.inner.lock().await.last_lease_at = Some(now_ms());
                }
                Some(message) = messages.recv() => {
                    if matches!(message, Outgoing::Result { .. } | Outgoing::AttachmentChunk { .. }) {
                        let enabled = {
                            let _calls = self.calls.lock().await;
                            self.installation().ok().flatten().is_some_and(|row| row.enabled)
                        };
                        if !enabled {
                            continue;
                        }
                    }
                    if !write(&mut sink, &message).await {
                        break;
                    }
                }
                Some((id, payload)) = frames.recv() => {
                    // Coalesce already-queued tunnel frames into one TLS/TCP flush
                    // (capped at 16 per batch so control messages are never starved).
                    if !write_frame_batch(&mut sink, id, payload, &mut frames).await {
                        break;
                    }
                }
                incoming = stream.next() => {
                    if matches!(incoming, Some(Ok(_))) {
                        last_heard = Instant::now();
                    }
                    match incoming {
                        Some(Ok(Message::Text(text))) => {
                            if let Some(reply) = self
                                .handle_message(state, &text, &outgoing, &frames_out, &active)
                                .await
                            {
                                if !write(&mut sink, &reply).await {
                                    break;
                                }
                            }
                        }
                        Some(Ok(Message::Binary(bytes))) => {
                            if !self.route_frame(&mut sink, &bytes).await {
                                break;
                            }
                        }
                        Some(Ok(Message::Ping(payload))) => {
                            if !send(&mut sink, Message::Pong(payload)).await { break; }
                        }
                        Some(Ok(Message::Close(_))) | None => break,
                        Some(Ok(_)) => {}
                        Some(Err(error)) => {
                            return Err(ConnectionError::retry(
                                State::Reconnecting,
                                format!("Hosted connection failed: {error}"),
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Runs on the pump task, so a rejection is returned for the pump to write
    /// rather than queued on `outgoing`, which only the pump drains.
    async fn handle_message(
        self: &Arc<Self>,
        state: &AppState,
        text: &str,
        outgoing: &mpsc::Sender<Outgoing>,
        frames: &mpsc::Sender<(Uuid, Bytes)>,
        active: &Arc<Mutex<HashMap<String, CancellationToken>>>,
    ) -> Option<Outgoing> {
        let message: Incoming = serde_json::from_str(text).ok()?;
        match message {
            Incoming::Request {
                id,
                op,
                name,
                arguments,
                client,
            } => {
                let mut calls = active.lock().await;
                if !self
                    .installation()
                    .ok()
                    .flatten()
                    .is_some_and(|row| row.enabled)
                {
                    return Some(failure(&id, "disabled", "Remote Access is off"));
                }
                if calls.contains_key(&id) {
                    return Some(failure(&id, "duplicate", "That request is already running"));
                }
                if op != "tools.call" {
                    return Some(failure(&id, "unsupported", "Unsupported remote operation"));
                }
                if tools::definition(&name).is_none() {
                    return Some(failure(
                        &id,
                        "unknown_tool",
                        format!("Unknown tool: {name}"),
                    ));
                }
                if calls.len() >= protocol::MAX_CONCURRENT_REQUESTS {
                    return Some(failure(
                        &id,
                        "busy",
                        "Squire is handling too many remote calls",
                    ));
                }
                let cancellation = CancellationToken::new();
                calls.insert(id.clone(), cancellation.clone());
                drop(calls);
                let (manager, app, outgoing, active) = (
                    self.clone(),
                    state.clone(),
                    outgoing.clone(),
                    active.clone(),
                );
                let call = Call {
                    id: id.clone(),
                    name,
                    arguments,
                    client: client.unwrap_or_else(|| "MCP client".into()),
                };
                tokio::spawn(async move {
                    manager.execute(app, call, cancellation, outgoing).await;
                    active.lock().await.remove(&id);
                });
            }
            Incoming::Cancel { id } => {
                if let Some(cancellation) = active.lock().await.get(&id) {
                    cancellation.cancel();
                }
            }
            Incoming::TunnelOpen { id } => {
                if let Ok(id) = Uuid::parse_str(&id) {
                    if let Err(reason) =
                        self.open_tunnel(state, id, frames.clone(), outgoing.clone())
                    {
                        return Some(Outgoing::TunnelClose {
                            id: id.to_string(),
                            reason: Some(reason.to_owned()),
                        });
                    }
                }
            }
            Incoming::TunnelClose { id, reason } => {
                if let Ok(id) = Uuid::parse_str(&id) {
                    let reason = reason.unwrap_or_else(|| "no reason given".into());
                    self.drop_tunnel(id, &format!("closed by the relay: {reason}"));
                }
            }
            Incoming::Other => {}
        }
        None
    }

    async fn execute(
        self: Arc<Self>,
        app: AppState,
        call: Call,
        cancellation: CancellationToken,
        outgoing: mpsc::Sender<Outgoing>,
    ) {
        let Call {
            id,
            name,
            arguments,
            client,
        } = call;
        self.inner
            .lock()
            .await
            .push_event(Tone::Info, format!("tools.call {name} · {client}"));
        let run = tools::run_with_source_and_client_cancellable(
            &app,
            &name,
            arguments,
            "mcp",
            &client,
            cancellation.clone(),
        )
        .await;
        if cancellation.is_cancelled() {
            let _ = outgoing
                .send(failure(
                    &id,
                    "cancelled",
                    "The MCP client cancelled this call",
                ))
                .await;
            return;
        }
        let run = match run {
            Ok(run) => run,
            Err(error) => {
                self.inner
                    .lock()
                    .await
                    .push_event(Tone::Error, format!("tools.call {name} failed · {error:#}"));
                let _ = outgoing
                    .send(failure(&id, "tool_error", format!("{error:#}")))
                    .await;
                return;
            }
        };
        let mut data = run.result;
        let attachments = data
            .get("attachments")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if attachments.len() != run.attachments.len() {
            let _ = outgoing
                .send(failure(
                    &id,
                    "invalid_result",
                    "Tool returned a mismatched attachment list",
                ))
                .await;
            return;
        }
        for (index, attachment) in run.attachments.iter().enumerate() {
            let chunks: Vec<&[u8]> = if attachment.data.is_empty() {
                vec![&[]]
            } else {
                attachment.data.chunks(protocol::CHUNK_BYTES).collect()
            };
            let last = chunks.len() - 1;
            for (seq, chunk) in chunks.into_iter().enumerate() {
                let message = Outgoing::AttachmentChunk {
                    id: id.clone(),
                    index,
                    seq,
                    is_final: seq == last,
                    data: BASE64.encode(chunk),
                };
                if outgoing.send(message).await.is_err() {
                    return;
                }
            }
        }
        if !attachments.is_empty() {
            data["attachments"] = Value::Array(
                attachments
                    .iter()
                    .enumerate()
                    .map(|(index, attachment)| {
                        json!({
                            "name": attachment
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("attachment"),
                            "mimeType": run.attachments[index].mime,
                            "bytes": run.attachments[index].data.len(),
                        })
                    })
                    .collect(),
            );
        }
        let _ = outgoing
            .send(Outgoing::Result {
                id,
                ok: true,
                data: Some(data),
                error: None,
            })
            .await;
    }

    /// Keeps the failure visible without changing the connection state; the
    /// supervisor decides whether that is still "connecting" or "reconnecting".
    async fn record_error(&self, message: &str) {
        let mut inner = self.inner.lock().await;
        inner.connected_since = None;
        inner.error = Some(message.to_owned());
        inner.error_at = Some(now_ms());
        inner.push_event(Tone::Error, message);
        drop(inner);
        self.emit();
    }

    /// Registers this computer with the hosted service and remembers the id it
    /// returns. Only an explicit user action calls this, never a reconnect.
    async fn register_device(&self, remote_access: bool) -> Result<()> {
        let uuid = self.installation_uuid()?;
        let name = self.device_name().await;
        let body = check_hosted(
            self.account
                .post_hosted_json(
                    DEVICES_PATH,
                    &json!({
                        "installationUuid": uuid,
                        "name": name,
                        "os": std::env::consts::OS,
                        "remoteAccess": remote_access,
                    }),
                )
                .await?,
        )
        .await?;
        let id = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|value| value.get("id")?.as_str().map(str::to_owned));
        if let Some(id) = id {
            self.store
                .write(move |tx| {
                    tx.execute(
                        "UPDATE installation SET remote_endpoint_id = ?1 WHERE id = 1",
                        [id],
                    )?;
                    Ok(())
                })
                .await?;
        }
        Ok(())
    }

    /// Accepting a pairing string registers this computer so a controller can
    /// find it on the relay, without turning Remote Access on.
    pub(crate) async fn register_for_pairing(&self) -> Result<()> {
        let Some(row) = self.installation()? else {
            return Ok(());
        };
        if row.account_id.is_none() || row.device_id.is_some() {
            return Ok(());
        }
        self.register_device(false).await
    }

    /// The account's computers, each marked with whether this installation
    /// already controls it.
    pub async fn account_devices(&self) -> Result<Vec<AccountDevice>> {
        let body = check_hosted(self.account.get_hosted_json(DEVICES_PATH).await?).await?;
        let listed: DeviceList = serde_json::from_str(&body)?;
        let mut devices = Vec::with_capacity(listed.devices.len());
        for mut device in listed.devices {
            device.paired = pairing::pinned_target(&self.store, device.id.clone()).await?;
            devices.push(device);
        }
        Ok(devices)
    }

    async fn disable_remote_device(&self) -> Result<()> {
        let uuid = self.installation_uuid()?;
        check_hosted(
            self.account
                .post_hosted_json(
                    &format!("{DEVICES_PATH}/disable"),
                    &json!({ "installationUuid": uuid }),
                )
                .await?,
        )
        .await?;
        Ok(())
    }

    fn installation(&self) -> Result<Option<InstallationRow>> {
        self.store.read_blocking(|db| {
            use rusqlite::OptionalExtension;
            Ok(db
                .query_row(
                    "SELECT account_id, remote_enabled, remote_endpoint_id \
                     FROM installation WHERE id = 1",
                    [],
                    |row| {
                        Ok(InstallationRow {
                            account_id: row.get(0)?,
                            enabled: row.get::<_, i64>(1)? != 0,
                            device_id: row.get(2)?,
                        })
                    },
                )
                .optional()?)
        })
    }

    async fn set_remote_enabled(&self, enabled: bool) -> Result<()> {
        self.store
            .write(move |tx| {
                tx.execute(
                    "UPDATE installation SET remote_enabled = ?1 WHERE id = 1",
                    [i64::from(enabled)],
                )?;
                Ok(())
            })
            .await
    }

    fn installation_uuid(&self) -> Result<String> {
        if let Some(uuid) = self.uuid.get() {
            return Ok(uuid.clone());
        }
        let existing = self.store.write_blocking(|tx| {
            use rusqlite::OptionalExtension;
            if let Some(existing) = tx
                .query_row("SELECT value FROM meta WHERE key = ?1", [UUID_KEY], |row| {
                    row.get::<_, String>(0)
                })
                .optional()?
            {
                return Ok(existing);
            }
            let uuid = Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO meta(key, value) VALUES (?1, ?2)",
                rusqlite::params![UUID_KEY, &uuid],
            )?;
            Ok(uuid)
        })?;
        let _ = self.uuid.set(existing.clone());
        Ok(existing)
    }

    /// This computer's device kind, detected once per process.
    pub(crate) async fn device_kind(&self) -> Option<&'static str> {
        self.identity
            .get_or_init(super::device_identity::detect)
            .await
            .kind
    }

    /// Starts one tunnel for a controller the relay accepted. A tunnel that
    /// cannot keep up with its relay frames is closed rather than buffered.
    fn open_tunnel(
        self: &Arc<Self>,
        state: &AppState,
        id: Uuid,
        frames: mpsc::Sender<(Uuid, Bytes)>,
        outgoing: mpsc::Sender<Outgoing>,
    ) -> Result<(), &'static str> {
        let (inbox, records) = tunnel::relay_inbox();
        let cancel = CancellationToken::new();
        let tunnel = Arc::new(Tunnel {
            id,
            inbox,
            cancel: cancel.clone(),
            controller: Arc::new(StdMutex::new(None)),
            reason: StdMutex::new(None),
            outgoing,
        });
        {
            let mut tunnels = self
                .tunnels
                .lock()
                .map_err(|_| "tunnel registry is poisoned")?;
            if tunnels.len() >= MAX_TUNNELS {
                return Err("too many tunnels");
            }
            if tunnels.contains_key(&id) {
                return Err("duplicate tunnel");
            }
            tunnels.insert(id, tunnel.clone());
        }
        let (manager, app, controller) = (self.clone(), state.clone(), tunnel.controller.clone());
        tokio::spawn(async move {
            // Served on a task of its own so a panic ends only this tunnel, and
            // the registry and the relay still hear that it is gone.
            let mut serving =
                tokio::spawn(tunnel::serve_target(app, id, records, frames, controller));
            let outcome = tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    serving.abort();
                    let reason = tunnel.reason.lock().ok().and_then(|reason| reason.clone());
                    Err(anyhow::anyhow!(reason.unwrap_or_else(|| "the tunnel was closed".into())))
                }
                joined = &mut serving => joined.unwrap_or_else(|error| {
                    if let Ok(mut reason) = tunnel.reason.lock() {
                        *reason = Some("it crashed".to_owned());
                    }
                    Err(anyhow::anyhow!("the tunnel crashed: {error}"))
                }),
            };
            if let Err(error) = &outcome {
                tracing::info!("Paired tunnel {id} ended: {error:#}");
            }
            if let Ok(mut tunnels) = manager.tunnels.lock() {
                if tunnels
                    .get(&tunnel.id)
                    .is_some_and(|current| Arc::ptr_eq(current, &tunnel))
                {
                    tunnels.remove(&tunnel.id);
                }
            }
            let reason = tunnel.reason.lock().ok().and_then(|reason| reason.clone());
            let _ = tokio::time::timeout(
                Duration::from_secs(5),
                tunnel.outgoing.send(Outgoing::TunnelClose {
                    id: id.to_string(),
                    reason,
                }),
            )
            .await;
        });
        Ok(())
    }

    /// One relay frame to its tunnel, never waiting: the pump is the only
    /// reader of the socket, so it must not stall on one tunnel's queue.
    async fn route_frame(
        &self,
        sink: &mut (impl futures_util::Sink<Message> + Unpin),
        bytes: &Bytes,
    ) -> bool {
        let Some((id, payload)) = split_frame(bytes) else {
            tracing::warn!("Ignoring a malformed tunnel frame from the relay");
            return true;
        };
        let pushed = self
            .tunnels
            .lock()
            .ok()
            .and_then(|tunnels| tunnels.get(&id).map(|t| t.inbox.push(payload)));
        let reason = match pushed {
            Some(Ok(())) => return true,
            Some(Err(tunnel::Refusal::Overflow)) => {
                "the controller sent past its flow-control window"
            }
            Some(Err(tunnel::Refusal::Closed)) | None => "unknown tunnel",
        };
        self.drop_tunnel(id, reason);
        write(
            sink,
            &Outgoing::TunnelClose {
                id: id.to_string(),
                reason: Some(reason.to_owned()),
            },
        )
        .await
    }

    fn cancel_tunnels_where(&self, reason: &str, pred: impl Fn(&Tunnel) -> bool) {
        let victims: Vec<Arc<Tunnel>> = self
            .tunnels
            .lock()
            .map(|tunnels| {
                tunnels
                    .values()
                    .filter(|tunnel| pred(tunnel))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        for tunnel in victims {
            if let Ok(mut slot) = tunnel.reason.lock() {
                *slot = Some(reason.to_owned());
            }
            tunnel.cancel.cancel();
        }
    }

    fn drop_tunnel(&self, id: Uuid, reason: &str) {
        self.cancel_tunnels_where(reason, |tunnel| tunnel.id == id);
    }

    /// Unpairing ends control at once, so tunnels that controller opened close.
    pub(crate) fn drop_controller(&self, public: &PublicKey) {
        self.cancel_tunnels_where("unpaired", |tunnel| {
            tunnel
                .controller
                .lock()
                .is_ok_and(|key| key.as_ref() == Some(public))
        });
    }

    pub(crate) async fn device_name(&self) -> String {
        if let Some(name) = self.name.get() {
            return name.clone();
        }
        let name = crate::account::device_name().await;
        let _ = self.name.set(name.clone());
        name
    }

    fn emit(&self) {
        if self.events.receiver_count() > 0 {
            let _ = self.events.send(REMOTE_EVENT.clone());
        }
    }
}

struct ConnectionError {
    disposition: Disposition,
    state: State,
    message: String,
    disable_remote: bool,
}

impl ConnectionError {
    fn retry(state: State, message: impl Into<String>) -> Self {
        Self {
            disposition: Disposition::Retry,
            state,
            message: message.into(),
            disable_remote: false,
        }
    }
}

fn connect_error(error: WsError) -> ConnectionError {
    match error {
        WsError::Http(response) => {
            let status = response.status();
            let raw = response
                .body()
                .as_deref()
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .unwrap_or_default();
            let state = match status.as_u16() {
                401 | 403 => State::Revoked,
                404 => State::Disabled,
                409 => State::Incompatible,
                _ => State::Reconnecting,
            };
            ConnectionError {
                disposition: if status.is_client_error() {
                    Disposition::Stop
                } else {
                    Disposition::Retry
                },
                state,
                message: if status.as_u16() == 404 {
                    "This device was removed from Remote Access. Turn it on again to reconnect."
                        .to_string()
                } else {
                    hosted_error(raw, status.as_u16())
                },
                disable_remote: status.as_u16() == 404,
            }
        }
        other => ConnectionError::retry(State::Reconnecting, format!("{other}")),
    }
}

async fn check_hosted(response: reqwest::Response) -> Result<String> {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        bail!("{}", hosted_error(&body, status.as_u16()));
    }
    Ok(body)
}

/// Writes a burst of queued binary tunnel frames with `feed()` and one `flush()`.
async fn write_frame_batch(
    sink: &mut (impl futures_util::Sink<Message> + Unpin),
    first_id: Uuid,
    first_payload: Bytes,
    frames: &mut mpsc::Receiver<(Uuid, Bytes)>,
) -> bool {
    const MAX_BATCH: usize = 16;
    let pack = |id: Uuid, payload: Bytes| -> Message {
        let mut frame = Vec::with_capacity(protocol::TUNNEL_ID_BYTES + payload.len());
        frame.extend_from_slice(id.as_bytes());
        frame.extend_from_slice(&payload);
        Message::Binary(frame.into())
    };
    if sink.feed(pack(first_id, first_payload)).await.is_err() {
        return false;
    }
    for _ in 1..MAX_BATCH {
        let Ok((id, payload)) = frames.try_recv() else {
            break;
        };
        if sink.feed(pack(id, payload)).await.is_err() {
            return false;
        }
    }
    sink.flush().await.is_ok()
}

fn split_frame(bytes: &Bytes) -> Option<(Uuid, Bytes)> {
    let payload = bytes.len().checked_sub(protocol::TUNNEL_ID_BYTES)?;
    if payload == 0 || payload > protocol::TUNNEL_FRAME_BYTES {
        return None;
    }
    let id = Uuid::from_slice(&bytes[..protocol::TUNNEL_ID_BYTES]).ok()?;
    Some((id, bytes.slice(protocol::TUNNEL_ID_BYTES..)))
}

/// Writes one protocol message straight to the socket. False once the socket is gone.
async fn write(sink: &mut (impl futures_util::Sink<Message> + Unpin), message: &Outgoing) -> bool {
    match serde_json::to_string(message) {
        Ok(text) => send(sink, Message::Text(text.into())).await,
        Err(_) => true,
    }
}

fn failure(id: &str, code: &str, message: impl Into<String>) -> Outgoing {
    Outgoing::Result {
        id: id.to_owned(),
        ok: false,
        data: None,
        error: Some(NativeError::new(code, message)),
    }
}

fn stopped_label(state: State) -> &'static str {
    match state {
        State::Disabled => "Remote Access turned off",
        State::SignedOut => "Signed out",
        State::Revoked => "Session ended",
        State::Incompatible => "Update needed",
        State::Connecting | State::Connected | State::Reconnecting => "Stopped",
    }
}

fn hosted_error(body: &str, status: u16) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("message")
                .or_else(|| value.get("error"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| format!("Hosted service returned HTTP {status}"))
}

async fn send(sink: &mut (impl futures_util::Sink<Message> + Unpin), message: Message) -> bool {
    matches!(
        tokio::time::timeout(Duration::from_secs(5), sink.send(message)).await,
        Ok(Ok(()))
    )
}
