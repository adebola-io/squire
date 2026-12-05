//! Event triggers: the catalog of event-capable plugins, subject validation
//! (§1.2), filter matching, global and per-trigger dedupe, push subscriptions,
//! one shared poll per `(plugin, event)`, gap notes, backoff, and plugin health
//! / auth recovery.
use super::{
    emit_routine_updated, store,
    store::NewFiring,
    types::{
        EventFilterRule, EventTriggerSpec, FilterOperator, FiringCause, RoutineState,
        TriggerErrorKind, DEFAULT_POLL_INTERVAL_SECONDS, MIN_POLL_INTERVAL_SECONDS,
    },
};
use crate::{
    conversations::StoreError,
    mcp_events::{
        self, EventDeliveryMode, EventFilterField, EventFilterKind, EventOccurrence,
        EventPollResponse, EventTypeDefinition,
    },
    mcp_runtime::is_authorization_required,
    plugins::{self, IndexedPlugin, IndexedRuntime},
    state::AppState,
    util::{format_choices, now_ms, rank_closest},
};
use anyhow::{bail, Context, Result};
use futures_util::future::join_all;
use rusqlite::params;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{broadcast::error::RecvError, watch};

const MAX_BACKLOG_PAGES: usize = 5;
const POLL_PAGE_LIMIT: usize = 50;
const MAX_BACKOFF_SECONDS: u64 = 3600;
const SWEEP_INTERVAL: Duration = Duration::from_secs(15);
const WASM_POLL_TIMEOUT: Duration = Duration::from_secs(20);
/// Bound on each MCP connect or (un)subscribe the sweep awaits, so one
/// unresponsive server cannot stall upkeep for every other plugin.
const MCP_SWEEP_CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// One filter operator as the trigger editor offers it.
#[derive(Clone, Debug, Serialize)]
pub struct OperatorView {
    pub value: FilterOperator,
    pub label: &'static str,
}

/// A filterable field of an event, with the operators it accepts.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilterFieldView {
    pub name: String,
    pub label: String,
    pub kind: EventFilterKind,
    pub options: Vec<String>,
    pub operators: Vec<OperatorView>,
    /// Whether the plugin can list values for this field.
    pub dynamic_values: bool,
    pub placeholder: Option<String>,
}

/// An event as the trigger editor and routine tools offer it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventOptionView {
    pub id: String,
    pub name: String,
    pub description: String,
    /// `None` when the event needs an always-on webhook receiver.
    pub delivery: Option<EventDeliveryMode>,
    pub min_poll_interval_seconds: u64,
    pub default_poll_interval_seconds: u64,
    /// Subject label declared by the plugin (e.g. "pull request"), or `None`.
    pub subject_label: Option<String>,
    pub filters: Vec<FilterFieldView>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSourceView {
    pub plugin_id: String,
    pub plugin_name: String,
    pub theme_color: String,
    pub enabled: bool,
    pub events: Vec<EventOptionView>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSourcesResponse {
    pub sources: Vec<EventSourceView>,
}

/// Validated, namespaced subject ready to store on `events` and `firings`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedSubject {
    /// Stored as `{plugin_id}:{subject.id}` so two plugins never collide.
    pub id: String,
    pub title: Option<String>,
}

/// Validates an occurrence in the one place every event producer goes through
/// (§1.2), and returns its namespaced subject:
/// - rejects an empty occurrence id, which would collide on the dedupe key;
/// - rejects a subject on an event type that does not declare a subject label;
/// - rejects an empty or whitespace-only `subject.id`;
/// - namespaces valid ids as `{plugin_id}:{subject.id}`.
fn validate_occurrence(
    plugin_id: &str,
    event_def: Option<&EventTypeDefinition>,
    occurrence: &EventOccurrence,
) -> Result<Option<ValidatedSubject>> {
    anyhow::ensure!(
        !occurrence.id.trim().is_empty(),
        "Event `{plugin_id}.{}` carried an occurrence without an id.",
        occurrence.event_type
    );
    let Some(subject) = &occurrence.subject else {
        return Ok(None);
    };
    let declares_subject = event_def
        .and_then(|def| def.subject.as_ref())
        .is_some_and(|s| !s.label.trim().is_empty());
    anyhow::ensure!(
        declares_subject,
        "Event `{plugin_id}.{}` carried a subject, but its event type does not declare a subject label.",
        occurrence.event_type
    );
    let raw_id = subject.id.trim();
    anyhow::ensure!(
        !raw_id.is_empty(),
        "Event `{plugin_id}.{}` carried an empty or whitespace subject.id.",
        occurrence.event_type
    );
    let title = subject
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Ok(Some(ValidatedSubject {
        id: format!("{plugin_id}:{raw_id}"),
        title,
    }))
}

/// How an event reaches Squire, from what its definition currently offers:
/// push when the plugin is an MCP server that pushes it, otherwise polling.
pub(crate) fn delivery_for(
    plugin: &IndexedPlugin,
    event: &EventTypeDefinition,
) -> Option<EventDeliveryMode> {
    mcp_events::delivery_for_runtime(matches!(plugin.runtime, IndexedRuntime::Mcp(_)), event)
}

/// The polling cadence floor of an event.
pub(crate) fn min_poll_interval(event: &EventTypeDefinition) -> u64 {
    event
        .min_poll_interval_seconds
        .unwrap_or(0)
        .max(MIN_POLL_INTERVAL_SECONDS)
}

/// The polling cadence of an event whose trigger names none.
pub(crate) fn default_poll_interval(event: &EventTypeDefinition) -> u64 {
    event
        .default_poll_interval_seconds
        .unwrap_or(DEFAULT_POLL_INTERVAL_SECONDS)
        .max(min_poll_interval(event))
}

/// The operators a filter field accepts: the plugin's list, or the ones its kind supports.
pub(crate) fn field_operators(field: &EventFilterField) -> Vec<FilterOperator> {
    if !field.operators.is_empty() {
        return field.operators.clone();
    }
    use FilterOperator::*;
    match field.kind {
        EventFilterKind::Enum => vec![IsAnyOf, IsNoneOf],
        EventFilterKind::Glob => vec![Is, Matches, IsNot],
        EventFilterKind::Boolean => vec![Is],
        EventFilterKind::Text | EventFilterKind::Date => vec![Is, Contains, IsNot],
    }
}

fn event_option_view(plugin: &IndexedPlugin, event: &EventTypeDefinition) -> EventOptionView {
    EventOptionView {
        id: event.id.clone(),
        name: event.name.clone(),
        description: event.description.clone(),
        delivery: delivery_for(plugin, event),
        min_poll_interval_seconds: min_poll_interval(event),
        default_poll_interval_seconds: default_poll_interval(event),
        subject_label: event
            .subject
            .as_ref()
            .map(|s| s.label.trim().to_owned())
            .filter(|s| !s.is_empty()),
        filters: event
            .filters
            .iter()
            .map(|field| FilterFieldView {
                name: field.name.clone(),
                label: field.label.clone(),
                kind: field.kind,
                options: field.options.clone(),
                operators: field_operators(field)
                    .into_iter()
                    .map(|value| OperatorView {
                        value,
                        label: value.label(),
                    })
                    .collect(),
                dynamic_values: field.value_source.is_some() || field.kind == EventFilterKind::Enum,
                placeholder: field.placeholder.clone(),
            })
            .collect(),
    }
}

/// How long one MCP server may take to advertise its events.
const EVENT_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the event list waits on undiscovered MCP servers before answering
/// with what the index already knows. Discovery carries on in the background,
/// so a slow or unreachable server's events appear the next time the list
/// loads instead of holding every load to its timeout.
const EVENT_LIST_DISCOVERY_WAIT: Duration = Duration::from_millis(1500);

/// MCP plugins with a background event discovery in flight, so repeated list
/// loads do not stack connections to the same slow server.
static DISCOVERING: std::sync::LazyLock<Mutex<HashSet<String>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashSet::new()));

/// The event-capable installed plugins, from the plugin index. An MCP plugin
/// whose events were never discovered is connected to discover them; the list
/// waits for that only briefly (see `EVENT_LIST_DISCOVERY_WAIT`).
pub async fn list_event_sources(state: &AppState) -> Result<EventSourcesResponse> {
    let catalog = plugins::catalog(state)?;
    let undiscovered: Vec<_> = catalog
        .index
        .plugins
        .iter()
        .filter(|plugin| plugin.enabled)
        .filter_map(|plugin| match &plugin.runtime {
            IndexedRuntime::Mcp(mcp)
                if plugin
                    .events
                    .as_deref()
                    .is_none_or(|events| mcp.offers_only_polled(events)) =>
            {
                Some((plugin.id.clone(), mcp.mcp.clone()))
            }
            _ => None,
        })
        .collect();
    let discoveries: Vec<_> = undiscovered
        .into_iter()
        .filter(|(id, _)| DISCOVERING.lock().unwrap().insert(id.clone()))
        .map(|(id, config)| {
            let state = state.clone();
            tokio::spawn(async move {
                let outcome = tokio::time::timeout(
                    EVENT_DISCOVERY_TIMEOUT,
                    plugins::connected_mcp_params(&state, &id, &config),
                )
                .await;
                DISCOVERING.lock().unwrap().remove(&id);
                match outcome {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => {
                        tracing::warn!(plugin = %id, "MCP event discovery failed: {error:#}");
                    }
                    Err(_) => {
                        tracing::warn!(
                            plugin = %id,
                            "MCP event discovery timed out after {}s",
                            EVENT_DISCOVERY_TIMEOUT.as_secs()
                        );
                    }
                }
            })
        })
        .collect();
    // Answer once every discovery settles or the wait runs out, whichever is first.
    let _ = tokio::time::timeout(EVENT_LIST_DISCOVERY_WAIT, join_all(discoveries)).await;

    let mut sources: Vec<EventSourceView> = plugins::catalog(state)?
        .index
        .plugins
        .iter()
        .filter_map(|plugin| {
            let events = plugin.events.as_ref().filter(|events| !events.is_empty())?;
            Some(EventSourceView {
                plugin_id: plugin.id.clone(),
                plugin_name: plugin.name.clone(),
                theme_color: plugin.theme_color.clone(),
                enabled: plugin.enabled,
                events: events
                    .iter()
                    .map(|event| event_option_view(plugin, event))
                    .collect(),
            })
        })
        .collect();
    sources.sort_by(|a, b| {
        b.enabled.cmp(&a.enabled).then_with(|| {
            a.plugin_name
                .to_lowercase()
                .cmp(&b.plugin_name.to_lowercase())
        })
    });
    Ok(EventSourcesResponse { sources })
}

/// Dynamic options for one filter field of an MCP server's event.
pub async fn list_filter_values(
    state: &AppState,
    plugin_id: &str,
    event_type: &str,
    field: &str,
) -> Result<Vec<String>> {
    let catalog = plugins::catalog(state)?;
    let plugin = catalog
        .index
        .plugins
        .iter()
        .find(|p| p.id == plugin_id)
        .ok_or(StoreError::NotFound)?;
    anyhow::ensure!(plugin.enabled, "{} is disabled.", plugin.name);
    let IndexedRuntime::Mcp(mcp) = &plugin.runtime else {
        return Ok(Vec::new());
    };
    if mcp.polls(event_type) {
        return Ok(Vec::new());
    }
    let params = plugins::connected_mcp_params(state, plugin_id, &mcp.mcp).await?;
    mcp_events::list_filter_values(&state.mcp_runtime, &params, event_type, field).await
}

/// Checks an event trigger against its plugin's current event definition and
/// fills in canonical plugin, event, and filter display names from the catalog.
/// This is the one validator for both the agent tools and the Routines page.
pub fn validate_event_trigger(state: &AppState, spec: &mut EventTriggerSpec) -> Result<()> {
    let catalog = plugins::catalog(state)?;
    let event_plugins: Vec<&IndexedPlugin> = catalog
        .index
        .plugins
        .iter()
        .filter(|p| p.events.as_ref().is_some_and(|events| !events.is_empty()))
        .collect();
    let Some(plugin) = catalog
        .index
        .plugins
        .iter()
        .find(|p| p.id == spec.plugin_id)
    else {
        let ranked = rank_closest(&spec.plugin_id, event_plugins.iter().map(|p| p.id.as_str()));
        bail!(
            "Unknown plugin `{}`. Installed event-capable plugins (closest first): {}. Call `list_routine_events` to inspect them.",
            spec.plugin_id,
            format_choices(&ranked),
        );
    };
    let offered = plugin.events.as_deref().unwrap_or(&[]);
    let Some(event) = offered.iter().find(|e| e.id == spec.event_type) else {
        let ranked = rank_closest(&spec.event_type, offered.iter().map(|e| e.id.as_str()));
        bail!(
            "{} does not offer event type `{}`. Valid event types for `{}` (closest first): {}.",
            plugin.name,
            spec.event_type,
            plugin.id,
            format_choices(&ranked),
        );
    };
    anyhow::ensure!(
        delivery_for(plugin, event).is_some(),
        "Event `{}` on {} is not supported by Squire (webhook-only).",
        event.id,
        plugin.name
    );
    if let Some(secs) = spec.poll_interval_seconds {
        let min = min_poll_interval(event);
        anyhow::ensure!(
            secs >= min,
            "`pollIntervalSeconds` ({secs}) is below the minimum for `{}` ({min}). Use at least {min}.",
            event.id
        );
    }
    spec.plugin_name = plugin.name.clone();
    spec.event_name = event.name.clone();
    for rule in &mut spec.filters {
        let Some(field) = event.filters.iter().find(|f| f.name == rule.field) else {
            let ranked = rank_closest(&rule.field, event.filters.iter().map(|f| f.name.as_str()));
            bail!(
                "Unknown filter field `{}` for `{}.{}`. Valid filter fields (closest first): {}.",
                rule.field,
                plugin.id,
                event.id,
                format_choices(&ranked),
            );
        };
        let valid_ops = field_operators(field);
        if !valid_ops.contains(&rule.operator) {
            let ranked = rank_closest(rule.operator.as_str(), valid_ops.iter().map(|o| o.as_str()));
            bail!(
                "Filter field `{}` does not support operator `{}`. Valid operators (closest first): {}.",
                field.name,
                rule.operator.as_str(),
                format_choices(&ranked),
            );
        }
        anyhow::ensure!(
            !rule.values.is_empty(),
            "Filter `{}` needs at least one value.",
            field.name
        );
        if !field.options.is_empty() {
            for value in &rule.values {
                if !field
                    .options
                    .iter()
                    .any(|option| option.eq_ignore_ascii_case(value))
                {
                    let ranked = rank_closest(value, field.options.iter().map(String::as_str));
                    bail!(
                        "Invalid value `{value}` for filter `{}`. Allowed values (closest first): {}.",
                        field.name,
                        format_choices(&ranked),
                    );
                }
            }
        }
        rule.label = field.label.clone();
    }
    Ok(())
}

/// Whether an occurrence's `data` satisfies every filter rule.
pub(crate) fn matches_filters(data: &Value, filters: &[EventFilterRule]) -> bool {
    filters.iter().all(|rule| {
        let actual = field_strings(data, &rule.field);
        let any = |test: &dyn Fn(&str, &str) -> bool| {
            actual
                .iter()
                .any(|a| rule.values.iter().any(|wanted| test(wanted, a)))
        };
        let equals = |wanted: &str, actual: &str| wanted.eq_ignore_ascii_case(actual);
        match rule.operator {
            FilterOperator::Is | FilterOperator::IsAnyOf => any(&equals),
            FilterOperator::IsNot | FilterOperator::IsNoneOf => !any(&equals),
            FilterOperator::Matches => any(&glob_match_ci),
            FilterOperator::Contains => {
                any(&|wanted, actual| actual.to_lowercase().contains(&wanted.to_lowercase()))
            }
        }
    })
}

fn field_strings(data: &Value, path: &str) -> Vec<String> {
    let Some(value) = path
        .split('.')
        .try_fold(data, |current, key| current.get(key))
    else {
        return Vec::new();
    };
    fn strings(value: &Value) -> Vec<String> {
        match value {
            Value::Null => Vec::new(),
            Value::String(s) => vec![s.clone()],
            Value::Array(items) => items.iter().flat_map(strings).collect(),
            other => vec![other.to_string()],
        }
    }
    strings(value)
}

/// Case-insensitive glob: `*` matches any run of characters, `?` one.
fn glob_match_ci(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut backtrack: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            pi += 1;
            backtrack = Some((pi, ti));
        } else if let Some((star_p, star_t)) = backtrack {
            pi = star_p;
            ti = star_t + 1;
            backtrack = Some((star_p, star_t + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

#[derive(Clone, Debug)]
struct EventTriggerRow {
    trigger_id: i64,
    routine_id: i64,
    routine_state: RoutineState,
    spec: EventTriggerSpec,
    cursor: Option<String>,
    next_poll_at: Option<i64>,
    error_kind: Option<TriggerErrorKind>,
    last_error: Option<String>,
    consecutive_failures: i64,
}

fn load_event_triggers(state: &AppState) -> Result<Vec<EventTriggerRow>> {
    state.store.read_blocking(|db| {
        let mut stmt = db.prepare(
            "SELECT t.id, t.routine_id, r.state, t.spec_json, t.cursor, \
                    t.next_poll_at, t.error_kind, t.consecutive_failures, t.last_error \
             FROM triggers t \
             JOIN routines r ON r.id = t.routine_id \
             WHERE t.kind = 'event' AND t.enabled = 1 \
             ORDER BY t.id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let state_raw: String = r.get(2)?;
            let spec_json: String = r.get(3)?;
            let error_kind = r
                .get::<_, Option<String>>(6)?
                .map(|raw| {
                    TriggerErrorKind::parse(&raw)
                        .with_context(|| format!("corrupt error kind `{raw}`"))
                })
                .transpose()?;
            out.push(EventTriggerRow {
                trigger_id: r.get(0)?,
                routine_id: r.get(1)?,
                routine_state: RoutineState::parse(&state_raw)
                    .with_context(|| format!("corrupt routine state `{state_raw}`"))?,
                spec: serde_json::from_str(&spec_json).context("corrupt event trigger spec")?,
                cursor: r.get(4)?,
                next_poll_at: r.get(5)?,
                error_kind,
                last_error: r.get(8)?,
                consecutive_failures: r.get(7)?,
            });
        }
        Ok(out)
    })
}

fn trigger_ids(triggers: &[&EventTriggerRow]) -> String {
    triggers
        .iter()
        .map(|t| t.trigger_id.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// Stores `error` (or clears it) on the `triggers` whose error differs. A
/// trigger stays armed through every error, so the sweep keeps checking it
/// and the next delivery that works clears the error.
fn set_trigger_errors(
    state: &AppState,
    triggers: &[&EventTriggerRow],
    error: Option<(TriggerErrorKind, &str)>,
) -> Result<()> {
    let new_kind = error.map(|(kind, _)| kind);
    let new_message = error.map(|(_, message)| message);
    let stale: Vec<&EventTriggerRow> = triggers
        .iter()
        .copied()
        .filter(|t| t.error_kind != new_kind || t.last_error.as_deref() != new_message)
        .collect();
    if stale.is_empty() {
        return Ok(());
    }
    let ids = trigger_ids(&stale);
    let kind = new_kind.map(TriggerErrorKind::as_str);
    let message = new_message.map(str::to_owned);
    let changed_routines: Vec<i64> = {
        let mut seen = HashSet::new();
        stale
            .iter()
            .filter_map(|t| seen.insert(t.routine_id).then_some(t.routine_id))
            .collect()
    };
    let notify_routines = changed_routines.clone();
    state.store.write_blocking(move |db| {
        db.execute(
            &format!("UPDATE triggers SET error_kind = ?1, last_error = ?2 WHERE id IN ({ids})"),
            params![kind, message],
        )?;
        for routine_id in changed_routines {
            store::bump_rev(db, routine_id, None)?;
        }
        Ok(())
    })?;
    for routine_id in notify_routines {
        emit_routine_updated(state, routine_id);
    }
    Ok(())
}

/// Persists one poll page (or one push) in one transaction: validates
/// occurrences against `event_def`, stores deduped rows in `events`, queues
/// firings, and advances cursors atomically. A gap note rides on each
/// trigger's first queued firing of the page; with no firing there is nothing
/// to run, so it is dropped. Returns whether any `pending` firing was queued.
fn record_page(
    state: &AppState,
    plugin_id: &str,
    event_def: Option<&EventTypeDefinition>,
    recipients: &[&EventTriggerRow],
    cursor_holders: &[&EventTriggerRow],
    occurrences: &[EventOccurrence],
    gap_note: Option<String>,
    cursor: Option<&str>,
) -> Result<bool> {
    let now = now_ms();
    let plugin_id = plugin_id.to_owned();

    // Validate occurrences before writing anything; invalid ones are rejected (§1.2).
    let mut validated: Vec<(EventOccurrence, Option<ValidatedSubject>)> =
        Vec::with_capacity(occurrences.len());
    for occ in occurrences {
        match validate_occurrence(&plugin_id, event_def, occ) {
            Ok(subject) => validated.push((occ.clone(), subject)),
            Err(error) => {
                tracing::warn!(
                    plugin = %plugin_id,
                    event = %occ.event_type,
                    id = %occ.id,
                    "Rejected invalid event occurrence: {error:#}"
                );
            }
        }
    }

    let matches: Vec<(i64, i64, EventOccurrence, Option<ValidatedSubject>)> = validated
        .iter()
        .flat_map(|(occ, subject)| {
            recipients
                .iter()
                .filter(|t| {
                    t.spec.event_type == occ.event_type
                        && matches_filters(&occ.data, &t.spec.filters)
                })
                .map(move |t| (t.routine_id, t.trigger_id, occ.clone(), subject.clone()))
        })
        .collect();

    let ids = trigger_ids(cursor_holders);
    let cursor = cursor.map(str::to_owned);

    state.store.write_blocking(move |db| {
        let mut queued = false;
        let mut noted: HashSet<i64> = HashSet::new();
        for (routine_id, trigger_id, occ, subject) in &matches {
            let occurred_at = occ.occurred_at.map_or(now, |at| at.timestamp_millis());
            let dedupe_key = format!("{plugin_id}:{}:{}", occ.event_type, occ.id);
            let subject_id = subject.as_ref().map(|s| s.id.as_str());
            let subject_title = subject.as_ref().and_then(|s| s.title.as_deref());
            db.execute(
                "INSERT INTO events(type, type_version, source, dedupe_key, occurred_at, \
                                    received_at, payload_json, subject_id, subject_title) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
                 ON CONFLICT(dedupe_key) DO NOTHING",
                params![
                    occ.event_type,
                    occ.type_version,
                    plugin_id,
                    dedupe_key,
                    occurred_at,
                    now,
                    serde_json::to_string(&occ.data)?,
                    subject_id,
                    subject_title,
                ],
            )?;
            let event_id: i64 = db.query_row(
                "SELECT id FROM events WHERE dedupe_key = ?1",
                [&dedupe_key],
                |r| r.get(0),
            )?;
            let note = gap_note.clone().filter(|_| !noted.contains(trigger_id));
            if store::record_firing_in(
                db,
                NewFiring {
                    routine_id: *routine_id,
                    trigger_id: Some(*trigger_id),
                    event_id: Some(event_id),
                    cause: FiringCause::Event,
                    subject_id: subject_id.map(str::to_owned),
                    occurred_at,
                    note,
                },
                now,
            )? {
                queued = true;
                noted.insert(*trigger_id);
                db.execute(
                    "UPDATE triggers SET last_fired_at = ?2, fired_count = fired_count + 1 WHERE id = ?1",
                    params![trigger_id, now],
                )?;
            }
        }
        if let Some(cursor) = cursor.as_ref().filter(|_| !ids.is_empty()) {
            db.execute(
                &format!("UPDATE triggers SET cursor = ?1 WHERE id IN ({ids})"),
                [cursor],
            )?;
        }
        Ok(queued)
    })
}

/// Starts the background event runtime:
/// - a push receiver task, so slow polls never stall push delivery;
/// - a sweep task that maintains push subscriptions and spawns one shared
///   poll task per due `(plugin_id, event_type)` group.
pub fn start(state: AppState, mut shutdown: watch::Receiver<bool>) {
    let push_state = state.clone();
    let mut push_shutdown = shutdown.clone();
    tokio::spawn(async move {
        let mut pushes = push_state.mcp_runtime.subscribe_event_pushes();
        loop {
            tokio::select! {
                _ = push_shutdown.changed() => {
                    if *push_shutdown.borrow() {
                        break;
                    }
                }
                recv = pushes.recv() => match recv {
                    Ok(push) => {
                        if let Err(error) = handle_mcp_push(&push_state, &push.plugin_id, push.params) {
                            tracing::warn!(plugin = %push.plugin_id, "Could not record pushed event: {error:#}");
                        }
                    }
                    Err(RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, "MCP event push receiver lagged; skipped notifications");
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        }
    });

    tokio::spawn(async move {
        let mut active_subs: HashMap<(String, String), Option<String>> = HashMap::new();
        let in_flight_polls: Arc<Mutex<HashSet<(String, String)>>> = Arc::default();
        let mut desktop_rx = state.desktop_events.subscribe();
        let mut tick = tokio::time::interval(SWEEP_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        while !*shutdown.borrow() {
            let sweep = tokio::select! {
                _ = shutdown.changed() => false,
                _ = tick.tick() => true,
                event = desktop_rx.recv() => match event {
                    Ok(message) => on_desktop_event(&state, &message),
                    Err(RecvError::Lagged(_)) => true,
                    Err(RecvError::Closed) => break,
                },
            };
            if sweep {
                if let Err(error) =
                    sweep_event_triggers(&state, &mut active_subs, &in_flight_polls).await
                {
                    tracing::warn!("Event trigger sweep failed: {error:#}");
                }
            }
        }

        let plugins_to_release: HashSet<String> =
            active_subs.into_keys().map(|(pid, _)| pid).collect();
        for pid in plugins_to_release {
            state.mcp_runtime.set_keep_alive(&pid, false);
        }
    });
}

/// Plugin changes trigger a sweep; a sign-in also re-polls the plugin's
/// signed-out triggers. Every desktop event passes through here, streaming
/// deltas included, so only the `type` field is read before matching.
fn on_desktop_event(state: &AppState, message: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct Head<'a> {
        #[serde(rename = "type", borrow)]
        kind: &'a str,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ConnectionUpdated {
        state: String,
        plugin_id: String,
    }
    let Ok(head) = serde_json::from_str::<Head>(message) else {
        return false;
    };
    match head.kind {
        "plugins.changed" => true,
        "plugin.connection.updated" => {
            match serde_json::from_str::<ConnectionUpdated>(message) {
                Ok(update) if update.state == "connected" => {
                    if let Err(error) = poll_signed_in_triggers_now(state, &update.plugin_id) {
                        tracing::warn!(
                            plugin = %update.plugin_id,
                            "Could not re-poll after sign-in: {error:#}"
                        );
                    }
                }
                _ => {}
            }
            true
        }
        _ => false,
    }
}

fn poll_signed_in_triggers_now(state: &AppState, plugin_id: &str) -> Result<()> {
    let plugin_id = plugin_id.to_owned();
    state.store.write_blocking(move |db| {
        db.execute(
            "UPDATE triggers SET next_poll_at = NULL \
             WHERE kind = 'event' AND error_kind = 'auth_required' \
               AND json_extract(spec_json, '$.pluginId') = ?1",
            [plugin_id],
        )?;
        Ok(())
    })
}

fn find_event_def<'a>(
    catalog: &'a plugins::PluginCatalog,
    plugin_id: &str,
    event_type: &str,
) -> Option<&'a EventTypeDefinition> {
    catalog
        .index
        .plugins
        .iter()
        .find(|p| p.id == plugin_id)
        .and_then(|p| p.events.as_deref())
        .and_then(|events| events.iter().find(|e| e.id == event_type))
}

fn handle_mcp_push(state: &AppState, plugin_id: &str, params: Value) -> Result<()> {
    let occurrence = mcp_events::parse_pushed_occurrence(params)?;
    let catalog = plugins::catalog(state)?;
    let event_def = find_event_def(&catalog, plugin_id, &occurrence.event_type);
    let triggers = load_event_triggers(state)?;
    let watching: Vec<&EventTriggerRow> = triggers
        .iter()
        .filter(|t| t.spec.plugin_id == plugin_id && t.spec.event_type == occurrence.event_type)
        .collect();
    if watching.is_empty() {
        return Ok(());
    }
    if record_page(
        state,
        plugin_id,
        event_def,
        &watching,
        &[],
        &[occurrence],
        None,
        None,
    )? {
        state.routines.nudge();
    }
    Ok(())
}

async fn sweep_event_triggers(
    state: &AppState,
    active_subs: &mut HashMap<(String, String), Option<String>>,
    in_flight_polls: &Arc<Mutex<HashSet<(String, String)>>>,
) -> Result<()> {
    let triggers = load_event_triggers(state)?;
    let catalog = plugins::catalog(state)?;
    let now = now_ms();
    let mut wanted_push_keys: HashSet<(String, String)> = HashSet::new();
    let mut poll_groups: HashMap<(String, String), Vec<EventTriggerRow>> = HashMap::new();
    let mut discovering: HashSet<String> = HashSet::new();

    for trig in triggers {
        // Paused and archived routines don't initiate polls or keep push connections alive.
        if trig.routine_state != RoutineState::Active {
            continue;
        }
        let Some(plugin) = catalog
            .index
            .plugins
            .iter()
            .find(|p| p.id == trig.spec.plugin_id)
        else {
            let message = format!("{} was removed.", trig.spec.plugin_name);
            set_trigger_errors(
                state,
                &[&trig],
                Some((TriggerErrorKind::PluginRemoved, &message)),
            )?;
            continue;
        };
        if !plugin.enabled {
            let message = format!("{} is disabled. Enable it to resume.", plugin.name);
            set_trigger_errors(
                state,
                &[&trig],
                Some((TriggerErrorKind::PluginDisabled, &message)),
            )?;
            continue;
        }
        if trig.error_kind == Some(TriggerErrorKind::PluginDisabled) {
            set_trigger_errors(state, &[&trig], None)?;
        }
        if let (IndexedRuntime::Mcp(mcp), None) = (&plugin.runtime, &plugin.events) {
            if discovering.insert(plugin.id.clone()) {
                let discovered = tokio::time::timeout(
                    MCP_SWEEP_CALL_TIMEOUT,
                    plugins::connected_mcp_params(state, &plugin.id, &mcp.mcp),
                )
                .await;
                match discovered {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => {
                        tracing::warn!(plugin = %plugin.id, "MCP event discovery failed: {error:#}");
                    }
                    Err(_) => tracing::warn!(plugin = %plugin.id, "MCP event discovery timed out"),
                }
            }
            continue;
        }
        let delivery = plugin
            .events
            .iter()
            .flatten()
            .find(|e| e.id == trig.spec.event_type)
            .and_then(|event| delivery_for(plugin, event));
        match delivery {
            Some(EventDeliveryMode::Push) => {
                let key = (plugin.id.clone(), trig.spec.event_type.clone());
                wanted_push_keys.insert(key.clone());
                state.mcp_runtime.set_keep_alive(&plugin.id, true);
                if active_subs.contains_key(&key) && state.mcp_runtime.is_connected(&plugin.id) {
                    continue;
                }
                let IndexedRuntime::Mcp(mcp) = &plugin.runtime else {
                    unreachable!("only MCP plugins push");
                };
                let subscribed = tokio::time::timeout(MCP_SWEEP_CALL_TIMEOUT, async {
                    let params = plugins::connected_mcp_params(state, &plugin.id, &mcp.mcp).await?;
                    mcp_events::subscribe_events(&state.mcp_runtime, &params, &trig.spec.event_type)
                        .await
                })
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("timed out")));
                match subscribed {
                    Ok(subscription) => {
                        active_subs.insert(key, subscription);
                        set_trigger_errors(state, &[&trig], None)?;
                    }
                    Err(error) if is_authorization_required(&error) => {
                        let message = format!("Sign in to {} to resume this trigger.", plugin.name);
                        set_trigger_errors(
                            state,
                            &[&trig],
                            Some((TriggerErrorKind::AuthRequired, &message)),
                        )?;
                    }
                    Err(error) => {
                        tracing::warn!(plugin = %plugin.id, event = %trig.spec.event_type, "MCP event subscribe failed: {error:#}");
                    }
                }
            }
            Some(EventDeliveryMode::Poll) => {
                let key = (plugin.id.clone(), trig.spec.event_type.clone());
                poll_groups.entry(key).or_default().push(trig);
            }
            Some(EventDeliveryMode::Webhook) | None => {
                let message = format!(
                    "{} no longer offers “{}” to Squire.",
                    plugin.name, trig.spec.event_name
                );
                set_trigger_errors(
                    state,
                    &[&trig],
                    Some((TriggerErrorKind::PluginRemoved, &message)),
                )?;
            }
        }
    }

    for (key, group) in poll_groups {
        let due = group
            .iter()
            .any(|t| t.next_poll_at.is_none_or(|next| now >= next));
        if !due || !in_flight_polls.lock().unwrap().insert(key.clone()) {
            continue;
        }
        let plugin = catalog
            .index
            .plugins
            .iter()
            .find(|p| p.id == key.0)
            .cloned()
            .expect("grouped triggers have a plugin");
        let poll_state = state.clone();
        let in_flight = in_flight_polls.clone();
        tokio::spawn(async move {
            if let Err(error) = run_shared_poll_group(&poll_state, &plugin, &key.1, &group).await {
                tracing::warn!(plugin = %plugin.id, event = %key.1, "Shared event poll failed: {error:#}");
            }
            in_flight.lock().unwrap().remove(&key);
        });
    }

    let stale: Vec<(String, String)> = active_subs
        .keys()
        .filter(|k| !wanted_push_keys.contains(*k))
        .cloned()
        .collect();
    for key in stale {
        let subscription = active_subs.remove(&key).flatten();
        let plugin = catalog.index.plugins.iter().find(|p| p.id == key.0);
        if let (Some(subscription), Some(IndexedRuntime::Mcp(mcp))) =
            (subscription, plugin.map(|p| &p.runtime))
        {
            if state.mcp_runtime.is_connected(&key.0) {
                let unsubscribed = tokio::time::timeout(MCP_SWEEP_CALL_TIMEOUT, async {
                    let params = plugins::connected_mcp_params(state, &key.0, &mcp.mcp).await?;
                    mcp_events::unsubscribe_events(&state.mcp_runtime, &params, &subscription).await
                })
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("timed out")));
                if let Err(error) = unsubscribed {
                    tracing::warn!(plugin = %key.0, "MCP event unsubscribe failed: {error:#}");
                }
            }
        }
        if !wanted_push_keys.iter().any(|(pid, _)| *pid == key.0) {
            state.mcp_runtime.set_keep_alive(&key.0, false);
        }
    }
    Ok(())
}

enum PollError {
    AuthRequired,
    Failed(String),
}

async fn poll_page(
    state: &AppState,
    plugin: &IndexedPlugin,
    event: &EventTypeDefinition,
    cursor: Option<&str>,
) -> std::result::Result<EventPollResponse, PollError> {
    let failed = |error: anyhow::Error| {
        if is_authorization_required(&error) {
            PollError::AuthRequired
        } else {
            PollError::Failed(format!("{error:#}"))
        }
    };
    match &plugin.runtime {
        IndexedRuntime::Mcp(mcp) if mcp.polls(&event.id) => plugins::poll_mcp_polled_event(
            state,
            &plugin.id,
            &event.id,
            cursor,
            POLL_PAGE_LIMIT,
            std::time::Instant::now() + WASM_POLL_TIMEOUT,
            state.shutdown.child_token(),
        )
        .await
        .map_err(failed),
        IndexedRuntime::Mcp(mcp) => {
            let params = plugins::connected_mcp_params(state, &plugin.id, &mcp.mcp)
                .await
                .map_err(failed)?;
            mcp_events::poll_events(
                &state.mcp_runtime,
                &params,
                &event.id,
                cursor,
                POLL_PAGE_LIMIT,
            )
            .await
            .map_err(failed)
        }
        IndexedRuntime::Wasm => {
            let mut args = json!({ "eventType": event.id, "limit": POLL_PAGE_LIMIT });
            if let Some(cursor) = cursor {
                args["cursor"] = cursor.into();
            }
            let result = plugins::invoke_internal_wasm_action(
                state,
                &plugin.id,
                plugins::EVENT_POLL_HOOK,
                args,
                std::time::Instant::now() + WASM_POLL_TIMEOUT,
                state.shutdown.child_token(),
                plugins::InternalWasmKind::EventPoll,
            )
            .await
            .map_err(failed)?;
            wasm_poll_page(result)
        }
    }
}

fn wasm_poll_page(mut result: Value) -> std::result::Result<EventPollResponse, PollError> {
    let page = result
        .get_mut("structuredContent")
        .map(Value::take)
        .ok_or_else(|| PollError::Failed("WASM poll returned no structuredContent".into()))?;
    serde_json::from_value(page)
        .map_err(|e| PollError::Failed(format!("Invalid WASM poll response: {e}")))
}

fn set_poll_schedule(
    state: &AppState,
    triggers: &[&EventTriggerRow],
    next_poll_at: i64,
    failures: i64,
) -> Result<()> {
    let ids = trigger_ids(triggers);
    if ids.is_empty() {
        return Ok(());
    }
    state.store.write_blocking(move |db| {
        db.execute(
            &format!("UPDATE triggers SET next_poll_at = ?1, consecutive_failures = ?2 WHERE id IN ({ids})"),
            params![next_poll_at, failures],
        )?;
        Ok(())
    })
}

async fn run_shared_poll_group(
    state: &AppState,
    plugin: &IndexedPlugin,
    event_type: &str,
    group: &[EventTriggerRow],
) -> Result<()> {
    let group: Vec<&EventTriggerRow> = group.iter().collect();
    let Some(event) = plugin.events.iter().flatten().find(|e| e.id == event_type) else {
        bail!("{} no longer offers `{event_type}`", plugin.name);
    };
    let interval = group
        .iter()
        .filter_map(|t| t.spec.poll_interval_seconds)
        .min()
        .unwrap_or_else(|| default_poll_interval(event))
        .max(min_poll_interval(event));
    let mut cursor = group.iter().find_map(|t| t.cursor.clone());
    let initial = cursor.is_none();
    let catching_up: Vec<&EventTriggerRow> = group
        .iter()
        .copied()
        .filter(|t| t.cursor.is_some())
        .collect();
    let mut queued = false;
    let mut server_hint_ms: Option<u64> = None;

    for _ in 0..MAX_BACKLOG_PAGES {
        let page = match poll_page(state, plugin, event, cursor.as_deref()).await {
            Ok(page) => page,
            Err(error) => {
                let failures = group
                    .iter()
                    .map(|t| t.consecutive_failures)
                    .max()
                    .unwrap_or(0)
                    + 1;
                let (kind, message, wait) = match error {
                    PollError::AuthRequired => (
                        TriggerErrorKind::AuthRequired,
                        format!("Sign in to {} to resume this trigger.", plugin.name),
                        interval,
                    ),
                    PollError::Failed(message) => {
                        let backoff = interval
                            .saturating_mul(1 << failures.min(6))
                            .min(MAX_BACKOFF_SECONDS);
                        (TriggerErrorKind::Transient, message, backoff)
                    }
                };
                set_poll_schedule(state, &group, now_ms() + wait as i64 * 1000, failures)?;
                return set_trigger_errors(state, &group, Some((kind, &message)));
            }
        };
        server_hint_ms = page.next_poll_ms.or(server_hint_ms);
        cursor = page.cursor.clone().or(cursor);
        let gap_note = (!initial && (page.cursor_expired || page.truncated)).then(|| {
            let what = if page.cursor_expired {
                "cursor expired"
            } else {
                "backlog was truncated"
            };
            format!(
                "The event {what} for {} ({event_type}); some occurrences may have been missed.",
                plugin.name
            )
        });
        let occurrences = if initial { &[][..] } else { &page.events[..] };
        queued |= record_page(
            state,
            &plugin.id,
            Some(event),
            &catching_up,
            &group,
            occurrences,
            gap_note,
            cursor.as_deref(),
        )?;
        if initial || !page.has_more {
            break;
        }
    }

    let delay_ms = server_hint_ms
        .unwrap_or(interval * 1000)
        .max(min_poll_interval(event) * 1000);
    set_poll_schedule(state, &group, now_ms() + delay_ms as i64, 0)?;
    set_trigger_errors(state, &group, None)?;
    if queued {
        state.routines.nudge();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_events::{EventSubject, EventSubjectSchema};

    fn def_with_subject(label: Option<&str>) -> EventTypeDefinition {
        EventTypeDefinition {
            id: "pull_request.review_requested".into(),
            name: "PR review requested".into(),
            description: String::new(),
            type_version: 1,
            delivery: vec![EventDeliveryMode::Poll],
            default_poll_interval_seconds: None,
            min_poll_interval_seconds: None,
            subject: label.map(|l| EventSubjectSchema { label: l.into() }),
            filters: Vec::new(),
        }
    }

    fn occ(subject: Option<EventSubject>) -> EventOccurrence {
        EventOccurrence {
            id: "evt_1".into(),
            event_type: "pull_request.review_requested".into(),
            type_version: 1,
            occurred_at: None,
            subject,
            data: json!({}),
        }
    }

    #[test]
    fn subject_validation_enforces_label_non_empty_id_and_namespacing() {
        let with_label = def_with_subject(Some("pull request"));
        let without_label = def_with_subject(None);

        // Valid subject gets namespaced as `{plugin_id}:{subject.id}`.
        let valid = validate_occurrence(
            "github",
            Some(&with_label),
            &occ(Some(EventSubject {
                id: "adebola-io/cells#42".into(),
                title: Some("Fix login redirect (#42)".into()),
            })),
        )
        .unwrap()
        .unwrap();
        assert_eq!(valid.id, "github:adebola-io/cells#42");
        assert_eq!(valid.title.as_deref(), Some("Fix login redirect (#42)"));

        // Omitted subject is valid even when type declares a label.
        assert!(validate_occurrence("github", Some(&with_label), &occ(None))
            .unwrap()
            .is_none());

        // Subject on type without label is rejected.
        assert!(validate_occurrence(
            "github",
            Some(&without_label),
            &occ(Some(EventSubject {
                id: "x".into(),
                title: None,
            })),
        )
        .is_err());

        // Empty or whitespace subject.id is rejected.
        assert!(validate_occurrence(
            "github",
            Some(&with_label),
            &occ(Some(EventSubject {
                id: "   ".into(),
                title: None,
            })),
        )
        .is_err());

        // An occurrence without an id is rejected before it can collide on the dedupe key.
        let mut unnamed = occ(None);
        unnamed.id = " ".into();
        assert!(validate_occurrence("github", Some(&with_label), &unnamed).is_err());
    }

    #[test]
    fn filters_match_exactly_glob_nested_and_negated() {
        let rule = |field: &str, operator: FilterOperator, values: &[&str]| EventFilterRule {
            field: field.into(),
            label: field.into(),
            operator,
            values: values.iter().map(|v| v.to_string()).collect(),
        };
        let data = json!({
            "outcome": "failure",
            "branch": "release/2026-q4",
            "author": { "login": "priya" },
            "draft": false,
            "labels": ["ci", "flaky"]
        });
        assert!(matches_filters(
            &data,
            &[
                rule(
                    "outcome",
                    FilterOperator::IsAnyOf,
                    &["failure", "cancelled"]
                ),
                rule("branch", FilterOperator::Matches, &["main", "release/*"]),
                rule("author.login", FilterOperator::Is, &["PRIYA"]),
                rule("draft", FilterOperator::IsNot, &["true"]),
                rule("labels", FilterOperator::Contains, &["FLAK"]),
            ]
        ));
        assert!(!matches_filters(
            &data,
            &[rule("outcome", FilterOperator::IsNoneOf, &["failure"])]
        ));
    }

    #[test]
    fn wasm_poll_envelope_requires_structured_content() {
        let envelope = json!({
            "structuredContent": { "events": [], "cursor": "head", "hasMore": false }
        });
        let page = wasm_poll_page(envelope).ok().unwrap();
        assert_eq!(page.cursor.as_deref(), Some("head"));
        assert!(matches!(
            wasm_poll_page(json!({ "events": [], "cursor": "head" })),
            Err(PollError::Failed(_))
        ));
    }

    #[tokio::test]
    async fn a_page_queues_namespaced_subjects_and_its_gap_note_rides_the_first_firing() {
        let (_dir, state) = crate::state::test_state();
        let model = crate::providers::types::ModelRef {
            profile_id: "prof-ev".into(),
            model_id: "gpt-5".into(),
        };
        state
            .store
            .write_blocking(|db| {
                db.execute(
                    "INSERT INTO provider_profiles(public_id, kind, display_name, base_url, created_at) \
                     VALUES ('prof-ev', 'openai', 'OpenAI', 'https://api.openai.com/v1', 0)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let routine = store::create_routine(
            &state,
            crate::routines::types::CreateRoutineInput {
                name: "Reviews".into(),
                instruction: "Review.".into(),
                conversation_mode: crate::routines::types::ConversationMode::Separate,
                read_only: true,
                model_ref: Some(model),
                triggers: vec![serde_json::from_value(json!({
                    "kind": "recurring",
                    "spec": { "frequency": "daily", "interval": 1, "date": "2026-01-01", "time": "09:00", "ending": "never" },
                    "timezone": "UTC"
                }))
                .unwrap()],
            },
        )
        .unwrap();
        let row = EventTriggerRow {
            trigger_id: routine.triggers[0].id.parse().unwrap(),
            routine_id: routine.id.parse().unwrap(),
            routine_state: RoutineState::Active,
            spec: EventTriggerSpec {
                plugin_id: "github".into(),
                plugin_name: "GitHub".into(),
                event_type: "pull_request.review_requested".into(),
                event_name: "Review requested".into(),
                poll_interval_seconds: None,
                filters: Vec::new(),
            },
            cursor: Some("before".into()),
            next_poll_at: None,
            error_kind: None,
            last_error: None,
            consecutive_failures: 0,
        };
        let with_subject = |id: &str, subject: &str| {
            let mut occurrence = occ(Some(EventSubject {
                id: subject.into(),
                title: None,
            }));
            occurrence.id = id.into();
            occurrence
        };
        let mut unnamed = occ(None);
        unnamed.id = String::new();
        let page = [
            with_subject("evt_42", "o/r#42"),
            with_subject("evt_43", "o/r#43"),
            unnamed,
        ];

        let queued = record_page(
            &state,
            "github",
            Some(&def_with_subject(Some("pull request"))),
            &[&row],
            &[&row],
            &page,
            Some("Some occurrences may have been missed.".into()),
            Some("after"),
        )
        .unwrap();
        assert!(queued);

        let trigger_id = row.trigger_id;
        let (firings, cursor) = state
            .store
            .read_blocking(move |db| {
                let firings = db
                    .prepare(
                        "SELECT subject_id, note FROM firings WHERE trigger_id = ?1 ORDER BY id",
                    )?
                    .query_map([trigger_id], |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, Option<String>>(1)?,
                        ))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let cursor: Option<String> = db.query_row(
                    "SELECT cursor FROM triggers WHERE id = ?1",
                    [trigger_id],
                    |r| r.get(0),
                )?;
                Ok((firings, cursor))
            })
            .unwrap();
        assert_eq!(
            firings,
            vec![
                (
                    Some("github:o/r#42".into()),
                    Some("Some occurrences may have been missed.".into())
                ),
                (Some("github:o/r#43".into()), None),
            ],
            "the id-less occurrence is rejected and the gap note is not a firing of its own"
        );
        assert_eq!(cursor.as_deref(), Some("after"));
    }
}
