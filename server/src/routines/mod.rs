//! Routines: templates with typed triggers, a firing queue, concurrent runs
//! across ordinary conversations, fail-closed read-only enforcement, and the
//! routine store.
pub mod dispatch;
pub mod events_runtime;
pub mod guard;
pub mod http;
pub mod schedule;
pub mod scheduler;
pub mod store;
pub mod types;

#[cfg(test)]
mod tests;

use crate::state::AppState;
use serde_json::json;
use std::sync::Arc;
use tokio::sync::Notify;

/// Runtime handle owned by `AppState` to wake the background routine
/// scheduler, the only task that runs dispatch passes.
#[derive(Default)]
pub struct RoutinesRuntime {
    pub(crate) wake: Arc<Notify>,
}

impl RoutinesRuntime {
    pub fn nudge(&self) {
        self.wake.notify_one();
    }
}

/// Broadcasts a routine's current summary (or its deletion, as `routine: null`).
pub fn emit_routine_updated(state: &AppState, routine_id: i64) {
    if state.desktop_events.receiver_count() == 0 {
        return;
    }
    let routine = match store::load_routine(state, routine_id, false) {
        Ok(routine) => routine,
        Err(error) => {
            tracing::warn!(
                routine_id,
                "Could not load routine for its update event: {error:#}"
            );
            return;
        }
    };
    let payload = json!({
        "type": "routine.updated",
        "routineId": routine_id.to_string(),
        "routine": routine,
    });
    let _ = state.desktop_events.send(Arc::from(payload.to_string()));
}
