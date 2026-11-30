//! Local-only pairing management. No account, relay or handshake operations.
use super::{manager::REMOTE_EVENT, pairing_string::InputError};
use crate::{
    state::AppState,
    store::{paired_devices as storage, Store},
    util::json_error,
};
use anyhow::Result;
use axum::{
    extract::State,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::sync::{broadcast, Notify};

const NO_STORE: &str = "no-store";
const STORE_FAILED: &str = "Paired-device storage operation failed";
const MAX_SLEEP_MS: i64 = 60_000;

fn until(expiry: i64) -> Duration {
    let remaining = expiry.saturating_mul(1000) - chrono::Utc::now().timestamp_millis();
    Duration::from_millis(remaining.clamp(0, MAX_SLEEP_MS) as u64)
}

pub struct Pairing {
    store: Arc<Store>,
    pub identity: storage::Identity,
    events: broadcast::Sender<Arc<str>>,
    changed: Notify,
}
impl Pairing {
    pub fn new(store: Arc<Store>, events: broadcast::Sender<Arc<str>>) -> Result<Arc<Self>> {
        let identity = storage::ensure_identity(&store)?;
        Ok(Arc::new(Self {
            store,
            identity,
            events,
            changed: Notify::new(),
        }))
    }
    fn emit(&self) {
        let _ = self.events.send(REMOTE_EVENT.clone());
        self.changed.notify_one();
    }
    /// Tells clients the paired-device list changed.
    pub(crate) fn announce(&self) {
        self.emit();
    }
    async fn prepare(&self) -> Result<()> {
        if storage::prune(&self.store).await? {
            self.emit();
        }
        Ok(())
    }
    pub fn start(self: &Arc<Self>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
        let this = self.clone();
        tokio::spawn(async move {
            loop {
                if *shutdown.borrow() {
                    break;
                }
                let expired = async {
                    this.prepare().await?;
                    storage::next_expiry(&this.store).await
                }
                .await;
                let delay = match expired {
                    Ok(Some(expiry)) => until(expiry),
                    Ok(None) => Duration::from_secs(60),
                    Err(error) => {
                        tracing::error!("Paired-device expiry failed: {error:#}");
                        Duration::from_secs(5)
                    }
                };
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = this.changed.notified() => {}
                    result = shutdown.changed() => {
                        if result.is_err() || *shutdown.borrow() {
                            break;
                        }
                    }
                }
            }
        });
    }
}

fn respond<T: serde::Serialize>(result: Result<T>) -> Response {
    let mut response = match result {
        Ok(value) => Json(value).into_response(),
        Err(error) if error.downcast_ref::<InputError>().is_some() => {
            json_error(StatusCode::BAD_REQUEST, &error)
        }
        Err(error) => {
            tracing::error!("Paired-device request failed: {error:#}");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, STORE_FAILED)
        }
    };
    let no_store = header::HeaderValue::from_static(NO_STORE);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, no_store);
    response
}

pub async fn identity(State(state): State<AppState>) -> Response {
    respond(Ok(json!({
        "identity": &state.pairing.identity,
        "name": state.remote.device_name().await,
        "kind": state.remote.device_kind().await,
    })))
}

pub async fn invite(State(state): State<AppState>) -> Response {
    respond(
        async {
            let pairing = &state.pairing;
            pairing.prepare().await?;
            let name = state.remote.device_name().await;
            let kind = state.remote.device_kind().await.map(str::to_owned);
            let (value, expires_at) =
                storage::create_invitation(&pairing.store, name, kind).await?;
            pairing.emit();
            Ok(json!({
                "pairingString": value,
                "expiresAt": expires_at,
                "fingerprint": &pairing.identity.fingerprint,
            }))
        }
        .await,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Accept {
    pairing_string: String,
}

pub async fn accept(State(state): State<AppState>, Json(body): Json<Accept>) -> Response {
    respond(
        async {
            let pairing = &state.pairing;
            pairing.prepare().await?;
            let changed = storage::accept(&pairing.store, body.pairing_string).await?;
            if changed {
                pairing.emit();
            }
            // Accepting a pairing string is one of the two places that registers this
            // computer; automatic reconnects never do.
            let registered = match state.remote.register_for_pairing().await {
                Ok(()) => true,
                Err(error) => {
                    tracing::warn!("Could not register this device for pairing: {error:#}");
                    false
                }
            };
            Ok(json!({
                "accepted": true,
                "changed": changed,
                "registered": registered,
                "state": "pending",
            }))
        }
        .await,
    )
}

pub async fn list(State(state): State<AppState>) -> Response {
    respond(
        async {
            state.pairing.prepare().await?;
            storage::list(&state.pairing.store).await
        }
        .await,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unpair {
    selector: String,
}

pub async fn unpair(State(state): State<AppState>, Json(body): Json<Unpair>) -> Response {
    respond(
        async {
            let pairing = &state.pairing;
            pairing.prepare().await?;
            let removed = state.proxy.unpair(body.selector).await?;
            // The index rows of that computer go with the pairing.
            if let Some(device_id) = removed.device_id.as_deref() {
                state.remote_index.forget(device_id).await;
            }
            // Unpairing ends control now, including any tunnel that device opened.
            state.remote.drop_controller(&removed.public_key);
            #[cfg(unix)]
            state.ssh.end_controller(&removed.public_key);
            pairing.emit();
            Ok(json!({
                "removed": true,
                "fingerprint": removed.fingerprint,
            }))
        }
        .await,
    )
}
