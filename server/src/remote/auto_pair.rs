//! Finishes the pairings this device starts. Once the pairing string is pasted on the other
//! device, that device comes online on the account; this one then completes the pairing with
//! it, so pasting the string is the only step a person takes. Only the device that accepted
//! this device's string can complete the handshake; any other refuses it.
use crate::{state::AppState, store::paired_devices as storage};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tokio::sync::watch;

/// How often to look for the other device while a pairing string is open.
const WHILE_OPEN: Duration = Duration::from_secs(3);
/// How often to check whether a pairing string has been created.
const WHILE_IDLE: Duration = Duration::from_secs(10);
/// How long to wait before trying the same device again.
const RETRY_AFTER: Duration = Duration::from_secs(20);

pub fn start(state: AppState, mut shutdown: watch::Receiver<bool>) {
    tokio::spawn(async move {
        let mut tried: HashMap<String, Instant> = HashMap::new();
        loop {
            let delay = match storage::open_invitation(&state.store).await {
                Ok(Some(_)) => {
                    complete(&state, &mut tried).await;
                    WHILE_OPEN
                }
                Ok(None) => {
                    tried.clear();
                    WHILE_IDLE
                }
                Err(error) => {
                    tracing::warn!("Could not read the open pairing string: {error:#}");
                    WHILE_IDLE
                }
            };
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                result = shutdown.changed() => {
                    if result.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
            }
        }
    });
}

async fn complete(state: &AppState, tried: &mut HashMap<String, Instant>) {
    let own = match state.remote.status().await {
        Ok(status) => status.device_id,
        Err(_) => return,
    };
    let devices = match state.remote.account_devices().await {
        Ok(devices) => devices,
        // Signed out or the hosted service is unreachable; the next pass tries again.
        Err(_) => return,
    };
    let now = Instant::now();
    tried.retain(|_, at| now.duration_since(*at) < RETRY_AFTER);
    for device in devices {
        if device.paired || !device.online || Some(&device.id) == own.as_ref() {
            continue;
        }
        if tried.contains_key(&device.id) {
            continue;
        }
        tried.insert(device.id.clone(), now);
        let named = Some((device.name.clone(), device.kind.clone()));
        match state.proxy.pair(&device.id, named).await {
            Ok(_) => {
                tracing::info!("Paired with {}", device.name);
                state.pairing.announce();
                return;
            }
            Err(refused) => {
                tracing::debug!("Not paired with {}: {refused}", device.name);
            }
        }
    }
}
