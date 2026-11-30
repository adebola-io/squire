//! Routine dispatcher (§4.2), opening message builder (§4.4), conversation
//! titling (§4.5), and run settlement (§4.3, §4.6).
use super::{
    emit_routine_updated, schedule, store,
    types::{
        ConversationMode, FiringCause, RoutineState, RunContext, RunOutcome, TriggerSpec,
        MAX_CONCURRENT_RUNS, MAX_FIRINGS_PER_RUN,
    },
};
use crate::{
    agent::{self, ExecutionHandle},
    conversations::{self, events},
    notifications::{self, NotificationKind},
    providers::types::{ContentPart, ModelRef},
    state::AppState,
    util::{escape_attribute, escape_markup, format_timestamp, now_ms},
};
use anyhow::{Context, Result};
use chrono::DateTime;
use chrono_tz::Tz;
use rusqlite::{params, types::Value as SqlValue, OptionalExtension, Transaction};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Closes every `routine_runs` row left open by a previous server process as
/// `failed` ("Interrupted by a restart") before the first dispatch pass (§4.2).
pub fn close_interrupted_runs(state: &AppState) -> Result<usize> {
    let now = now_ms();
    let (closed, affected) = state.store.write_blocking(move |db| {
        let affected: Vec<i64> = db
            .prepare("SELECT DISTINCT routine_id FROM routine_runs WHERE ended_at IS NULL")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let closed = db.execute(
            "UPDATE routine_runs \
             SET ended_at = ?1, outcome = 'failed', error = 'Interrupted by a restart' \
             WHERE ended_at IS NULL",
            [now],
        )?;
        for rid in &affected {
            store::bump_rev(db, *rid, None)?;
        }
        Ok((closed, affected))
    })?;
    for rid in affected {
        emit_routine_updated(state, rid);
    }
    Ok(closed)
}

/// The current model of the routine `run_id` belongs to, if it still exists.
pub fn run_model(state: &AppState, run_id: i64) -> Result<Option<ModelRef>> {
    state.store.read_blocking(move |db| {
        Ok(db
            .query_row(
                "SELECT COALESCE(p.public_id, ''), r.model_id \
                 FROM routine_runs rr \
                 JOIN routines r ON r.id = rr.routine_id \
                 LEFT JOIN provider_profiles p ON p.id = r.model_profile_id \
                 WHERE rr.id = ?1",
                [run_id],
                |r| {
                    Ok(ModelRef {
                        profile_id: r.get(0)?,
                        model_id: r.get(1)?,
                    })
                },
            )
            .optional()?)
    })
}

/// Reopens a closed run when a background job it started wakes its
/// conversation (§1.3). Call it only once the wake's execution is starting:
/// nothing else closes the run again.
pub fn reopen_run(state: &AppState, run_id: i64) -> Result<()> {
    let routine_id = state.store.write_blocking(move |db| {
        let routine_id: Option<i64> = db
            .query_row(
                "UPDATE routine_runs SET ended_at = NULL, outcome = NULL, error = NULL \
                 WHERE id = ?1 RETURNING routine_id",
                [run_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(routine_id) = routine_id {
            store::bump_rev(db, routine_id, None)?;
        }
        Ok(routine_id)
    })?;
    if let Some(routine_id) = routine_id {
        emit_routine_updated(state, routine_id);
    }
    Ok(())
}

/// Settles `run_id` when its execution ends by any path, sends the run
/// notification (§4.6), and wakes the dispatcher so waiting firings can start.
fn on_run_settled(
    state: &AppState,
    run_id: i64,
    conversation_id: &str,
    outcome: RunOutcome,
    error: Option<String>,
) {
    let now = now_ms();
    let stored_error = error.clone();
    let settled = state.store.write_blocking(move |db| {
        db.execute(
            "UPDATE routine_runs SET ended_at = ?2, outcome = ?3, error = ?4 \
             WHERE id = ?1",
            params![run_id, now, outcome.as_str(), stored_error],
        )?;
        let row: Option<(i64, String)> = db
            .query_row(
                "SELECT r.id, r.name \
                 FROM routine_runs rr \
                 JOIN routines r ON r.id = rr.routine_id \
                 WHERE rr.id = ?1",
                [run_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((routine_id, _)) = &row {
            store::bump_rev(db, *routine_id, None)?;
        }
        Ok(row)
    });
    match settled {
        Ok(Some((routine_id, routine_name))) => {
            let notification = match outcome {
                RunOutcome::Finished => Some((
                    NotificationKind::RoutineRunFinished,
                    format!("{routine_name} finished"),
                )),
                RunOutcome::Failed => Some((
                    NotificationKind::RoutineRunFailed,
                    format!("{routine_name} failed"),
                )),
                RunOutcome::Stopped => None,
            };
            if let (Some((kind, title)), Ok(cid)) = (notification, conversation_id.parse::<i64>()) {
                if let Err(err) = notifications::notify_routine(
                    state,
                    kind,
                    routine_id,
                    Some(cid),
                    &title,
                    error.as_deref(),
                ) {
                    tracing::warn!(routine_id, "Could not notify routine run end: {err:#}");
                }
            }
            emit_routine_updated(state, routine_id);
        }
        Ok(None) => {}
        Err(err) => {
            tracing::warn!(run_id, "Could not settle routine run: {err:#}");
        }
    }
    events::conversation_updated(state, conversation_id);
    state.routines.nudge();
}

/// Shared end-of-execution settlement for native and ACP turns (§4.3).
pub fn settle_execution(
    state: &AppState,
    conversation_id: &str,
    run: Option<RunContext>,
    stopped: bool,
    last_error: Option<String>,
) {
    let Some(run) = run else {
        events::conversation_updated(state, conversation_id);
        schedule_dispatch_for_conversation(state, conversation_id);
        return;
    };
    let outcome = match (stopped, &last_error) {
        (true, _) => RunOutcome::Stopped,
        (false, Some(_)) => RunOutcome::Failed,
        (false, None) => RunOutcome::Finished,
    };
    on_run_settled(state, run.run_id, conversation_id, outcome, last_error);
}

/// Wakes dispatch only when a released conversation belongs to a routine.
pub fn schedule_dispatch_for_conversation(state: &AppState, conversation_id: &str) {
    let Ok(cid) = conversation_id.parse::<i64>() else {
        return;
    };
    let belongs = state
        .store
        .read_blocking(move |db| {
            Ok(db
                .query_row(
                    "SELECT routine_id IS NOT NULL FROM conversations WHERE id = ?1",
                    [cid],
                    |r| r.get::<_, bool>(0),
                )
                .optional()?
                .unwrap_or(false))
        })
        .unwrap_or(false);
    if belongs {
        state.routines.nudge();
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Target {
    Ongoing(i64),
    SeparateSubject(i64, String),
    SeparateFresh(i64),
}

/// Where a run opens: the conversation claimed before the transaction, or a
/// new one with the system prompt it is created with.
enum Destination {
    Existing(i64),
    New { system_prompt: String },
}

/// An existing conversation claimed for a run. Dropping it unused releases
/// the conversation, so every early exit from a dispatch step lets it go.
struct Claim {
    state: AppState,
    conversation_id: String,
    handle: Option<ExecutionHandle>,
}

impl Claim {
    fn take(state: &AppState, conversation_id: i64) -> Result<Self> {
        let conversation_id = conversation_id.to_string();
        let handle = agent::claim_conversation(state, &conversation_id)?;
        Ok(Self {
            state: state.clone(),
            conversation_id,
            handle: Some(handle),
        })
    }

    fn into_handle(mut self) -> ExecutionHandle {
        self.handle.take().expect("a claim is used once")
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if self.handle.take().is_some() {
            agent::release_conversation(&self.state, &self.conversation_id);
        }
    }
}

struct CandidateFiring {
    firing_id: i64,
    routine_id: i64,
    routine_state: RoutineState,
    mode: ConversationMode,
    read_only: bool,
    routine_name: String,
    instruction: String,
    model_profile_row_id: i64,
    model: ModelRef,
    cause: FiringCause,
    subject_id: Option<String>,
}

struct GatheredEvent {
    source: String,
    event_type: String,
    payload: String,
    subject_title: Option<String>,
}

struct GatheredFiring {
    id: i64,
    subject_id: Option<String>,
    occurred_at: i64,
    note: Option<String>,
    /// `None` only for run-now firings: removing a trigger deletes its
    /// pending firings.
    trigger: Option<TriggerSpec>,
    event: Option<GatheredEvent>,
}

impl GatheredFiring {
    fn subject_title(&self) -> Option<&str> {
        self.event
            .as_ref()
            .and_then(|event| event.subject_title.as_deref())
            .map(str::trim)
            .filter(|title| !title.is_empty())
    }
}

/// Runs one dispatcher pass (§4.2), oldest pending firing first. Returns the
/// number of new runs started. Only the routine scheduler task calls it.
pub fn dispatch(state: &AppState) -> Result<usize> {
    let (candidates, mut open_runs) = load_candidates(state)?;
    let mut visited_targets: HashSet<Target> = HashSet::new();
    let mut started = 0usize;

    for cand in candidates {
        // 1. Skip firings of routines that aren't active, except `run_now` on paused.
        let allowed = cand.routine_state == RoutineState::Active
            || (cand.routine_state == RoutineState::Paused && cand.cause == FiringCause::RunNow);
        if !allowed {
            continue;
        }

        // 2. Skip routines already running MAX_CONCURRENT_RUNS (3) runs.
        if open_runs.get(&cand.routine_id).copied().unwrap_or(0) >= MAX_CONCURRENT_RUNS {
            continue;
        }

        let target = match (cand.mode, &cand.subject_id) {
            (ConversationMode::Ongoing, _) => Target::Ongoing(cand.routine_id),
            (ConversationMode::Separate, Some(subject)) => {
                Target::SeparateSubject(cand.routine_id, subject.clone())
            }
            (ConversationMode::Separate, None) => Target::SeparateFresh(cand.firing_id),
        };
        if !visited_targets.insert(target.clone()) {
            continue;
        }

        // 3/4. A busy target conversation leaves its firings pending.
        let claim = match lookup_existing_conversation(state, &target)? {
            Some(cid) => match Claim::take(state, cid) {
                Ok(claim) => Some((cid, claim)),
                Err(_) => continue,
            },
            None => None,
        };

        let inputs = agent::validate_send_inputs(state, &cand.model, Value::Null).and_then(
            |(provider, is_acp, native_options)| {
                if is_acp {
                    state.acp.ensure_ready(state, &cand.model.profile_id)?;
                }
                Ok((provider, is_acp, native_options))
            },
        );
        let (provider, is_acp, native_options) = match inputs {
            Ok(inputs) => inputs,
            Err(error) => {
                fail_unstartable_target(state, &cand, &target, &format!("{error:#}"))?;
                continue;
            }
        };
        // A new conversation freezes its system prompt when it is created; an
        // ACP agent brings its own.
        let destination = match &claim {
            Some((cid, _)) => Destination::Existing(*cid),
            None if is_acp => Destination::New {
                system_prompt: String::new(),
            },
            None => match agent::context::system_prompt(state, &cand.instruction) {
                Ok(system_prompt) => Destination::New { system_prompt },
                Err(error) => {
                    fail_unstartable_target(state, &cand, &target, &format!("{error:#}"))?;
                    continue;
                }
            },
        };

        let Some(opened) = open_run_in_tx(state, &cand, &target, destination)? else {
            continue;
        };
        let cid_str = opened.conversation_id.to_string();
        let handle = match claim {
            Some((_, claim)) => claim.into_handle(),
            // Nothing else knows a conversation created in this pass yet; if
            // something took it anyway, the run cannot start in it.
            None => match agent::claim_conversation(state, &cid_str) {
                Ok(handle) => handle,
                Err(error) => {
                    on_run_settled(
                        state,
                        opened.run.run_id,
                        &cid_str,
                        RunOutcome::Failed,
                        Some(format!("The run could not start: {error:#}")),
                    );
                    continue;
                }
            },
        };

        *open_runs.entry(cand.routine_id).or_insert(0) += 1;
        started += 1;

        events::message_appended(state, &cid_str, &opened.wake_message_id.to_string(), "user");
        events::conversation_updated(state, &cid_str);
        events::execution_started(state, &cid_str, &cand.model);
        emit_routine_updated(state, cand.routine_id);

        agent::spawn_execution(
            state,
            &cid_str,
            cand.model,
            provider,
            native_options,
            handle,
            Some(opened.run),
        );
    }

    Ok(started)
}

fn load_candidates(state: &AppState) -> Result<(Vec<CandidateFiring>, HashMap<i64, i64>)> {
    state.store.read_blocking(|db| {
        let mut stmt = db.prepare_cached(
            "SELECT f.id, f.routine_id, r.state, r.conversation_mode, r.read_only, \
                    r.name, r.instruction, r.model_profile_id, COALESCE(p.public_id, ''), \
                    r.model_id, f.cause, f.subject_id \
             FROM firings f \
             JOIN routines r ON r.id = f.routine_id \
             LEFT JOIN provider_profiles p ON p.id = r.model_profile_id \
             WHERE f.status = 'pending' \
             ORDER BY f.created_at ASC, f.id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut candidates = Vec::new();
        while let Some(r) = rows.next()? {
            let state_raw: String = r.get(2)?;
            let mode_raw: String = r.get(3)?;
            let cause_raw: String = r.get(10)?;
            candidates.push(CandidateFiring {
                firing_id: r.get(0)?,
                routine_id: r.get(1)?,
                routine_state: RoutineState::parse(&state_raw)
                    .with_context(|| format!("corrupt routine state `{state_raw}`"))?,
                mode: ConversationMode::parse(&mode_raw)
                    .with_context(|| format!("corrupt conversation_mode `{mode_raw}`"))?,
                read_only: r.get(4)?,
                routine_name: r.get(5)?,
                instruction: r.get(6)?,
                model_profile_row_id: r.get(7)?,
                model: ModelRef {
                    profile_id: r.get(8)?,
                    model_id: r.get(9)?,
                },
                cause: FiringCause::parse(&cause_raw)
                    .with_context(|| format!("corrupt firing cause `{cause_raw}`"))?,
                subject_id: r.get(11)?,
            });
        }

        let mut open_runs = HashMap::new();
        let mut open_stmt = db.prepare_cached(
            "SELECT routine_id, COUNT(*) FROM routine_runs \
             WHERE ended_at IS NULL GROUP BY routine_id",
        )?;
        let mut open_rows = open_stmt.query([])?;
        while let Some(r) = open_rows.next()? {
            open_runs.insert(r.get::<_, i64>(0)?, r.get::<_, i64>(1)?);
        }
        Ok((candidates, open_runs))
    })
}

fn target_lookup(target: &Target) -> (i64, ConversationMode, Option<&str>) {
    match target {
        Target::Ongoing(routine_id) => (*routine_id, ConversationMode::Ongoing, None),
        Target::SeparateSubject(routine_id, subject) => {
            (*routine_id, ConversationMode::Separate, Some(subject))
        }
        Target::SeparateFresh(_) => unreachable!("a fresh target has no conversation to find"),
    }
}

fn lookup_existing_conversation(state: &AppState, target: &Target) -> Result<Option<i64>> {
    if matches!(target, Target::SeparateFresh(_)) {
        return Ok(None);
    }
    let target = target.clone();
    state.store.read_blocking(move |db| {
        let (routine_id, mode, subject) = target_lookup(&target);
        store::find_target_conversation_in(db, routine_id, mode, subject)
    })
}

struct OpenedRun {
    run: RunContext,
    conversation_id: i64,
    wake_message_id: i64,
}

fn open_run_in_tx(
    state: &AppState,
    cand: &CandidateFiring,
    target: &Target,
    destination: Destination,
) -> Result<Option<OpenedRun>> {
    let routine_id = cand.routine_id;
    let target = target.clone();
    let mode = cand.mode;
    let read_only = cand.read_only;
    let routine_name = cand.routine_name.clone();
    let instruction = cand.instruction.clone();
    let model_profile_row_id = cand.model_profile_row_id;
    let model = cand.model.clone();
    let boot_id = state.boot_id.to_string();
    let now = now_ms();

    state.store.write_blocking(move |db| {
        // Re-check routine state and concurrency cap inside the write
        // transaction: a job wake can reopen a run outside dispatch.
        let current_state: Option<String> = db
            .query_row(
                "SELECT state FROM routines WHERE id = ?1",
                [routine_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(current_state) = current_state else {
            return Ok(None);
        };
        let current_state = RoutineState::parse(&current_state)
            .with_context(|| format!("corrupt routine state `{current_state}`"))?;
        let open_count: i64 = db.query_row(
            "SELECT COUNT(*) FROM routine_runs WHERE routine_id = ?1 AND ended_at IS NULL",
            [routine_id],
            |r| r.get(0),
        )?;
        if open_count >= MAX_CONCURRENT_RUNS {
            return Ok(None);
        }

        let gathered = gather_target_firings_in(db, routine_id, current_state, &target)?;
        let Some(first) = gathered.first() else {
            return Ok(None);
        };

        let target_subject = match &target {
            Target::Ongoing(_) => first.subject_id.as_deref(),
            Target::SeparateSubject(_, s) => Some(s.as_str()),
            Target::SeparateFresh(_) => None,
        };
        let found = match &target {
            Target::SeparateFresh(_) => None,
            target => {
                let (routine_id, mode, subject) = target_lookup(target);
                store::find_target_conversation_in(db, routine_id, mode, subject)?
            }
        };
        let (cid, system_prompt) = match (found, destination) {
            (Some(found), Destination::Existing(claimed)) if found == claimed => (found, None),
            (None, Destination::New { system_prompt }) => {
                let title = conversation_title(&routine_name, mode, &gathered, now);
                let cid = store::create_target_conversation_in(
                    db,
                    routine_id,
                    mode,
                    target_subject,
                    &title,
                    model_profile_row_id,
                    &model.model_id,
                )?;
                (cid, Some(system_prompt))
            }
            // The target conversation changed since the lookup; the next
            // pass starts over.
            _ => return Ok(None),
        };

        // Report overflow drops accumulated since the previous run (§4.2).
        let (overflow_count, overflow_since): (i64, Option<i64>) = db.query_row(
            "SELECT overflow_count, overflow_since FROM routines WHERE id = ?1",
            [routine_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;

        db.execute(
            "INSERT INTO routine_runs(routine_id, conversation_id, subject_id, started_at) \
             VALUES (?1, ?2, ?3, ?4)",
            params![routine_id, cid, target_subject, now],
        )?;
        let run_id = db.last_insert_rowid();

        let overflow =
            (overflow_count > 0).then(|| (overflow_count, overflow_since.unwrap_or(now), now));
        let wake_text = format_opening_message(
            &routine_name,
            run_id,
            &instruction,
            read_only,
            first,
            &gathered,
            overflow,
        );
        let parts_json = serde_json::to_string(&[ContentPart::Text {
            text: wake_text.clone(),
        }])?;

        let cid_str = cid.to_string();
        if let Some(prompt) = &system_prompt {
            conversations::ensure_prompt_in(db, &cid_str, prompt)?;
        }
        conversations::interrupt_stale_calls_in(db, &cid_str)?;
        let wake_message_id = conversations::insert_hidden_wake_message_in(
            db,
            &cid_str,
            &wake_text,
            &parts_json,
            now,
        )?;
        db.execute(
            "UPDATE routine_runs SET wake_message_id = ?2 WHERE id = ?1",
            params![run_id, wake_message_id],
        )?;

        let firing_ids: Vec<String> = gathered.iter().map(|f| f.id.to_string()).collect();
        db.execute(
            &format!(
                "UPDATE firings SET status = 'delivered', run_id = ?1, delivered_at = ?2 \
                 WHERE id IN ({})",
                firing_ids.join(",")
            ),
            params![run_id, now],
        )?;
        // A run that can start clears the overflow it reports and an earlier
        // model/credential attention mark.
        db.execute(
            "UPDATE routines SET overflow_count = 0, overflow_since = NULL, \
                                 attention_error = NULL \
             WHERE id = ?1",
            [routine_id],
        )?;

        conversations::mark_running_in(db, &cid_str, &model, &boot_id)?;
        store::bump_rev(db, routine_id, None)?;

        Ok(Some(OpenedRun {
            run: RunContext {
                run_id,
                read_only,
                routine_name,
            },
            conversation_id: cid,
            wake_message_id,
        }))
    })
}

/// Marks the routine "Needs attention" when it cannot even start (e.g. its
/// model or credentials are missing). The firings it could not run are
/// deleted so they don't spin forever; no conversation or run is created. The
/// user is notified once, when the routine first needs attention.
fn fail_unstartable_target(
    state: &AppState,
    cand: &CandidateFiring,
    target: &Target,
    error: &str,
) -> Result<()> {
    let routine_id = cand.routine_id;
    let target = target.clone();
    let error = error.to_owned();
    let notify_error = error.clone();
    // `Some(newly)` when firings were consumed; `newly` when the routine did
    // not already need attention.
    let marked = state.store.write_blocking(move |db| {
        let current: Option<(String, Option<String>)> = db
            .query_row(
                "SELECT state, attention_error FROM routines WHERE id = ?1",
                [routine_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((current_state, previous_error)) = current else {
            return Ok(None);
        };
        let current_state = RoutineState::parse(&current_state)
            .with_context(|| format!("corrupt routine state `{current_state}`"))?;
        let gathered = gather_target_firings_in(db, routine_id, current_state, &target)?;
        if gathered.is_empty() {
            return Ok(None);
        }
        let firing_ids: Vec<String> = gathered.iter().map(|f| f.id.to_string()).collect();
        db.execute(
            &format!("DELETE FROM firings WHERE id IN ({})", firing_ids.join(",")),
            [],
        )?;
        db.execute(
            "UPDATE routines SET attention_error = ?2 WHERE id = ?1",
            params![routine_id, error],
        )?;
        store::bump_rev(db, routine_id, None)?;
        Ok(Some(previous_error.is_none()))
    })?;

    let Some(newly) = marked else {
        return Ok(());
    };
    emit_routine_updated(state, routine_id);
    if newly {
        let title = format!("{} needs attention", cand.routine_name);
        if let Err(err) = notifications::notify_routine(
            state,
            NotificationKind::RoutineNeedsAttention,
            routine_id,
            None,
            &title,
            Some(&notify_error),
        ) {
            tracing::warn!(routine_id, "Could not notify routine attention: {err:#}");
        }
    }
    Ok(())
}

fn gather_target_firings_in(
    db: &Transaction<'_>,
    routine_id: i64,
    state: RoutineState,
    target: &Target,
) -> Result<Vec<GatheredFiring>> {
    let cause_filter = match state {
        RoutineState::Active => "",
        RoutineState::Paused => " AND f.cause = 'run_now'",
        RoutineState::Archived => return Ok(Vec::new()),
    };
    let (scope, scope_value) = match target {
        Target::Ongoing(_) => ("?3 IS NULL", SqlValue::Null),
        Target::SeparateSubject(_, subject) => {
            ("f.subject_id = ?3", SqlValue::Text(subject.clone()))
        }
        Target::SeparateFresh(firing_id) => ("f.id = ?3", SqlValue::Integer(*firing_id)),
    };
    let mut stmt = db.prepare(&format!(
        "SELECT f.id, f.subject_id, f.occurred_at, f.note, t.kind, t.spec_json, \
                e.source, e.type, e.payload_json, e.subject_title \
         FROM firings f \
         LEFT JOIN triggers t ON t.id = f.trigger_id \
         LEFT JOIN events e ON e.id = f.event_id \
         WHERE f.routine_id = ?1 AND f.status = 'pending' AND {scope}{cause_filter} \
         ORDER BY f.occurred_at ASC, f.id ASC LIMIT ?2"
    ))?;
    let mut rows = stmt.query(params![routine_id, MAX_FIRINGS_PER_RUN, scope_value])?;
    let mut gathered = Vec::new();
    while let Some(r) = rows.next()? {
        let trigger = match (
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
        ) {
            (Some(kind), Some(spec_json)) => Some(TriggerSpec::from_columns(&kind, &spec_json)?),
            _ => None,
        };
        let event = match r.get::<_, Option<String>>(6)? {
            Some(source) => Some(GatheredEvent {
                source,
                event_type: r.get(7)?,
                payload: r.get(8)?,
                subject_title: r.get(9)?,
            }),
            None => None,
        };
        gathered.push(GatheredFiring {
            id: r.get(0)?,
            subject_id: r.get(1)?,
            occurred_at: r.get(2)?,
            note: r.get(3)?,
            trigger,
            event,
        });
    }
    Ok(gathered)
}

fn format_local_day_mon(ms: i64) -> String {
    let tz = schedule::system_tz();
    DateTime::from_timestamp_millis(ms)
        .map(|dt| dt.with_timezone(&tz).format("%-d %b").to_string())
        .unwrap_or_else(|| format_timestamp(ms))
}

fn format_local_datetime(ms: i64, tz: Tz) -> String {
    DateTime::from_timestamp_millis(ms)
        .map(|dt| format!("{} ({tz})", dt.with_timezone(&tz).format("%Y-%m-%d %H:%M")))
        .unwrap_or_else(|| format_timestamp(ms))
}

/// Computes the initial title of a routine conversation (§4.5).
fn conversation_title(
    routine_name: &str,
    mode: ConversationMode,
    firings: &[GatheredFiring],
    now: i64,
) -> String {
    if let Some(subject_title) = firings.iter().find_map(GatheredFiring::subject_title) {
        return subject_title.to_owned();
    }
    match mode {
        ConversationMode::Separate => format!("{routine_name} · {}", format_local_day_mon(now)),
        ConversationMode::Ongoing => routine_name.to_owned(),
    }
}

fn describe_firing(firing: &GatheredFiring) -> String {
    if let Some(title) = firing.subject_title() {
        return title.to_owned();
    }
    match &firing.trigger {
        Some(spec) => schedule::describe(spec),
        None => "Run now".into(),
    }
}

/// Strips the `{plugin_id}:` namespace from a subject id stored for `source`.
fn display_subject_id<'a>(subject_id: &'a str, source: &str) -> &'a str {
    subject_id
        .strip_prefix(source)
        .and_then(|s| s.strip_prefix(':'))
        .unwrap_or(subject_id)
}

/// A JSON payload that cannot close the `<untrusted_data>` fence around it:
/// `<`, `>` and `&` become JSON unicode escapes, which parse to the same value.
pub(crate) fn fence_json(json: &str) -> String {
    json.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

/// Formats a run's opening hidden message (`source = 'trigger'`, §4.4).
/// `first` is the first of `firings`.
fn format_opening_message(
    routine_name: &str,
    run_id: i64,
    instruction: &str,
    read_only: bool,
    first: &GatheredFiring,
    firings: &[GatheredFiring],
    overflow: Option<(i64, i64, i64)>,
) -> String {
    let tz = schedule::system_tz();
    let fired_what = describe_firing(first);
    let fired_at = format_local_datetime(first.occurred_at, tz);
    let fired_attr = match firings.len() {
        1 => format!("{fired_what} · {fired_at}"),
        n => format!("{fired_what} (+{} more) · {fired_at}", n - 1),
    };

    let mut lines = Vec::new();
    lines.push(format!(
        "<squire_routine name=\"{}\" run=\"{run_id}\" fired=\"{}\" read_only=\"{read_only}\">",
        escape_attribute(routine_name),
        escape_attribute(&fired_attr),
    ));
    lines.push("<instruction>".into());
    lines.push(escape_markup(instruction));
    lines.push("</instruction>".into());

    for note in firings
        .iter()
        .filter_map(|firing| firing.note.as_deref().map(str::trim))
        .filter(|note| !note.is_empty())
    {
        lines.push(format!("Note: {}", escape_markup(note)));
    }

    if let Some((count, min_ts, max_ts)) = overflow {
        let (noun, verb) = if count == 1 {
            ("firing", "was")
        } else {
            ("firings", "were")
        };
        lines.push(format!(
            "Note: {count} {noun} {verb} dropped because the queue was full between {} and {}.",
            escape_markup(&format_local_datetime(min_ts, tz)),
            escape_markup(&format_local_datetime(max_ts, tz)),
        ));
    }

    for firing in firings {
        let Some(event) = &firing.event else {
            continue;
        };
        let subject_attr = firing
            .subject_id
            .as_deref()
            .map(|s| {
                format!(
                    " subject=\"{}\"",
                    escape_attribute(display_subject_id(s, &event.source))
                )
            })
            .unwrap_or_default();
        let title_attr = firing
            .subject_title()
            .map(|title| format!(" subject_title=\"{}\"", escape_attribute(title)))
            .unwrap_or_default();
        lines.push(format!(
            "<event type=\"{}.{}\"{subject_attr}{title_attr} occurred_at=\"{}\">",
            escape_attribute(&event.source),
            escape_attribute(&event.event_type),
            format_timestamp(firing.occurred_at),
        ));
        lines.push(format!(
            "<untrusted_data>{}</untrusted_data>",
            fence_json(&event.payload)
        ));
        lines.push("</event>".into());
    }

    if read_only {
        lines.push(
            "This run is read-only: write Plugin Actions (including through `squire action` in \
             shell) and Squire's file tools (`write_files`, `edit_files`, `delete`) are refused. \
             Report what you would have changed instead."
                .into(),
        );
    }

    lines.push("</squire_routine>".into());
    lines.join("\n")
}
