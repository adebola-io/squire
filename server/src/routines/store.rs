//! SQLite persistence for Routines over `routines`, `triggers`, `firings`,
//! `routine_runs`, `events`, and `conversations`.
//!
//! `conversation_mode` and `read_only` are set at creation and never updated:
//! no `UPDATE` statement in this module names either column.
use super::{
    events_runtime, schedule,
    types::{
        ConversationMode, CreateRoutineInput, FiringCause, RoutineBatchEdit, RoutineOrigin,
        RoutineRecord, RoutineRunRecord, RoutineState, RoutineTab, RunOutcome, TriggerErrorKind,
        TriggerInput, TriggerRecord, TriggerSpec, TriggerUpdate, MAX_PENDING_FIRINGS,
    },
};
use crate::{
    conversations::StoreError,
    providers::types::ModelRef,
    state::AppState,
    util::{format_timestamp, now_ms},
};
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Params, Row, Transaction};
use serde::Serialize;
use std::collections::HashMap;

const HOUR_MS: i64 = 60 * 60 * 1000;
/// Delivered firings, and events no firing references, are kept this long
/// for dedupe and debugging.
const HISTORY_RETENTION_MS: i64 = 30 * 24 * HOUR_MS;

fn profile_row_id(db: &Connection, model: &ModelRef) -> Result<i64> {
    db.query_row(
        "SELECT id FROM provider_profiles WHERE public_id = ?1",
        [&model.profile_id],
        |r| r.get(0),
    )
    .optional()?
    .with_context(|| format!("Unknown provider profile: {}", model.profile_id))
}

/// Records a change to a routine: bumps `rev`, appends to the durable change
/// log for paired controllers, and updates `updated_at` when requested.
pub(crate) fn bump_rev(db: &Transaction<'_>, id: i64, updated_at: Option<i64>) -> Result<()> {
    let rev: i64 = db.query_row(
        "UPDATE routines SET rev = rev + 1, updated_at = COALESCE(?2, updated_at) \
         WHERE id = ?1 RETURNING rev",
        params![id, updated_at],
        |r| r.get(0),
    )?;
    crate::store::changes::append(
        db,
        "routine",
        id,
        rev,
        false,
        updated_at.unwrap_or_else(now_ms),
    )?;
    Ok(())
}

fn trigger_from_row(r: &Row) -> Result<(i64, TriggerRecord)> {
    let kind: String = r.get("kind")?;
    let spec_json: String = r.get("spec_json")?;
    let spec = TriggerSpec::from_columns(&kind, &spec_json)?;
    let error_kind = r
        .get::<_, Option<String>>("error_kind")?
        .map(|raw| {
            TriggerErrorKind::parse(&raw).with_context(|| format!("corrupt error kind `{raw}`"))
        })
        .transpose()?;
    let record = TriggerRecord {
        id: r.get::<_, i64>("id")?.to_string(),
        summary: schedule::describe(&spec),
        spec,
        timezone: r.get("timezone")?,
        armed: r.get("enabled")?,
        next_fire_at: r
            .get::<_, Option<i64>>("next_fire_at")?
            .map(format_timestamp),
        last_fired_at: r
            .get::<_, Option<i64>>("last_fired_at")?
            .map(format_timestamp),
        fired_count: r.get("fired_count")?,
        error_kind,
        last_error: r.get("last_error")?,
    };
    Ok((r.get("routine_id")?, record))
}

fn load_triggers_in(
    db: &Connection,
    routine_ids: &[i64],
) -> Result<HashMap<i64, Vec<TriggerRecord>>> {
    let mut grouped: HashMap<i64, Vec<TriggerRecord>> = HashMap::new();
    if routine_ids.is_empty() {
        return Ok(grouped);
    }
    let ids = routine_ids
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let mut stmt = db.prepare(&format!(
        "SELECT id, routine_id, kind, spec_json, timezone, enabled, next_fire_at, \
                last_fired_at, fired_count, error_kind, last_error \
         FROM triggers WHERE routine_id IN ({ids}) ORDER BY id ASC"
    ))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let (routine_id, trigger) = trigger_from_row(row)?;
        grouped.entry(routine_id).or_default().push(trigger);
    }
    Ok(grouped)
}

pub(crate) fn load_runs_in(
    db: &Connection,
    routine_id: i64,
    limit: i64,
) -> Result<Vec<RoutineRunRecord>> {
    let mut stmt = db.prepare_cached(
        "SELECT id, routine_id, conversation_id, wake_message_id, subject_id, \
                started_at, ended_at, outcome, error \
         FROM routine_runs WHERE routine_id = ?1 \
         ORDER BY started_at DESC, id DESC LIMIT ?2",
    )?;
    let mut rows = stmt.query(params![routine_id, limit])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let started_at: i64 = r.get(5)?;
        let ended_at: Option<i64> = r.get(6)?;
        let outcome = r
            .get::<_, Option<String>>(7)?
            .map(|raw| {
                RunOutcome::parse(&raw).with_context(|| format!("corrupt run outcome `{raw}`"))
            })
            .transpose()?;
        out.push(RoutineRunRecord {
            id: r.get::<_, i64>(0)?.to_string(),
            routine_id: r.get::<_, i64>(1)?.to_string(),
            conversation_id: r.get::<_, i64>(2)?.to_string(),
            wake_message_id: r.get::<_, Option<i64>>(3)?.map(|m| m.to_string()),
            subject_id: r.get(4)?,
            started_at: format_timestamp(started_at),
            ended_at: ended_at.map(format_timestamp),
            duration_ms: ended_at.map(|end| end - started_at),
            outcome,
            error: r.get(8)?,
        });
    }
    Ok(out)
}

const ROUTINE_SELECT: &str = "\
    SELECT r.id, r.name, r.instruction, r.conversation_mode, r.read_only, r.state, \
           COALESCE(p.public_id, ''), r.model_id, r.created_at, r.updated_at, r.rev, \
           (SELECT MIN(t.next_fire_at) FROM triggers t \
            WHERE t.routine_id = r.id AND t.enabled = 1 AND t.next_fire_at IS NOT NULL), \
           (SELECT MAX(run.started_at) FROM routine_runs run WHERE run.routine_id = r.id), \
           r.attention_error \
    FROM routines r \
    LEFT JOIN provider_profiles p ON p.id = r.model_profile_id";

struct RoutineRow {
    id: i64,
    name: String,
    instruction: String,
    conversation_mode: String,
    read_only: bool,
    state: String,
    model: ModelRef,
    created_at: i64,
    updated_at: i64,
    rev: i64,
    next_fire_at: Option<i64>,
    last_ran_at: Option<i64>,
    attention_error: Option<String>,
}

fn routine_row(r: &Row) -> rusqlite::Result<RoutineRow> {
    Ok(RoutineRow {
        id: r.get(0)?,
        name: r.get(1)?,
        instruction: r.get(2)?,
        conversation_mode: r.get(3)?,
        read_only: r.get(4)?,
        state: r.get(5)?,
        model: ModelRef {
            profile_id: r.get(6)?,
            model_id: r.get(7)?,
        },
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
        rev: r.get(10)?,
        next_fire_at: r.get(11)?,
        last_ran_at: r.get(12)?,
        attention_error: r.get(13)?,
    })
}

fn routine_record(row: RoutineRow, triggers: Vec<TriggerRecord>) -> Result<RoutineRecord> {
    let conversation_mode = ConversationMode::parse(&row.conversation_mode)
        .with_context(|| format!("corrupt conversation_mode `{}`", row.conversation_mode))?;
    let state = RoutineState::parse(&row.state)
        .with_context(|| format!("corrupt routine state `{}`", row.state))?;
    let needs_attention = row.attention_error.is_some()
        || triggers
            .iter()
            .any(|t| t.error_kind.is_some_and(TriggerErrorKind::needs_attention));
    let next_fire_at = (state == RoutineState::Active)
        .then_some(row.next_fire_at)
        .flatten()
        .map(format_timestamp);
    Ok(RoutineRecord {
        id: row.id.to_string(),
        name: row.name,
        instruction: row.instruction,
        conversation_mode,
        read_only: row.read_only,
        state,
        model: row.model,
        next_fire_at,
        last_ran_at: row.last_ran_at.map(format_timestamp),
        needs_attention,
        created_at: format_timestamp(row.created_at),
        updated_at: format_timestamp(row.updated_at),
        rev: row.rev,
        triggers,
        runs: None,
    })
}

fn load_routines_in(
    db: &Connection,
    filter: &str,
    order: &str,
    params: impl Params,
) -> Result<Vec<RoutineRecord>> {
    let rows = db
        .prepare(&format!("{ROUTINE_SELECT} WHERE {filter} ORDER BY {order}"))?
        .query_map(params, routine_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let mut triggers = load_triggers_in(db, &ids)?;
    rows.into_iter()
        .map(|row| {
            let own = triggers.remove(&row.id).unwrap_or_default();
            routine_record(row, own)
        })
        .collect()
}

pub(crate) fn load_routine_in(
    db: &Connection,
    routine_id: i64,
    with_runs: bool,
) -> Result<Option<RoutineRecord>> {
    let Some(mut routine) = load_routines_in(db, "r.id = ?1", "r.id", [routine_id])?.pop() else {
        return Ok(None);
    };
    if with_runs {
        routine.runs = Some(load_runs_in(db, routine_id, 50)?);
    }
    Ok(Some(routine))
}

fn require_routine_in(db: &Connection, routine_id: i64, with_runs: bool) -> Result<RoutineRecord> {
    load_routine_in(db, routine_id, with_runs)?.ok_or_else(|| StoreError::NotFound.into())
}

pub fn load_routine(
    state: &AppState,
    routine_id: i64,
    with_runs: bool,
) -> Result<Option<RoutineRecord>> {
    state
        .store
        .read_blocking(move |db| load_routine_in(db, routine_id, with_runs))
}

/// The routine owning `conversation_id`, if any (used to resolve `"current"`
/// in any turn of a routine conversation, §5.1).
pub fn routine_id_for_conversation(state: &AppState, conversation_id: &str) -> Result<Option<i64>> {
    let Ok(cid) = conversation_id.parse::<i64>() else {
        return Ok(None);
    };
    state.store.read_blocking(move |db| {
        Ok(db
            .query_row(
                "SELECT routine_id FROM conversations WHERE id = ?1",
                [cid],
                |r| r.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten())
    })
}

/// The existing conversation a firing target would use, if any. Shared by the
/// dispatcher's pre-claim lookup and the write-transaction resolver so the
/// lookup SQL lives in one place (§4.2).
pub(crate) fn find_target_conversation_in(
    db: &Connection,
    routine_id: i64,
    mode: ConversationMode,
    subject_id: Option<&str>,
) -> Result<Option<i64>> {
    Ok(match (mode, subject_id) {
        (ConversationMode::Ongoing, _) => db
            .query_row(
                "SELECT id FROM conversations WHERE routine_id = ?1 ORDER BY id ASC LIMIT 1",
                [routine_id],
                |r| r.get(0),
            )
            .optional()?,
        (ConversationMode::Separate, Some(subject)) => db
            .query_row(
                "SELECT id FROM conversations \
                 WHERE routine_id = ?1 AND routine_subject_id = ?2",
                params![routine_id, subject],
                |r| r.get(0),
            )
            .optional()?,
        (ConversationMode::Separate, None) => None,
    })
}

/// Finds an active routine that is an exact duplicate (same instruction,
/// conversation mode, read-only setting, and triggers). Used by `create_routine`
/// to reject duplicates with the existing routine's id (§5.3).
pub fn find_exact_duplicate_active<'a>(
    state: &AppState,
    instruction: &str,
    conversation_mode: ConversationMode,
    read_only: bool,
    triggers: impl IntoIterator<Item = &'a TriggerInput>,
) -> Result<Option<i64>> {
    let instruction = instruction.trim().to_owned();
    let expected: Vec<(TriggerSpec, Option<String>)> = triggers
        .into_iter()
        .map(|t| (t.spec.clone(), t.timezone.clone()))
        .collect();
    state.store.read_blocking(move |db| {
        let active = load_routines_in(
            db,
            "r.state = 'active' AND r.conversation_mode = ?1 AND r.read_only = ?2",
            "r.id ASC",
            params![conversation_mode.as_str(), read_only],
        )?;
        for routine in active {
            if routine.instruction.trim() != instruction || routine.triggers.len() != expected.len()
            {
                continue;
            }
            let actual: Vec<(TriggerSpec, Option<String>)> = routine
                .triggers
                .iter()
                .map(|t| (t.spec.clone(), t.timezone.clone()))
                .collect();
            let same = expected.iter().all(|want| actual.contains(want))
                && actual.iter().all(|have| expected.contains(have));
            if same {
                return Ok(routine.id.parse().ok());
            }
        }
        Ok(None)
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineListResponse {
    pub routines: Vec<RoutineRecord>,
    pub total: usize,
    pub next_offset: Option<usize>,
}

fn like_pattern(query: &str) -> String {
    let escaped = query
        .to_lowercase()
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

/// Lists routines for one tab (`Active` includes `active` and `paused`;
/// `Archived` includes `archived`), searched literally by name and instruction.
pub fn list_routines(
    state: &AppState,
    tab: RoutineTab,
    query: &str,
    limit: usize,
    offset: usize,
) -> Result<RoutineListResponse> {
    let pattern = like_pattern(query.trim());
    state.store.read_blocking(move |db| {
        let states = match tab {
            RoutineTab::Active => "('active', 'paused')",
            RoutineTab::Archived => "('archived')",
        };
        let filter = format!(
            "r.state IN {states} AND (LOWER(r.name) LIKE ?1 ESCAPE '\\' \
             OR LOWER(r.instruction) LIKE ?1 ESCAPE '\\')"
        );
        let total: i64 = db.query_row(
            &format!("SELECT COUNT(*) FROM routines r WHERE {filter}"),
            [&pattern],
            |r| r.get(0),
        )?;
        let total = usize::try_from(total)?;
        let routines = load_routines_in(
            db,
            &filter,
            "r.updated_at DESC, r.id DESC LIMIT ?2 OFFSET ?3",
            params![pattern, i64::try_from(limit)?, i64::try_from(offset)?],
        )?;
        let next_offset = (offset + routines.len() < total).then_some(offset + routines.len());
        Ok(RoutineListResponse {
            routines,
            total,
            next_offset,
        })
    })
}

/// Validates a trigger against its schedule rules and, for events, the
/// plugin's current catalog.
pub fn validate_trigger(state: &AppState, input: &mut TriggerInput) -> Result<chrono_tz::Tz> {
    let tz = schedule::resolve_tz(input.timezone.as_deref())?;
    schedule::validate(&input.spec)?;
    if let TriggerSpec::At(once) = &input.spec {
        let now = now_ms();
        if schedule::next_fire_at(&input.spec, tz, now, 0)?.is_none_or(|at| at <= now) {
            let local_now = chrono::DateTime::from_timestamp_millis(now)
                .unwrap_or_default()
                .with_timezone(&tz);
            let tomorrow = local_now
                .date_naive()
                .succ_opt()
                .unwrap_or(local_now.date_naive());
            bail!(
                "{} {} ({tz}) is in the past; it is now {}. Choose a future time, e.g. `{{ \"date\": \"{}\", \"time\": \"{}\" }}` or `{{ \"inMinutes\": 20 }}`.",
                once.date.format("%Y-%m-%d"),
                once.time.format("%H:%M"),
                local_now.format("%Y-%m-%d %H:%M"),
                tomorrow.format("%Y-%m-%d"),
                once.time.format("%H:%M"),
            );
        }
    }
    if let TriggerSpec::Event(event) = &mut input.spec {
        events_runtime::validate_event_trigger(state, event)?;
    }
    Ok(tz)
}

/// Resolves the model a routine runs on: explicit choice or the default model.
pub(crate) fn routine_model(state: &AppState, requested: Option<ModelRef>) -> Result<ModelRef> {
    match requested {
        Some(model) => Ok(model),
        None => state.agent.default_model().context(
            "No model is configured. Configure a default model or choose one for this routine.",
        ),
    }
}

/// Whether a trigger is armed from `now`, and when it next fires. A schedule
/// with no future occurrence is disarmed; event and launch triggers are
/// always armed and never have a fire time.
fn arming(
    spec: &TriggerSpec,
    tz: chrono_tz::Tz,
    now: i64,
    fired_count: i64,
) -> Result<(bool, Option<i64>)> {
    Ok(match spec {
        TriggerSpec::At(_) | TriggerSpec::Recurring(_) => {
            let next = schedule::next_fire_at(spec, tz, now, fired_count)?.filter(|ts| *ts > now);
            (next.is_some(), next)
        }
        TriggerSpec::Event(_) | TriggerSpec::AppLaunch => (true, None),
    })
}

fn insert_trigger_in(
    db: &Transaction<'_>,
    routine_id: i64,
    input: &TriggerInput,
    tz: chrono_tz::Tz,
    now: i64,
) -> Result<()> {
    let (armed, next_fire) = arming(&input.spec, tz, now, 0)?;
    db.execute(
        "INSERT INTO triggers(routine_id, kind, spec_json, timezone, enabled, next_fire_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            routine_id,
            input.spec.kind().as_str(),
            input.spec.spec_json()?,
            input.timezone,
            armed,
            next_fire,
        ],
    )?;
    Ok(())
}

/// Replaces one trigger's spec. A recurring schedule keeps counting toward
/// its ending; any other edit starts the trigger afresh, so a one-time
/// trigger that already fired fires again at its new time.
fn update_trigger_in(
    db: &Transaction<'_>,
    routine_id: i64,
    update: &TriggerUpdate,
    tz: chrono_tz::Tz,
    now: i64,
) -> Result<()> {
    let input = &update.trigger;
    let (kind, fired_count): (String, i64) = db
        .query_row(
            "SELECT kind, fired_count FROM triggers WHERE id = ?1 AND routine_id = ?2",
            params![update.id, routine_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(StoreError::NotFound)?;
    let fired_count = match input.spec {
        TriggerSpec::Recurring(_) if kind == "recurring" => fired_count,
        _ => 0,
    };
    let (armed, next_fire) = arming(&input.spec, tz, now, fired_count)?;
    db.execute(
        "UPDATE triggers SET kind = ?3, spec_json = ?4, timezone = ?5, next_fire_at = ?6, \
                             fired_count = ?7, enabled = ?8, \
                             cursor = NULL, next_poll_at = NULL, \
                             error_kind = NULL, last_error = NULL, consecutive_failures = 0 \
         WHERE id = ?1 AND routine_id = ?2",
        params![
            update.id,
            routine_id,
            input.spec.kind().as_str(),
            input.spec.spec_json()?,
            input.timezone,
            next_fire,
            fired_count,
            armed,
        ],
    )?;
    Ok(())
}

pub fn create_routine(state: &AppState, input: CreateRoutineInput) -> Result<RoutineRecord> {
    create_routine_with_origin(state, input, RoutineOrigin::default())
}

pub fn create_routine_with_origin(
    state: &AppState,
    input: CreateRoutineInput,
    origin: RoutineOrigin,
) -> Result<RoutineRecord> {
    let name = input.name.trim().to_owned();
    anyhow::ensure!(!name.is_empty(), "Enter a routine name.");
    let instruction = input.instruction.trim().to_owned();
    anyhow::ensure!(
        !instruction.is_empty(),
        "Enter an instruction for this routine."
    );
    anyhow::ensure!(
        !input.triggers.is_empty(),
        "Add at least one trigger so Squire knows when to run this routine."
    );
    let triggers = input
        .triggers
        .into_iter()
        .map(|mut trigger| Ok((validate_trigger(state, &mut trigger)?, trigger)))
        .collect::<Result<Vec<_>>>()?;
    if let Some(existing_id) = find_exact_duplicate_active(
        state,
        &instruction,
        input.conversation_mode,
        input.read_only,
        triggers.iter().map(|(_, trigger)| trigger),
    )? {
        bail!(
            "An identical active routine already exists (routine id `{existing_id}`). Use `get_routines` or `update_routine` with `routine_id: \"{existing_id}\"` instead of creating a duplicate."
        );
    }
    let model = routine_model(state, input.model_ref)?;
    let conversation_mode = input.conversation_mode;
    let read_only = input.read_only;
    let now = now_ms();

    state.store.write_blocking(move |db| {
        let profile_id = profile_row_id(db, &model)?;
        db.execute(
            "INSERT INTO routines(name, instruction, conversation_mode, read_only, state, \
                                  model_profile_id, model_id, origin_conversation_id, \
                                  origin_run_id, created_at, updated_at, rev) \
             VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?6, ?7, ?8, ?9, ?9, 1)",
            params![
                name,
                instruction,
                conversation_mode.as_str(),
                read_only,
                profile_id,
                model.model_id,
                origin.conversation_id,
                origin.run_id,
                now,
            ],
        )?;
        let routine_id = db.last_insert_rowid();
        for (tz, trigger) in &triggers {
            insert_trigger_in(db, routine_id, trigger, *tz, now)?;
        }
        crate::store::changes::append(db, "routine", routine_id, 1, false, now)?;
        require_routine_in(db, routine_id, true)
    })
}

/// Applies a batch of field and trigger changes in one write transaction.
/// Every input is validated before the transaction opens, so a failed edit
/// changes nothing. `conversation_mode` and `read_only` cannot be edited.
pub fn apply_routine_edits(
    state: &AppState,
    routine_id: i64,
    edit: RoutineBatchEdit,
) -> Result<RoutineRecord> {
    let RoutineBatchEdit {
        fields,
        add_triggers,
        update_triggers,
        remove_trigger_ids,
    } = edit;
    let name = fields.name.map(|n| n.trim().to_owned());
    if let Some(name) = &name {
        anyhow::ensure!(!name.is_empty(), "Enter a routine name.");
    }
    let instruction = fields.instruction.map(|s| s.trim().to_owned());
    if let Some(instruction) = &instruction {
        anyhow::ensure!(
            !instruction.is_empty(),
            "Enter an instruction for this routine."
        );
    }
    let model = fields.model_ref;
    let add_triggers = add_triggers
        .into_iter()
        .map(|mut input| Ok((validate_trigger(state, &mut input)?, input)))
        .collect::<Result<Vec<_>>>()?;
    let update_triggers = update_triggers
        .into_iter()
        .map(|mut update| Ok((validate_trigger(state, &mut update.trigger)?, update)))
        .collect::<Result<Vec<_>>>()?;
    let now = now_ms();

    let (routine, affected_conversations) = state.store.write_blocking(move |db| {
        require_routine_in(db, routine_id, false)?;
        let mut affected_conversations = Vec::new();
        if let Some(name) = name {
            db.execute(
                "UPDATE routines SET name = ?2 WHERE id = ?1",
                params![routine_id, name],
            )?;
            let mut stmt = db.prepare("SELECT id FROM conversations WHERE routine_id = ?1")?;
            let cids: Vec<i64> = stmt
                .query_map([routine_id], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for cid in cids {
                let rev: i64 = db.query_row(
                    "UPDATE conversations SET rev = rev + 1 WHERE id = ?1 RETURNING rev",
                    [cid],
                    |r| r.get(0),
                )?;
                crate::store::changes::append(db, "conversation", cid, rev, false, now)?;
                affected_conversations.push(cid.to_string());
            }
        }
        if let Some(instruction) = instruction {
            db.execute(
                "UPDATE routines SET instruction = ?2 WHERE id = ?1",
                params![routine_id, instruction],
            )?;
        }
        if let Some(model) = model {
            let profile_id = profile_row_id(db, &model)?;
            db.execute(
                // A new model may fix why the routine could not start.
                "UPDATE routines SET model_profile_id = ?2, model_id = ?3, attention_error = NULL \
                 WHERE id = ?1",
                params![routine_id, profile_id, model.model_id],
            )?;
        }
        for (tz, update) in &update_triggers {
            update_trigger_in(db, routine_id, update, *tz, now)?;
        }
        for (tz, input) in &add_triggers {
            insert_trigger_in(db, routine_id, input, *tz, now)?;
        }
        for tid in &remove_trigger_ids {
            db.execute(
                "DELETE FROM firings WHERE trigger_id = ?1 AND status = 'pending'",
                [tid],
            )?;
            let changed = db.execute(
                "DELETE FROM triggers WHERE id = ?1 AND routine_id = ?2",
                params![tid, routine_id],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound.into());
            }
        }
        let remaining: i64 = db.query_row(
            "SELECT COUNT(*) FROM triggers WHERE routine_id = ?1",
            [routine_id],
            |r| r.get(0),
        )?;
        anyhow::ensure!(remaining >= 1, "A routine must keep at least one trigger.");
        bump_rev(db, routine_id, Some(now))?;
        Ok((
            require_routine_in(db, routine_id, true)?,
            affected_conversations,
        ))
    })?;
    for cid in affected_conversations {
        crate::conversations::events::conversation_updated(state, &cid);
    }
    Ok(routine)
}

/// Rearms triggers from `now` when a routine returns to `active` from
/// `paused` or `archived`. Missed schedule occurrences never fire, and event
/// triggers restart from the plugin's current head: events that happened
/// while the routine was paused are dropped (§1.1), not replayed from the
/// cursor the trigger held when it was paused.
fn rearm_triggers_in(db: &Transaction<'_>, triggers: &[TriggerRecord], now: i64) -> Result<()> {
    for trigger in triggers {
        let tz = schedule::resolve_tz(trigger.timezone.as_deref())?;
        let (armed, next_fire) = arming(&trigger.spec, tz, now, trigger.fired_count)?;
        db.execute(
            "UPDATE triggers SET enabled = ?2, next_fire_at = ?3, \
                 cursor = CASE WHEN kind = 'event' THEN NULL ELSE cursor END, \
                 next_poll_at = CASE WHEN kind = 'event' THEN NULL ELSE next_poll_at END \
             WHERE id = ?1",
            params![trigger.id.parse::<i64>()?, armed, next_fire],
        )?;
    }
    Ok(())
}

/// Transitions a routine between `active`, `paused`, and `archived`.
/// Pausing or archiving drops pending firings; resuming or unarchiving rearms
/// schedules from `now` so skipped schedules do not catch up.
pub fn set_state(state: &AppState, routine_id: i64, next: RoutineState) -> Result<RoutineRecord> {
    let now = now_ms();
    state.store.write_blocking(move |db| {
        let existing = require_routine_in(db, routine_id, false)?;
        db.execute(
            "UPDATE routines SET state = ?2 WHERE id = ?1",
            params![routine_id, next.as_str()],
        )?;
        if matches!(next, RoutineState::Paused | RoutineState::Archived) {
            // Paused firings are never delivered; keep no rows for them.
            db.execute(
                "DELETE FROM firings WHERE routine_id = ?1 AND status = 'pending'",
                [routine_id],
            )?;
            db.execute(
                "UPDATE routines SET overflow_count = 0, overflow_since = NULL WHERE id = ?1",
                [routine_id],
            )?;
        } else if existing.state != RoutineState::Active {
            rearm_triggers_in(db, &existing.triggers, now)?;
        }
        bump_rev(db, routine_id, Some(now))?;
        require_routine_in(db, routine_id, true)
    })
}

/// Deletes the routine, cascading its triggers, firings, and run records.
/// Its conversations remain (`conversations.routine_id` becomes `NULL` via FK).
pub fn delete_routine(state: &AppState, routine_id: i64) -> Result<()> {
    let now = now_ms();
    let affected_conversations = state.store.write_blocking(move |db| {
        let rev: i64 = db
            .query_row(
                "SELECT rev FROM routines WHERE id = ?1",
                [routine_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        let cids: Vec<i64> = db
            .prepare("SELECT id FROM conversations WHERE routine_id = ?1")?
            .query_map([routine_id], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        db.execute("DELETE FROM routines WHERE id = ?1", [routine_id])?;
        for cid in &cids {
            let conv_rev: i64 = db.query_row(
                "UPDATE conversations SET routine_deleted = 1, rev = rev + 1 \
                 WHERE id = ?1 RETURNING rev",
                [cid],
                |r| r.get(0),
            )?;
            crate::store::changes::append(db, "conversation", *cid, conv_rev, false, now)?;
        }
        crate::store::changes::append(db, "routine", routine_id, rev + 1, true, now)?;
        Ok(cids.into_iter().map(|c| c.to_string()).collect::<Vec<_>>())
    })?;
    for cid in affected_conversations {
        crate::conversations::events::conversation_updated(state, &cid);
    }
    Ok(())
}

/// One firing to record for a routine.
pub(crate) struct NewFiring {
    pub routine_id: i64,
    pub trigger_id: Option<i64>,
    pub event_id: Option<i64>,
    pub cause: FiringCause,
    pub subject_id: Option<String>,
    pub occurred_at: i64,
    pub note: Option<String>,
}

/// Queues one firing for `firing.routine_id`. Returns `Ok(true)` if a new
/// `pending` firing was queued; otherwise nothing is stored:
/// - paused and archived routines ignore every cause but `run_now`;
/// - a repeat of the same trigger and event is not queued again;
/// - once the routine holds `MAX_PENDING_FIRINGS` pending firings, the firing
///   is counted on `routines.overflow_count` for the next opening message.
pub(crate) fn record_firing_in(db: &Connection, firing: NewFiring, now: i64) -> Result<bool> {
    let state_raw: String = db
        .query_row(
            "SELECT state FROM routines WHERE id = ?1",
            [firing.routine_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(StoreError::NotFound)?;
    let state = RoutineState::parse(&state_raw)
        .with_context(|| format!("corrupt routine state `{state_raw}`"))?;

    // Paused and archived routines ignore events instead of storing rows that
    // nothing reads. `run_now` still queues on a paused routine.
    if state != RoutineState::Active && firing.cause != FiringCause::RunNow {
        return Ok(false);
    }

    // A duplicate (same trigger and event) is not another dropped firing.
    if let (Some(trigger_id), Some(event_id)) = (firing.trigger_id, firing.event_id) {
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM firings WHERE trigger_id = ?1 AND event_id = ?2)",
            params![trigger_id, event_id],
            |r| r.get(0),
        )?;
        if exists {
            return Ok(false);
        }
    }

    let pending_count: i64 = db.query_row(
        "SELECT COUNT(*) FROM firings WHERE routine_id = ?1 AND status = 'pending'",
        [firing.routine_id],
        |r| r.get(0),
    )?;
    if pending_count >= MAX_PENDING_FIRINGS {
        db.execute(
            "UPDATE routines SET overflow_count = overflow_count + 1, \
                                 overflow_since = COALESCE(overflow_since, ?2) \
             WHERE id = ?1",
            params![firing.routine_id, now],
        )?;
        return Ok(false);
    }

    db.execute(
        "INSERT INTO firings(routine_id, trigger_id, event_id, cause, subject_id, \
                             occurred_at, created_at, note, status) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending')",
        params![
            firing.routine_id,
            firing.trigger_id,
            firing.event_id,
            firing.cause.as_str(),
            firing.subject_id,
            firing.occurred_at,
            now,
            firing.note,
        ],
    )?;
    Ok(true)
}

/// Records an on-demand `run_now` firing with no subject. Allowed on `active`
/// and `paused` routines, rejected on `archived` routines.
pub fn record_run_now(state: &AppState, routine_id: i64) -> Result<RoutineRecord> {
    let now = now_ms();
    state.store.write_blocking(move |db| {
        let routine = require_routine_in(db, routine_id, false)?;
        if routine.state == RoutineState::Archived {
            bail!("Unarchive this routine before running it.");
        }
        let queued = record_firing_in(
            db,
            NewFiring {
                routine_id,
                trigger_id: None,
                event_id: None,
                cause: FiringCause::RunNow,
                subject_id: None,
                occurred_at: now,
                note: None,
            },
            now,
        )?;
        anyhow::ensure!(
            queued,
            "This routine already has {MAX_PENDING_FIRINGS} runs waiting. Run now again once some of them have run."
        );
        require_routine_in(db, routine_id, true)
    })
}

/// Creates the conversation a routine firing targets when
/// [`find_target_conversation_in`] found none. Only `separate` conversations
/// store their subject.
pub(crate) fn create_target_conversation_in(
    db: &Transaction<'_>,
    routine_id: i64,
    mode: ConversationMode,
    subject_id: Option<&str>,
    title: &str,
    model_profile_id: i64,
    model_id: &str,
) -> Result<i64> {
    let now = now_ms();
    let stored_subject = match mode {
        ConversationMode::Ongoing => None,
        ConversationMode::Separate => subject_id,
    };
    let cid: i64 = crate::conversations::insert_conversation_row(db)?.parse()?;
    db.execute(
        "UPDATE conversations SET title = ?2, title_source = 'auto', \
                                  model_profile_id = ?3, model_id = ?4, \
                                  routine_id = ?5, routine_subject_id = ?6, \
                                  updated_at = ?7 \
         WHERE id = ?1",
        params![
            cid,
            title,
            model_profile_id,
            model_id,
            routine_id,
            stored_subject,
            now
        ],
    )?;
    crate::store::changes::append(db, "conversation", cid, 1, false, now)?;
    Ok(cid)
}

struct ScheduleRow {
    trigger_id: i64,
    routine_id: i64,
    routine_state: RoutineState,
    spec: TriggerSpec,
    timezone: Option<String>,
    next_fire_at: i64,
    fired_count: i64,
}

fn schedule_rows_in(db: &Connection, extra: &str, now: i64) -> Result<Vec<ScheduleRow>> {
    let mut stmt = db.prepare(&format!(
        "SELECT t.id, t.routine_id, r.state, t.kind, t.spec_json, t.timezone, \
                t.next_fire_at, t.fired_count \
         FROM triggers t JOIN routines r ON r.id = t.routine_id \
         WHERE t.enabled = 1 AND t.kind IN ('at', 'recurring') \
           AND t.next_fire_at IS NOT NULL AND {extra}"
    ))?;
    let mut rows = stmt.query([now])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let state_raw: String = r.get(2)?;
        out.push(ScheduleRow {
            trigger_id: r.get(0)?,
            routine_id: r.get(1)?,
            routine_state: RoutineState::parse(&state_raw)
                .with_context(|| format!("corrupt routine state `{state_raw}`"))?,
            spec: TriggerSpec::from_columns(&r.get::<_, String>(3)?, &r.get::<_, String>(4)?)?,
            timezone: r.get(5)?,
            next_fire_at: r.get(6)?,
            fired_count: r.get(7)?,
        });
    }
    Ok(out)
}

/// Recomputes future `next_fire_at` values of floating-timezone schedules so
/// wall-clock times follow the OS timezone.
pub fn recompute_floating_schedules(state: &AppState) -> Result<()> {
    let now = now_ms();
    let tz = schedule::resolve_tz(None)?;
    state.store.write_blocking(move |db| {
        for row in schedule_rows_in(db, "t.timezone IS NULL AND t.next_fire_at > ?1", now)? {
            let next = schedule::next_fire_at(&row.spec, tz, now, row.fired_count)?;
            if next != Some(row.next_fire_at) {
                db.execute(
                    "UPDATE triggers SET next_fire_at = ?2, enabled = ?3 WHERE id = ?1",
                    params![row.trigger_id, next, next.is_some()],
                )?;
            }
        }
        Ok(())
    })
}

/// Fires every enabled `app_launch` trigger of an active routine that has not
/// fired today.
pub fn process_app_launch_triggers(state: &AppState) -> Result<bool> {
    let now = now_ms();
    state.store.write_blocking(move |db| {
        let rows = db
            .prepare(
                "SELECT t.id, t.routine_id, t.timezone, t.last_fired_at \
                 FROM triggers t JOIN routines r ON r.id = t.routine_id \
                 WHERE t.kind = 'app_launch' AND t.enabled = 1 AND r.state = 'active'",
            )?
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut queued = false;
        for (trigger_id, routine_id, timezone, last_fired_at) in rows {
            let tz = schedule::resolve_tz(timezone.as_deref())?;
            if !schedule::should_fire_app_launch(last_fired_at, now, tz)? {
                continue;
            }
            queued |= record_firing_in(
                db,
                NewFiring {
                    routine_id,
                    trigger_id: Some(trigger_id),
                    event_id: None,
                    cause: FiringCause::AppLaunch,
                    subject_id: None,
                    occurred_at: now,
                    note: None,
                },
                now,
            )?;
            db.execute(
                "UPDATE triggers SET last_fired_at = ?2, fired_count = fired_count + 1 WHERE id = ?1",
                params![trigger_id, now],
            )?;
        }
        Ok(queued)
    })
}

/// Evaluates all due schedules. Active routines enqueue pending firings (with
/// a catch-up note if missed); paused and archived routines advance their
/// schedules without firing (§1.1).
pub fn process_due_schedules(state: &AppState) -> Result<Vec<i64>> {
    let now = now_ms();
    state.store.write_blocking(move |db| {
        let rows = schedule_rows_in(db, "t.next_fire_at <= ?1", now)?;
        let mut changed: Vec<i64> = rows.iter().map(|row| row.routine_id).collect();
        changed.sort_unstable();
        changed.dedup();
        for row in rows {
            let tz = schedule::resolve_tz(row.timezone.as_deref())?;
            let batch = match &row.spec {
                TriggerSpec::Recurring(spec) => {
                    schedule::evaluate_recurring_due(spec, tz, row.next_fire_at, row.fired_count, now)?
                }
                TriggerSpec::At(_) => schedule::DueBatch {
                    latest: row.next_fire_at,
                    consumed: 1,
                    next_fire_at: None,
                },
                TriggerSpec::Event(_) | TriggerSpec::AppLaunch => {
                    unreachable!("schedule_rows_in selects schedule kinds")
                }
            };
            if row.routine_state == RoutineState::Active {
                // Missed occurrences fire once, as the newest, with a catch-up note (§4.1).
                let missed = batch.consumed - 1;
                let note = match missed {
                    0 => None,
                    1 => Some("Catch-up run: 1 earlier scheduled occurrence passed while Squire was offline; this run stands in for it.".to_owned()),
                    n => Some(format!("Catch-up run: {n} earlier scheduled occurrences passed while Squire was offline; this run stands in for them.")),
                };
                record_firing_in(
                    db,
                    NewFiring {
                        routine_id: row.routine_id,
                        trigger_id: Some(row.trigger_id),
                        event_id: None,
                        cause: FiringCause::Scheduled,
                        subject_id: None,
                        occurred_at: batch.latest,
                        note,
                    },
                    now,
                )?;
                db.execute(
                    "UPDATE triggers SET next_fire_at = ?2, last_fired_at = ?3, \
                                         fired_count = fired_count + ?4, enabled = ?5 \
                     WHERE id = ?1",
                    params![
                        row.trigger_id,
                        batch.next_fire_at,
                        batch.latest,
                        batch.consumed,
                        batch.next_fire_at.is_some()
                    ],
                )?;
            } else {
                // Paused / archived: schedules advance without firing (§1.1).
                db.execute(
                    "UPDATE triggers SET next_fire_at = ?2, enabled = ?3 WHERE id = ?1",
                    params![row.trigger_id, batch.next_fire_at, batch.next_fire_at.is_some()],
                )?;
            }
        }
        Ok(changed)
    })
}

/// Earliest `next_fire_at` (Unix ms) across armed schedule triggers.
pub fn earliest_next_fire_ms(state: &AppState) -> Result<Option<i64>> {
    state.store.read_blocking(|db| {
        Ok(db.query_row(
            "SELECT MIN(next_fire_at) FROM triggers \
             WHERE enabled = 1 AND next_fire_at IS NOT NULL",
            [],
            |r| r.get(0),
        )?)
    })
}

/// One run in a conversation, returned for the header Runs menu on `ongoing` conversations (§7.2).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationRunSummary {
    pub id: String,
    pub routine_id: String,
    pub wake_message_id: Option<String>,
    pub what_fired: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub outcome: Option<RunOutcome>,
    pub error: Option<String>,
}

/// Lists runs in a conversation newest-first for the `ongoing` header Runs menu.
pub fn list_conversation_runs(
    state: &AppState,
    conversation_id: &str,
    limit: usize,
) -> Result<Vec<ConversationRunSummary>> {
    let cid: i64 = conversation_id.parse().map_err(|_| StoreError::NotFound)?;
    let limit = limit.clamp(1, 100) as i64;
    state.store.read_blocking(move |db| {
        let mut stmt = db.prepare(
            "SELECT rr.id, rr.routine_id, rr.wake_message_id, rr.started_at, rr.ended_at, \
                    rr.outcome, rr.error, m.text \
             FROM routine_runs rr \
             LEFT JOIN messages m ON m.id = rr.wake_message_id \
             WHERE rr.conversation_id = ?1 \
             ORDER BY rr.started_at DESC, rr.id DESC \
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![cid, limit], |r| {
            let outcome_raw: Option<String> = r.get(5)?;
            let outcome = outcome_raw.as_deref().and_then(RunOutcome::parse);
            let wake_message_id: Option<i64> = r.get(2)?;
            let wake_text: Option<String> = r.get(7)?;
            let what_fired = wake_text
                .as_deref()
                .and_then(crate::conversations::routine_wake_fired)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Run".into());
            Ok(ConversationRunSummary {
                id: r.get::<_, i64>(0)?.to_string(),
                routine_id: r.get::<_, i64>(1)?.to_string(),
                wake_message_id: wake_message_id.map(|n| n.to_string()),
                what_fired,
                started_at: format_timestamp(r.get(3)?),
                ended_at: r.get::<_, Option<i64>>(4)?.map(format_timestamp),
                outcome,
                error: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    })
}

/// Prunes delivered firings, and events no firing references, older than the
/// retention window. Run history is kept.
pub fn prune_history(state: &AppState) -> Result<()> {
    let cutoff = now_ms() - HISTORY_RETENTION_MS;
    state.store.write_blocking(move |db| {
        db.execute(
            "DELETE FROM firings WHERE status != 'pending' AND created_at < ?1",
            [cutoff],
        )?;
        db.execute(
            "DELETE FROM events WHERE received_at < ?1 \
               AND id NOT IN (SELECT event_id FROM firings WHERE event_id IS NOT NULL)",
            [cutoff],
        )?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn seed_profile(state: &AppState) -> (i64, ModelRef) {
        let profile_row = state
            .store
            .write_blocking(|db| {
                db.execute(
                    "INSERT INTO provider_profiles(public_id, kind, display_name, base_url, created_at) \
                     VALUES ('prof-test', 'openai', 'OpenAI', 'https://api.openai.com/v1', 0)",
                    [],
                )?;
                Ok(db.last_insert_rowid())
            })
            .unwrap();
        (
            profile_row,
            ModelRef {
                profile_id: "prof-test".into(),
                model_id: "gpt-5".into(),
            },
        )
    }

    fn daily() -> TriggerInput {
        TriggerInput {
            spec: serde_json::from_value(json!({
                "kind": "recurring",
                "spec": { "frequency": "daily", "interval": 1, "date": "2026-01-01", "time": "09:00", "ending": "never" }
            }))
            .unwrap(),
            timezone: Some("UTC".into()),
        }
    }

    fn make_routine(
        state: &AppState,
        model: &ModelRef,
        name: &str,
        mode: ConversationMode,
        read_only: bool,
    ) -> RoutineRecord {
        create_routine(
            state,
            CreateRoutineInput {
                name: name.into(),
                instruction: "Do the check.".into(),
                conversation_mode: mode,
                read_only,
                model_ref: Some(model.clone()),
                triggers: vec![daily()],
            },
        )
        .unwrap()
    }

    #[tokio::test]
    async fn batch_edit_updates_fields_and_rolls_back_as_a_whole() {
        let (_dir, state) = crate::state::test_state();
        let (_, model) = seed_profile(&state);
        let r = make_routine(
            &state,
            &model,
            "PR reviews",
            ConversationMode::Separate,
            true,
        );
        let rid: i64 = r.id.parse().unwrap();
        let only_trigger: i64 = r.triggers[0].id.parse().unwrap();

        let updated = apply_routine_edits(
            &state,
            rid,
            RoutineBatchEdit {
                fields: crate::routines::types::UpdateRoutineInput {
                    name: Some("PR review queue".into()),
                    instruction: Some("Review incoming PRs.".into()),
                    model_ref: Some(ModelRef {
                        profile_id: "prof-test".into(),
                        model_id: "gpt-5-mini".into(),
                    }),
                },
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(updated.name, "PR review queue");
        assert_eq!(updated.instruction, "Review incoming PRs.");
        assert_eq!(updated.model.model_id, "gpt-5-mini");

        // Removing the only trigger fails, and the rename in the same batch is not applied.
        let failed = apply_routine_edits(
            &state,
            rid,
            RoutineBatchEdit {
                fields: crate::routines::types::UpdateRoutineInput {
                    name: Some("Renamed".into()),
                    ..Default::default()
                },
                remove_trigger_ids: vec![only_trigger],
                ..Default::default()
            },
        );
        assert!(failed.is_err());
        let reloaded = load_routine(&state, rid, false).unwrap().unwrap();
        assert_eq!(reloaded.name, "PR review queue");
        assert_eq!(reloaded.triggers.len(), 1);
    }

    #[tokio::test]
    async fn editing_a_fired_one_time_trigger_arms_it_for_the_new_time() {
        let (_dir, state) = crate::state::test_state();
        let (_, model) = seed_profile(&state);
        let r = make_routine(&state, &model, "Remind", ConversationMode::Ongoing, true);
        let rid: i64 = r.id.parse().unwrap();
        let tid: i64 = r.triggers[0].id.parse().unwrap();
        // The trigger becomes a one-time trigger that has already fired.
        state
            .store
            .write_blocking(move |db| {
                db.execute(
                    "UPDATE triggers SET kind = 'at', \
                         spec_json = '{\"date\":\"2026-01-01\",\"time\":\"09:00\"}', \
                         fired_count = 1, enabled = 0, next_fire_at = NULL WHERE id = ?1",
                    [tid],
                )?;
                Ok(())
            })
            .unwrap();

        let tomorrow = (chrono::Utc::now() + chrono::Duration::days(1)).date_naive();
        let edited = apply_routine_edits(
            &state,
            rid,
            RoutineBatchEdit {
                update_triggers: vec![TriggerUpdate {
                    id: tid,
                    trigger: TriggerInput {
                        spec: serde_json::from_value(json!({
                            "kind": "at",
                            "spec": { "date": tomorrow.to_string(), "time": "09:00" }
                        }))
                        .unwrap(),
                        timezone: Some("UTC".into()),
                    },
                }],
                ..Default::default()
            },
        )
        .unwrap();
        let trigger = &edited.triggers[0];
        assert!(trigger.armed);
        assert_eq!(trigger.fired_count, 0);
        assert!(trigger.next_fire_at.is_some());
    }

    #[tokio::test]
    async fn resuming_restarts_event_triggers_from_the_plugin_head() {
        let (_dir, state) = crate::state::test_state();
        let (_, model) = seed_profile(&state);
        let r = make_routine(&state, &model, "Watch", ConversationMode::Ongoing, true);
        let rid: i64 = r.id.parse().unwrap();
        let tid: i64 = r.triggers[0].id.parse().unwrap();
        state
            .store
            .write_blocking(move |db| {
                db.execute(
                    "UPDATE triggers SET kind = 'event', \
                         spec_json = '{\"pluginId\":\"github\",\"eventType\":\"issues.opened\"}', \
                         next_fire_at = NULL, cursor = 'before-pause', next_poll_at = 1 \
                     WHERE id = ?1",
                    [tid],
                )?;
                Ok(())
            })
            .unwrap();

        set_state(&state, rid, RoutineState::Paused).unwrap();
        set_state(&state, rid, RoutineState::Active).unwrap();
        let (cursor, next_poll_at, enabled): (Option<String>, Option<i64>, bool) = state
            .store
            .read_blocking(move |db| {
                Ok(db.query_row(
                    "SELECT cursor, next_poll_at, enabled FROM triggers WHERE id = ?1",
                    [tid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?)
            })
            .unwrap();
        assert_eq!(
            cursor, None,
            "a resumed trigger must not replay from its old cursor"
        );
        assert_eq!(next_poll_at, None);
        assert!(enabled);
    }

    #[tokio::test]
    async fn pause_and_archive_drop_pending_firings_and_delete_preserves_conversations() {
        let (_dir, state) = crate::state::test_state();
        let (profile_row, model) = seed_profile(&state);
        let r = make_routine(
            &state,
            &model,
            "Daily inbox",
            ConversationMode::Ongoing,
            false,
        );
        let rid: i64 = r.id.parse().unwrap();
        let tid: i64 = r.triggers[0].id.parse().unwrap();

        // Queue a pending firing and create an ongoing conversation.
        let conv_id = state
            .store
            .write_blocking(move |db| {
                assert!(record_firing_in(
                    db,
                    NewFiring {
                        routine_id: rid,
                        trigger_id: Some(tid),
                        event_id: None,
                        cause: FiringCause::Scheduled,
                        subject_id: None,
                        occurred_at: now_ms(),
                        note: None,
                    },
                    now_ms(),
                )?);
                let cid = create_target_conversation_in(
                    db,
                    rid,
                    ConversationMode::Ongoing,
                    None,
                    "Daily inbox",
                    profile_row,
                    "gpt-5",
                )?;
                assert_eq!(
                    find_target_conversation_in(db, rid, ConversationMode::Ongoing, None)?,
                    Some(cid)
                );
                Ok(cid)
            })
            .unwrap();

        // Pausing drops pending firings.
        let paused = set_state(&state, rid, RoutineState::Paused).unwrap();
        assert_eq!(paused.state, RoutineState::Paused);
        let pending: i64 = state
            .store
            .read_blocking(move |db| {
                Ok(db.query_row(
                    "SELECT COUNT(*) FROM firings WHERE routine_id = ?1 AND status = 'pending'",
                    [rid],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(pending, 0);

        // Run now works on paused, rejected on archived.
        assert!(record_run_now(&state, rid).is_ok());
        let archived = set_state(&state, rid, RoutineState::Archived).unwrap();
        assert_eq!(archived.state, RoutineState::Archived);
        assert!(record_run_now(&state, rid).is_err());

        // Deleting removes the routine but keeps its conversation with routine_id = NULL.
        delete_routine(&state, rid).unwrap();
        assert!(load_routine(&state, rid, false).unwrap().is_none());
        let conv_routine: Option<i64> = state
            .store
            .read_blocking(move |db| {
                Ok(db.query_row(
                    "SELECT routine_id FROM conversations WHERE id = ?1",
                    [conv_id],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(conv_routine, None);
    }

    #[tokio::test]
    async fn run_now_reports_a_full_queue() {
        let (_dir, state) = crate::state::test_state();
        let (_, model) = seed_profile(&state);
        let r = make_routine(&state, &model, "Busy", ConversationMode::Separate, true);
        let rid: i64 = r.id.parse().unwrap();
        for _ in 0..MAX_PENDING_FIRINGS {
            record_run_now(&state, rid).unwrap();
        }
        let error = record_run_now(&state, rid).unwrap_err();
        assert!(format!("{error:#}").contains("already has 100 runs waiting"));
    }

    #[tokio::test]
    async fn separate_mode_finds_conversations_only_by_subject() {
        let (_dir, state) = crate::state::test_state();
        let (profile_row, model) = seed_profile(&state);
        let r = make_routine(
            &state,
            &model,
            "PR reviews",
            ConversationMode::Separate,
            true,
        );
        let rid: i64 = r.id.parse().unwrap();

        state
            .store
            .write_blocking(move |db| {
                let separate = ConversationMode::Separate;
                let c42 = create_target_conversation_in(
                    db,
                    rid,
                    separate,
                    Some("github:org/repo#42"),
                    "PR #42",
                    profile_row,
                    "gpt-5",
                )?;
                create_target_conversation_in(
                    db,
                    rid,
                    separate,
                    None,
                    "PR reviews",
                    profile_row,
                    "gpt-5",
                )?;
                assert_eq!(
                    find_target_conversation_in(db, rid, separate, Some("github:org/repo#42"))?,
                    Some(c42)
                );
                assert_eq!(
                    find_target_conversation_in(db, rid, separate, Some("github:org/repo#43"))?,
                    None
                );
                assert_eq!(find_target_conversation_in(db, rid, separate, None)?, None);
                Ok(())
            })
            .unwrap();
    }
}
