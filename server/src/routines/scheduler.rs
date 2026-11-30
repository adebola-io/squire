//! Background routine scheduler: startup interrupted-run cleanup,
//! floating-timezone recomputation, `app_launch` triggers, due schedules,
//! event runtime startup, dispatcher invocation, and history pruning.
use super::{dispatch, emit_routine_updated, events_runtime, store};
use crate::{state::AppState, util::now_ms};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Maximum sleep between ticks so waking from OS sleep recomputes timers promptly.
const MAX_TICK_SLEEP: Duration = Duration::from_secs(30);
const MIN_TICK_SLEEP: Duration = Duration::from_millis(250);
const PRUNE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

fn log_failure<T>(what: &str, result: anyhow::Result<T>) {
    if let Err(error) = result {
        tracing::warn!("Failed to {what}: {error:#}");
    }
}

pub fn start(state: AppState, mut shutdown: watch::Receiver<bool>) {
    // Close any runs left open by a prior process before the first dispatch pass (§4.2).
    log_failure(
        "close interrupted routine runs",
        dispatch::close_interrupted_runs(&state),
    );
    events_runtime::start(state.clone(), shutdown.clone());
    tokio::spawn(async move {
        let mut last_system_tz = iana_time_zone::get_timezone().ok();
        let mut viewers = state.local_viewers.subscribe();
        let mut prev_viewers = *viewers.borrow();
        let mut last_prune: Option<Instant> = None;

        log_failure(
            "recompute floating routine schedules",
            store::recompute_floating_schedules(&state),
        );
        log_failure(
            "evaluate app_launch triggers",
            store::process_app_launch_triggers(&state),
        );

        while !*shutdown.borrow() {
            let current_tz = iana_time_zone::get_timezone().ok();
            if current_tz != last_system_tz {
                last_system_tz = current_tz;
                log_failure(
                    "recompute floating routine schedules",
                    store::recompute_floating_schedules(&state),
                );
            }
            if last_prune.is_none_or(|at| at.elapsed() >= PRUNE_EVERY) {
                last_prune = Some(Instant::now());
                log_failure("prune routine history", store::prune_history(&state));
            }

            let wait = sleep_until(tick(&state));
            tokio::select! {
                _ = shutdown.changed() => {}
                Ok(()) = viewers.changed() => {
                    let count = *viewers.borrow_and_update();
                    if prev_viewers == 0 && count > 0 {
                        log_failure(
                            "evaluate app_launch triggers",
                            store::process_app_launch_triggers(&state),
                        );
                    }
                    prev_viewers = count;
                }
                _ = state.routines.wake.notified() => {}
                _ = tokio::time::sleep(wait) => {}
            }
        }
    });
}

fn sleep_until(next_wake_ms: Option<i64>) -> Duration {
    next_wake_ms.map_or(MAX_TICK_SLEEP, |target| {
        Duration::from_millis((target - now_ms()).max(0) as u64)
            .clamp(MIN_TICK_SLEEP, MAX_TICK_SLEEP)
    })
}

fn tick(state: &AppState) -> Option<i64> {
    match store::process_due_schedules(state) {
        Ok(changed) => changed
            .into_iter()
            .for_each(|routine_id| emit_routine_updated(state, routine_id)),
        Err(error) => tracing::warn!("Failed to sweep routine schedules: {error:#}"),
    }
    log_failure(
        "dispatch pending routine firings",
        dispatch::dispatch(state),
    );
    store::earliest_next_fire_ms(state).unwrap_or_else(|error| {
        tracing::warn!("Failed to read next routine schedule: {error:#}");
        None
    })
}
