//! Unified plugin connection lifecycle (`oauth` and `pairing`) and mid-chat
//! auth pause/resume coordination.

use crate::{
    conversations::events,
    jobs::JobOwner,
    plugins::{self, ConnectionKind, PluginConnection},
    state::AppState,
};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Maximum time a paused mid-chat action waits for the user to reconnect.
pub(crate) const AUTH_WAIT_TIMEOUT: Duration = Duration::from_secs(600);
/// Per-call timeout when invoking reserved `__squire_connection_*` plugin hooks.
const CONNECTION_HOOK_TIMEOUT: Duration = Duration::from_secs(30);
/// Server-side poll cadence for pairing plugins while an action is paused.
const PAIRING_WAIT_POLL_INTERVAL: Duration = Duration::from_secs(3);
/// Server-side poll cadence for hosted OAuth while an action is paused.
const OAUTH_WAIT_POLL_INTERVAL: Duration = Duration::from_secs(2);

pub(crate) const HOOK_STATUS: &str = "__squire_connection_status";
pub(crate) const HOOK_START: &str = "__squire_connection_start";
pub(crate) const HOOK_POLL: &str = "__squire_connection_poll";
pub(crate) const HOOK_DISCONNECT: &str = "__squire_connection_disconnect";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    Connected,
    Disconnected,
    Expired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PollState {
    Pending,
    Connected,
    Expired,
    Failed,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionStatusResponse {
    pub kind: ConnectionKind,
    pub state: ConnectionState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingStartResponse {
    pub kind: ConnectionKind,
    pub attempt_id: String,
    pub qr_png_base64: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionPollResponse {
    pub kind: ConnectionKind,
    pub state: PollState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qr_png_base64: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPairingStatus {
    #[serde(default)]
    state: String,
    #[serde(default)]
    account_label: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPairingStart {
    attempt_id: String,
    qr_png_base64: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPairingPoll {
    #[serde(default)]
    state: String,
    #[serde(default)]
    qr_png_base64: Option<String>,
    #[serde(default)]
    account_label: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|s| !s.is_empty())
}

fn normalize_pairing_status(raw: &str) -> ConnectionState {
    match raw {
        "connected" => ConnectionState::Connected,
        "logged_out" | "expired" => ConnectionState::Expired,
        _ => ConnectionState::Disconnected,
    }
}

fn normalize_poll_state(raw: &str) -> PollState {
    match raw {
        "connected" => PollState::Connected,
        "expired" => PollState::Expired,
        "failed" => PollState::Failed,
        _ => PollState::Pending,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AuthWaitOutcome {
    Connected,
    Cancelled,
    TimedOut,
}

/// Active auth prompt for a conversation, included in snapshots and live events.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveAuthPrompt {
    pub plugin_id: String,
    pub plugin_name: String,
    pub kind: ConnectionKind,
    pub reason: String,
}

struct ActiveAuthWait {
    prompt: ActiveAuthPrompt,
    waiters: usize,
    tx: watch::Sender<Option<AuthWaitOutcome>>,
}

#[derive(Default)]
pub struct PluginConnectionManager {
    waits: Mutex<HashMap<(String, String), ActiveAuthWait>>,
    /// One background reconnection poller per `plugin_id` while any action waits.
    pollers: Mutex<HashMap<String, tokio::task::AbortHandle>>,
}

impl PluginConnectionManager {
    /// Active auth waits for a conversation, read directly by `conversations::events`.
    pub fn active_prompts(&self, conversation_id: &str) -> Vec<ActiveAuthPrompt> {
        let waits = self.waits.lock().expect("plugin auth waits");
        let mut prompts: Vec<_> = waits
            .iter()
            .filter(|((conv, _), _)| conv == conversation_id)
            .map(|(_, entry)| entry.prompt.clone())
            .collect();
        prompts.sort_by(|a, b| a.plugin_id.cmp(&b.plugin_id));
        prompts
    }

    fn has_waiters_for_plugin(&self, plugin_id: &str) -> bool {
        self.waits
            .lock()
            .expect("plugin auth waits")
            .keys()
            .any(|(_, pid)| pid == plugin_id)
    }

    fn stop_poller_if_idle(&self, plugin_id: &str) {
        if !self.has_waiters_for_plugin(plugin_id) {
            if let Some(handle) = self
                .pollers
                .lock()
                .expect("plugin auth pollers")
                .remove(plugin_id)
            {
                handle.abort();
            }
        }
    }

    fn ensure_poller(&self, state: &AppState, plugin_id: &str, kind: ConnectionKind) {
        let mut pollers = self.pollers.lock().expect("plugin auth pollers");
        if pollers.contains_key(plugin_id) {
            return;
        }
        let state = state.clone();
        let pid = plugin_id.to_owned();
        let handle = tokio::spawn(async move {
            poll_until_connected(state, pid, kind).await;
        })
        .abort_handle();
        pollers.insert(plugin_id.to_owned(), handle);
    }

    fn signal_plugin(&self, plugin_id: &str, outcome: AuthWaitOutcome) {
        let mut waits = self.waits.lock().expect("plugin auth waits");
        for ((_, pid), entry) in waits.iter_mut() {
            if pid == plugin_id {
                let _ = entry.tx.send(Some(outcome));
            }
        }
    }

    /// Wake every paused action waiting for `plugin_id` across all conversations.
    pub fn notify_connected(&self, plugin_id: &str) {
        self.signal_plugin(plugin_id, AuthWaitOutcome::Connected);
    }

    /// Cancel an active auth wait in `conversation_id` for `plugin_id`.
    pub fn cancel_wait(&self, conversation_id: &str, plugin_id: &str) -> bool {
        let mut waits = self.waits.lock().expect("plugin auth waits");
        if let Some(entry) = waits.get_mut(&(conversation_id.to_owned(), plugin_id.to_owned())) {
            let _ = entry.tx.send(Some(AuthWaitOutcome::Cancelled));
            true
        } else {
            false
        }
    }

    /// Cancel every active auth wait for `plugin_id` (for plugin delete/disable).
    pub fn cancel_plugin(&self, plugin_id: &str) {
        self.signal_plugin(plugin_id, AuthWaitOutcome::Cancelled);
        if let Some(handle) = self
            .pollers
            .lock()
            .expect("plugin auth pollers")
            .remove(plugin_id)
        {
            handle.abort();
        }
    }
}

pub(crate) fn emit_connection_updated(
    state: &AppState,
    plugin_id: &str,
    connection_state: ConnectionState,
) {
    if state.desktop_events.receiver_count() > 0 {
        let event = json!({
            "type": "plugin.connection.updated",
            "pluginId": plugin_id,
            "state": connection_state,
        })
        .to_string();
        let _ = state.desktop_events.send(Arc::from(event));
    }
}

/// Records that `plugin_id` is now connected, waking all paused waiters and
/// broadcasting the updated status once.
pub(crate) fn mark_connected(state: &AppState, plugin_id: &str) {
    state.plugin_connections.notify_connected(plugin_id);
    emit_connection_updated(state, plugin_id, ConnectionState::Connected);
}

/// Manager-owned single poller per `plugin_id` while any action is paused,
/// so reconnecting from a phone or another tab/device resumes automatically
/// even when no inline card is mounted and polling.
async fn poll_until_connected(state: AppState, plugin_id: String, kind: ConnectionKind) {
    let interval_dur = match kind {
        ConnectionKind::Pairing => PAIRING_WAIT_POLL_INTERVAL,
        ConnectionKind::Oauth | ConnectionKind::McpOauth => OAUTH_WAIT_POLL_INTERVAL,
    };
    let mut interval = tokio::time::interval(interval_dur);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Skip the immediate tick so the user has time to see the prompt.
    interval.tick().await;

    loop {
        tokio::select! {
            _ = state.shutdown.cancelled() => break,
            _ = interval.tick() => {}
        }
        if !state.plugin_connections.has_waiters_for_plugin(&plugin_id) {
            break;
        }
        match kind {
            ConnectionKind::Pairing => {
                match invoke_pairing_hook::<RawPairingStatus>(
                    &state,
                    &plugin_id,
                    HOOK_STATUS,
                    json!({}),
                )
                .await
                {
                    Ok(raw)
                        if normalize_pairing_status(&raw.state) == ConnectionState::Connected =>
                    {
                        mark_connected(&state, &plugin_id);
                        break;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        tracing::debug!(plugin_id = %plugin_id, %error, "Pairing wait status check failed");
                    }
                }
            }
            ConnectionKind::Oauth => {
                match plugins::check_pending_managed_oauth(&state, &plugin_id).await {
                    Ok(true) => break,
                    Ok(false) => {}
                    Err(error) => {
                        tracing::debug!(plugin_id = %plugin_id, %error, "OAuth wait status check failed");
                    }
                }
            }
            // The pause began because the server refused to connect, and
            // re-authorizing (from the prompt or the Plugin page) reconnects it.
            ConnectionKind::McpOauth => {
                if state.mcp_runtime.is_connected(&plugin_id) {
                    state.plugin_connections.notify_connected(&plugin_id);
                    break;
                }
            }
        }
    }

    state
        .plugin_connections
        .pollers
        .lock()
        .expect("plugin auth pollers")
        .remove(&plugin_id);
}

/// Pauses an interactive conversation's `squire action` call while waiting for
/// the user to reconnect `plugin_id`. Concurrent waiters for the same
/// `(conversation_id, plugin_id)` share one inline prompt and one poller.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn await_reconnection(
    state: &AppState,
    owner: &JobOwner,
    plugin_id: &str,
    plugin_name: &str,
    kind: ConnectionKind,
    reason: &str,
    deadline: Instant,
    cancellation: &CancellationToken,
) -> std::result::Result<(), String> {
    let JobOwner::Conversation(conversation_id) = owner else {
        return Err(reason.to_string());
    };
    let wait_budget = AUTH_WAIT_TIMEOUT.min(deadline.saturating_duration_since(Instant::now()));
    if wait_budget.is_zero() {
        return Err(format!(
            "Timed out waiting to reconnect {plugin_name}. Reconnect it in Plugins and retry."
        ));
    }

    let key = (conversation_id.clone(), plugin_id.to_owned());
    let (mut rx, is_first) = {
        let mut waits = state
            .plugin_connections
            .waits
            .lock()
            .expect("plugin auth waits");
        if let Some(entry) = waits.get_mut(&key) {
            entry.waiters += 1;
            (entry.tx.subscribe(), false)
        } else {
            let (tx, rx) = watch::channel(None);
            waits.insert(
                key.clone(),
                ActiveAuthWait {
                    prompt: ActiveAuthPrompt {
                        plugin_id: plugin_id.to_owned(),
                        plugin_name: plugin_name.to_owned(),
                        kind,
                        reason: reason.to_owned(),
                    },
                    waiters: 1,
                    tx,
                },
            );
            (rx, true)
        }
    };
    state
        .plugin_connections
        .ensure_poller(state, plugin_id, kind);
    if is_first {
        events::auth_waits_changed(state, conversation_id);
    }

    let wait_for_signal = async {
        loop {
            if let Some(outcome) = *rx.borrow_and_update() {
                return outcome;
            }
            let _ = rx.changed().await;
        }
    };

    let outcome = tokio::select! {
        biased;
        _ = cancellation.cancelled() => AuthWaitOutcome::Cancelled,
        result = wait_for_signal => result,
        _ = tokio::time::sleep(wait_budget) => AuthWaitOutcome::TimedOut,
    };

    let removed = {
        let mut waits = state
            .plugin_connections
            .waits
            .lock()
            .expect("plugin auth waits");
        let entry = waits.get_mut(&key).expect("active auth wait present");
        entry.waiters -= 1;
        if entry.waiters == 0 {
            waits.remove(&key);
            true
        } else {
            false
        }
    };
    state.plugin_connections.stop_poller_if_idle(plugin_id);
    if removed {
        events::auth_waits_changed(state, conversation_id);
    }

    match outcome {
        AuthWaitOutcome::Connected => Ok(()),
        AuthWaitOutcome::Cancelled => Err(format!("Cancelled reconnecting {plugin_name}.")),
        AuthWaitOutcome::TimedOut => Err(format!(
            "Timed out waiting to reconnect {plugin_name}. Reconnect it in Plugins and retry."
        )),
    }
}

async fn load_plugin_connection(state: &AppState, plugin_id: &str) -> Result<PluginConnection> {
    let state = state.clone();
    let id = plugin_id.to_owned();
    tokio::task::spawn_blocking(move || {
        let catalog = plugins::catalog(&state)?;
        let plugin = plugins::plugin(&catalog.index, &id)?;
        plugin
            .connection
            .clone()
            .context("This Plugin does not declare a connection")
    })
    .await?
}

async fn invoke_pairing_hook<T: serde::de::DeserializeOwned>(
    state: &AppState,
    plugin_id: &str,
    hook: &str,
    args: Value,
) -> Result<T> {
    let deadline = Instant::now() + CONNECTION_HOOK_TIMEOUT;
    let output = plugins::invoke_internal_wasm_action(
        state,
        plugin_id,
        hook,
        args,
        deadline,
        state.shutdown.child_token(),
        plugins::InternalWasmKind::Connection,
    )
    .await?;
    let structured = output
        .get("structuredContent")
        .cloned()
        .ok_or_else(|| anyhow!("Plugin connection hook `{hook}` returned no structuredContent"))?;
    serde_json::from_value(structured)
        .with_context(|| format!("Plugin connection hook `{hook}` returned an unexpected shape"))
}

/// `GET /desktop/plugins/:id/connection`
pub async fn get_status(state: &AppState, plugin_id: &str) -> Result<ConnectionStatusResponse> {
    match load_plugin_connection(state, plugin_id).await? {
        PluginConnection::Oauth(_) => {
            let state_clone = state.clone();
            let id = plugin_id.to_owned();
            let connected = tokio::task::spawn_blocking(move || {
                plugins::managed_oauth_connected(&state_clone, &id)
            })
            .await??;
            Ok(ConnectionStatusResponse {
                kind: ConnectionKind::Oauth,
                state: if connected {
                    ConnectionState::Connected
                } else {
                    ConnectionState::Disconnected
                },
                account_label: None,
            })
        }
        PluginConnection::Pairing => {
            let raw: RawPairingStatus =
                invoke_pairing_hook(state, plugin_id, HOOK_STATUS, json!({})).await?;
            Ok(ConnectionStatusResponse {
                kind: ConnectionKind::Pairing,
                state: normalize_pairing_status(&raw.state),
                account_label: non_empty(raw.account_label),
            })
        }
    }
}

/// `POST /desktop/plugins/:id/connection/start`
pub async fn start(state: &AppState, plugin_id: &str) -> Result<Value> {
    match load_plugin_connection(state, plugin_id).await? {
        PluginConnection::Oauth(_) => {
            let mut value = plugins::start_managed_oauth(state, plugin_id).await?;
            if let Some(map) = value.as_object_mut() {
                map.insert("kind".into(), json!(ConnectionKind::Oauth));
            }
            Ok(value)
        }
        PluginConnection::Pairing => {
            let raw: RawPairingStart =
                invoke_pairing_hook(state, plugin_id, HOOK_START, json!({})).await?;
            anyhow::ensure!(
                !raw.attempt_id.is_empty() && !raw.qr_png_base64.is_empty(),
                "Pairing start returned an incomplete response"
            );
            Ok(serde_json::to_value(PairingStartResponse {
                kind: ConnectionKind::Pairing,
                attempt_id: raw.attempt_id,
                qr_png_base64: raw.qr_png_base64,
            })?)
        }
    }
}

/// `POST /desktop/plugins/:id/connection/status`
pub async fn poll(
    state: &AppState,
    plugin_id: &str,
    attempt_id: &str,
) -> Result<ConnectionPollResponse> {
    match load_plugin_connection(state, plugin_id).await? {
        PluginConnection::Oauth(_) => {
            let status = plugins::managed_oauth_status(state, plugin_id, attempt_id).await?;
            let poll_state = match status {
                plugins::ManagedOAuthStatus::Completed => PollState::Connected,
                plugins::ManagedOAuthStatus::Expired => PollState::Expired,
                plugins::ManagedOAuthStatus::Failed => PollState::Failed,
                plugins::ManagedOAuthStatus::Pending | plugins::ManagedOAuthStatus::Exchanging => {
                    PollState::Pending
                }
            };
            Ok(ConnectionPollResponse {
                kind: ConnectionKind::Oauth,
                state: poll_state,
                qr_png_base64: None,
                account_label: None,
                error: None,
            })
        }
        PluginConnection::Pairing => {
            let raw: RawPairingPoll = invoke_pairing_hook(
                state,
                plugin_id,
                HOOK_POLL,
                json!({ "attemptId": attempt_id }),
            )
            .await?;
            let poll_state = normalize_poll_state(&raw.state);
            if poll_state == PollState::Connected {
                mark_connected(state, plugin_id);
            }
            Ok(ConnectionPollResponse {
                kind: ConnectionKind::Pairing,
                state: poll_state,
                qr_png_base64: non_empty(raw.qr_png_base64),
                account_label: non_empty(raw.account_label),
                error: non_empty(raw.error),
            })
        }
    }
}

/// `POST /desktop/plugins/:id/connection/disconnect`
pub async fn disconnect(state: &AppState, plugin_id: &str) -> Result<ConnectionStatusResponse> {
    let conn = load_plugin_connection(state, plugin_id).await?;
    let kind = conn.kind();
    match conn {
        PluginConnection::Oauth(_) => {
            plugins::disconnect_managed_oauth(state, plugin_id).await?;
        }
        PluginConnection::Pairing => {
            let _: Value =
                invoke_pairing_hook(state, plugin_id, HOOK_DISCONNECT, json!({})).await?;
        }
    }
    emit_connection_updated(state, plugin_id, ConnectionState::Disconnected);
    Ok(ConnectionStatusResponse {
        kind,
        state: ConnectionState::Disconnected,
        account_label: None,
    })
}
