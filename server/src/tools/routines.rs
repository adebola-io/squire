//! Agent-facing native tools for inspecting, creating, and managing Routines
//! (`list_routine_events`, `create_routine`, `update_routine`, `get_routines`).
use crate::util::{format_choices, rank_closest};
use crate::{
    conversations::{self, StoreError},
    jobs::JobOwner,
    plugin_connections::{self, ConnectionState},
    plugins,
    providers::types::ModelRef,
    routines::{
        emit_routine_updated, events_runtime, guard, schedule, store,
        types::{
            ConversationMode, CreateRoutineInput, FilterOperator, RoutineAction, RoutineBatchEdit,
            RoutineOrigin, RoutineRecord, RoutineState, RoutineTab, TriggerInput, TriggerKind,
            TriggerRecord, TriggerSpec, UpdateRoutineInput,
        },
    },
    state::AppState,
    util::now_ms,
};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Datelike, Duration, NaiveTime, Timelike};
use serde::Deserialize;
use serde_json::{json, Value};

const DEFAULT_LIST_LIMIT: usize = 50;
const MAX_LIST_LIMIT: usize = 100;
const MAX_RETURNED_RUNS: usize = 20;

fn local_clock_info() -> (chrono_tz::Tz, String, String) {
    let tz = schedule::system_tz();
    let local = DateTime::from_timestamp_millis(now_ms())
        .unwrap_or_default()
        .with_timezone(&tz);
    (
        tz,
        local.format("%Y-%m-%d %H:%M").to_string(),
        local.weekday().to_string(),
    )
}

fn format_local_fire(
    iso: &str,
    trigger_tz: Option<&str>,
    default_tz: chrono_tz::Tz,
) -> Option<String> {
    let dt = DateTime::parse_from_rfc3339(iso).ok()?;
    let tz = trigger_tz
        .and_then(|name| schedule::resolve_tz(Some(name)).ok())
        .unwrap_or(default_tz);
    Some(
        dt.with_timezone(&tz)
            .format("%Y-%m-%d %H:%M (%Z)")
            .to_string(),
    )
}

/// Checks whether an installed plugin is enabled and connected.
async fn plugin_connection_status(
    state: &AppState,
    plugin: &plugins::IndexedPlugin,
) -> (bool, Option<String>) {
    if !plugin.enabled {
        return (
            false,
            Some(format!(
                "{} is disabled. Ask the user to enable {} in Plugins.",
                plugin.name, plugin.name
            )),
        );
    }
    if plugin.connection.is_none() {
        return (true, None);
    }
    match plugin_connections::get_status(state, &plugin.id).await {
        Ok(status) if status.state == ConnectionState::Connected => (true, None),
        Ok(_) | Err(_) => (
            false,
            Some(format!(
                "{} is not connected. Ask the user to connect {} in Plugins before this trigger can receive events.",
                plugin.name, plugin.name
            )),
        ),
    }
}

/// `list_routine_events`: installed event-capable plugins, connection status,
/// event types, filter fields, `continuesPer` subject label, and poll bounds (§5.1).
pub async fn list_routine_events(state: &AppState) -> Result<Value> {
    let response = events_runtime::list_event_sources(state).await?;
    let catalog = plugins::catalog(state)?;
    let mut out = Vec::with_capacity(response.sources.len());
    for source in response.sources {
        let plugin = catalog
            .index
            .plugins
            .iter()
            .find(|p| p.id == source.plugin_id);
        let (connected, connection_message) = match plugin {
            Some(plugin) => plugin_connection_status(state, plugin).await,
            None => (
                false,
                Some(format!("{} is not installed.", source.plugin_name)),
            ),
        };
        let events: Vec<Value> = source
            .events
            .into_iter()
            .map(|ev| {
                let filters: Vec<Value> = ev
                    .filters
                    .into_iter()
                    .map(|f| {
                        let mut obj = json!({
                            "name": f.name,
                            "label": f.label,
                            "type": f.kind,
                            "operators": f.operators.iter().map(|op| op.value.as_str()).collect::<Vec<_>>(),
                        });
                        if !f.options.is_empty() {
                            obj["allowedValues"] = json!(f.options);
                        }
                        if let Some(placeholder) = f.placeholder {
                            obj["placeholder"] = json!(placeholder);
                        }
                        obj
                    })
                    .collect();
                json!({
                    "eventType": ev.id,
                    "label": ev.name,
                    "description": ev.description,
                    "continuesPer": ev.subject_label,
                    "minPollIntervalSeconds": ev.min_poll_interval_seconds,
                    "defaultPollIntervalSeconds": ev.default_poll_interval_seconds,
                    "filters": filters,
                })
            })
            .collect();
        let mut entry = json!({
            "pluginId": source.plugin_id,
            "pluginName": source.plugin_name,
            "connected": connected,
            "events": events,
        });
        if let Some(msg) = connection_message {
            entry["connectionMessage"] = json!(msg);
        }
        out.push(entry);
    }
    Ok(json!({ "plugins": out }))
}

/// The trigger's canonical summary, with the zone a schedule runs in.
fn trigger_words(trigger: &TriggerRecord, default_tz: chrono_tz::Tz) -> String {
    match &trigger.spec {
        TriggerSpec::At(_) | TriggerSpec::Recurring(_) => {
            let tz_name = trigger
                .timezone
                .as_deref()
                .unwrap_or_else(|| default_tz.name());
            format!("{} ({tz_name})", trigger.summary)
        }
        TriggerSpec::Event(_) | TriggerSpec::AppLaunch => trigger.summary.clone(),
    }
}

fn subject_label_for_trigger(
    catalog: Option<&plugins::PluginCatalog>,
    spec: &TriggerSpec,
) -> Option<String> {
    let TriggerSpec::Event(ev) = spec else {
        return None;
    };
    let catalog = catalog?;
    let plugin = catalog
        .index
        .plugins
        .iter()
        .find(|p| p.id == ev.plugin_id)?;
    let event_def = plugin
        .events
        .as_deref()?
        .iter()
        .find(|e| e.id == ev.event_type)?;
    event_def
        .subject
        .as_ref()
        .map(|s| s.label.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn behaviour_sentence(routine: &RoutineRecord, catalog: Option<&plugins::PluginCatalog>) -> String {
    if routine.conversation_mode == ConversationMode::Ongoing {
        return "Every run continues one conversation.".into();
    }
    let labels: Vec<String> = routine
        .triggers
        .iter()
        .filter_map(|t| subject_label_for_trigger(catalog, &t.spec))
        .collect();
    if let Some(label) = labels.first() {
        format!(
            "Each event on a new {label} starts a new conversation; another event on the same {label} continues that {label}'s conversation."
        )
    } else {
        "Each run starts a new conversation.".into()
    }
}

fn read_only_sentence(read_only: bool) -> &'static str {
    if read_only {
        "Runs can't make changes with Plugin Actions, such as sending email or merging pull requests, or with Squire's file tools. Shell stays available."
    } else {
        "Runs can make changes with Plugin Actions, file tools, and shell."
    }
}

async fn compute_warnings(
    state: &AppState,
    routine: &RoutineRecord,
    catalog: Option<&plugins::PluginCatalog>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut seen_plugins = std::collections::HashSet::new();
    let mut has_subjectless = false;
    for trigger in &routine.triggers {
        if let TriggerSpec::Event(ev) = &trigger.spec {
            if seen_plugins.insert(ev.plugin_id.clone()) {
                if let Some(plugin) =
                    catalog.and_then(|c| c.index.plugins.iter().find(|p| p.id == ev.plugin_id))
                {
                    if let (false, Some(message)) = plugin_connection_status(state, plugin).await {
                        warnings.push(message);
                    }
                }
            }
            if subject_label_for_trigger(catalog, &trigger.spec).is_none() {
                has_subjectless = true;
            }
        } else {
            has_subjectless = true;
        }
    }
    if routine.conversation_mode == ConversationMode::Separate && has_subjectless {
        warnings.push(
            "This routine uses `separate` mode with a trigger that has no subject, so each run from that trigger starts a new conversation."
                .into(),
        );
    }
    warnings
}

fn triggers_view(routine: &RoutineRecord, default_tz: chrono_tz::Tz, detailed: bool) -> Vec<Value> {
    routine
        .triggers
        .iter()
        .map(|t| {
            let next_fire_local = t
                .next_fire_at
                .as_deref()
                .and_then(|iso| format_local_fire(iso, t.timezone.as_deref(), default_tz));
            let words = trigger_words(t, default_tz);
            if detailed {
                json!({
                    "id": t.id,
                    "kind": t.spec.kind(),
                    "summary": words,
                    "armed": t.armed,
                    "nextFireAt": t.next_fire_at,
                    "nextFireAtLocal": next_fire_local,
                    "timezone": t.timezone,
                    "errorKind": t.error_kind,
                    "lastError": t.last_error,
                })
            } else {
                json!({
                    "id": t.id,
                    "summary": words,
                    "armed": t.armed,
                    "nextFireAtLocal": next_fire_local,
                })
            }
        })
        .collect()
}

async fn read_back(state: &AppState, routine: &RoutineRecord, include_runs: bool) -> Value {
    let (tz, current_local_time, current_weekday) = local_clock_info();
    let catalog = plugins::catalog(state).ok();
    let behaviour = behaviour_sentence(routine, catalog.as_deref());
    let read_only_text = read_only_sentence(routine.read_only);
    let warnings = compute_warnings(state, routine, catalog.as_deref()).await;

    let mut routine_obj = json!({
        "id": routine.id,
        "name": routine.name,
        "instruction": routine.instruction,
        "conversation": routine.conversation_mode,
        "readOnly": routine.read_only,
        "state": routine.state,
        "model": routine.model,
        "lastRanAt": routine.last_ran_at,
        "nextFireAt": routine.next_fire_at,
        "needsAttention": routine.needs_attention,
        "triggers": triggers_view(routine, tz, true),
    });
    if include_runs {
        if let Some(runs) = &routine.runs {
            let end = runs.len().min(MAX_RETURNED_RUNS);
            routine_obj["runs"] = json!(&runs[..end]);
        }
    }
    json!({
        "timezone": tz.name(),
        "currentLocalTime": current_local_time,
        "currentWeekday": current_weekday,
        "behaviour": behaviour,
        "readOnlySummary": read_only_text,
        "warnings": warnings,
        "routine": routine_obj,
    })
}

fn current_routine_id(state: &AppState, owner: &JobOwner) -> Result<Option<i64>> {
    match owner {
        JobOwner::Conversation(cid) => store::routine_id_for_conversation(state, cid),
        JobOwner::Thread(_) | JobOwner::System => Ok(None),
    }
}

fn resolve_routine_id(state: &AppState, raw: Option<&str>, owner: &JobOwner) -> Result<i64> {
    if let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) {
        if trimmed.eq_ignore_ascii_case("current") || trimmed.eq_ignore_ascii_case("self") {
            return current_routine_id(state, owner)?.context(
                "`current` can only be used inside a routine conversation. Pass a numeric `routine_id` from `get_routines` instead.",
            );
        }
        return trimmed
            .parse::<i64>()
            .map_err(|_| anyhow::anyhow!("Invalid routine_id `{trimmed}`. Pass a numeric id from `get_routines` or `\"current\"`."));
    }
    if let Some(id) = current_routine_id(state, owner)? {
        return Ok(id);
    }
    bail!("Missing `routine_id`. Pass the routine's id (from `get_routines`) or `\"current\"` inside a routine conversation.")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ModelArg {
    profile_id: String,
    model_id: String,
}

fn parse_model_arg(raw: Option<&Value>) -> Result<Option<ModelRef>> {
    let Some(value) = raw.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let model: ModelArg = serde_json::from_value(value.clone())
        .context("Invalid `model`. Pass `{ \"profileId\": \"…\", \"modelId\": \"…\" }`.")?;
    Ok(Some(ModelRef {
        profile_id: model.profile_id.trim().to_owned(),
        model_id: model.model_id.trim().to_owned(),
    }))
}

fn resolve_model_arg(state: &AppState, raw: Option<&Value>, owner: &JobOwner) -> Result<ModelRef> {
    let explicit = parse_model_arg(raw)?;
    let requested = explicit.or_else(|| current_conversation_model(state, owner).ok().flatten());
    store::routine_model(state, requested)
}

fn current_conversation_model(state: &AppState, owner: &JobOwner) -> Result<Option<ModelRef>> {
    let JobOwner::Conversation(cid) = owner else {
        return Ok(None);
    };
    Ok(conversations::get(state, cid)?.and_then(|c| c.current_model))
}

fn normalize_weekday(raw: &str) -> Result<&'static str> {
    match raw.trim().to_uppercase().as_str() {
        "MO" | "MON" | "MONDAY" => Ok("MO"),
        "TU" | "TUE" | "TUES" | "TUESDAY" => Ok("TU"),
        "WE" | "WED" | "WEDNESDAY" => Ok("WE"),
        "TH" | "THU" | "THUR" | "THURS" | "THURSDAY" => Ok("TH"),
        "FR" | "FRI" | "FRIDAY" => Ok("FR"),
        "SA" | "SAT" | "SATURDAY" => Ok("SA"),
        "SU" | "SUN" | "SUNDAY" => Ok("SU"),
        other => {
            let valid = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
            let ranked = rank_closest(other, valid);
            bail!(
                "Unknown weekday `{raw}`. Valid weekday codes (closest first): {}.",
                format_choices(&ranked)
            );
        }
    }
}

const FREQUENCIES: [&str; 3] = ["daily", "weekly", "monthly"];

/// Parses a text value, or names the valid ones, closest first. Agents get
/// this before serde would report the value without suggestions.
fn parse_known<T>(
    what: &str,
    value: &str,
    names: &[&str],
    parse: impl Fn(&str) -> Option<T>,
) -> Result<T> {
    parse(value).with_context(|| {
        let ranked = rank_closest(value, names.iter().copied());
        format!(
            "Unknown {what} `{value}`. Valid values (closest first): {}.",
            format_choices(&ranked)
        )
    })
}

fn ensure_known(what: &str, value: &str, names: &[&str]) -> Result<()> {
    parse_known(what, value, names, |v| names.contains(&v).then_some(()))
}

/// Turns the agent's trigger shorthand (`inMinutes`, a time without a date,
/// weekday names, omitted defaults) into a `TriggerInput`. The store
/// validates the result like any other trigger.
fn parse_trigger(mut value: Value) -> Result<TriggerInput> {
    let obj = value.as_object_mut().context(
        "Each trigger must be an object with `kind` (`at`, `recurring`, `event`, or `app_launch`).",
    )?;
    let kind_name = obj
        .get("kind")
        .and_then(Value::as_str)
        .context(
            "Trigger is missing `kind`. Valid kinds: `at`, `recurring`, `event`, `app_launch`.",
        )?
        .to_owned();
    let kind = parse_known(
        "trigger kind",
        &kind_name,
        TriggerKind::NAMES,
        TriggerKind::parse,
    )?;

    let raw_tz = obj
        .get("timezone")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let tz = schedule::resolve_tz(raw_tz.as_deref())?;
    let local_now = DateTime::from_timestamp_millis(now_ms())
        .unwrap_or_default()
        .with_timezone(&tz);

    match kind {
        TriggerKind::At => {
            let spec = obj
                .get_mut("spec")
                .and_then(Value::as_object_mut)
                .context("`at` trigger requires a `spec` object, e.g. `{ \"inMinutes\": 20 }` or `{ \"time\": \"09:00\" }`.")?;
            if let Some(raw) = spec.remove("inMinutes") {
                let in_minutes = raw
                    .as_i64()
                    .filter(|minutes| (1..=525_600).contains(minutes))
                    .with_context(|| format!(
                        "`inMinutes` ({raw}) must be a whole number from 1 to 525600. Example: `{{ \"kind\": \"at\", \"spec\": {{ \"inMinutes\": 20 }} }}`."
                    ))?;
                let target = local_now + Duration::minutes(in_minutes);
                spec.insert("date".into(), json!(target.format("%Y-%m-%d").to_string()));
                spec.insert(
                    "time".into(),
                    json!(format!("{:02}:{:02}", target.hour(), target.minute())),
                );
            } else if !spec.contains_key("date") {
                let raw_time = spec
                    .get("time")
                    .and_then(Value::as_str)
                    .context("`at` trigger requires `spec.time` (HH:MM) or `spec.inMinutes`. Example: `{ \"time\": \"14:30\" }` or `{ \"inMinutes\": 20 }`.")?;
                let parsed = NaiveTime::parse_from_str(raw_time.trim(), "%H:%M").map_err(|_| {
                    anyhow::anyhow!(
                        "Invalid time `{raw_time}`. Use 24-hour HH:MM format, e.g. `\"09:00\"` or `\"17:30\"`."
                    )
                })?;
                let date = if parsed > local_now.time() {
                    local_now.date_naive()
                } else {
                    local_now
                        .date_naive()
                        .succ_opt()
                        .context("date out of range")?
                };
                spec.insert("date".into(), json!(date.format("%Y-%m-%d").to_string()));
            }
        }
        TriggerKind::Recurring => {
            let spec = obj
                .get_mut("spec")
                .and_then(Value::as_object_mut)
                .context("`recurring` trigger requires a `spec` object, e.g. `{ \"frequency\": \"weekly\", \"weekdays\": [\"MO\",\"TU\",\"WE\",\"TH\",\"FR\"], \"time\": \"09:00\" }`.")?;
            let frequency = spec
                .get("frequency")
                .and_then(Value::as_str)
                .context("`recurring` trigger requires `spec.frequency` (`daily`, `weekly`, or `monthly`). Example: `{ \"frequency\": \"daily\", \"time\": \"09:00\" }`.")?;
            ensure_known("recurrence frequency", frequency, &FREQUENCIES)?;
            spec.entry("interval").or_insert(json!(1));
            spec.entry("date")
                .or_insert(json!(local_now.format("%Y-%m-%d").to_string()));
            spec.entry("ending").or_insert(json!("never"));
            if let Some(Value::Array(days)) = spec.get_mut("weekdays") {
                let mut normalized = Vec::with_capacity(days.len());
                for d in days.iter() {
                    let s = d.as_str().context(
                        "Each weekday in `spec.weekdays` must be a string such as `\"MO\"`.",
                    )?;
                    normalized.push(json!(normalize_weekday(s)?));
                }
                *days = normalized;
            }
        }
        TriggerKind::Event => {
            let spec = obj
                .get("spec")
                .and_then(Value::as_object)
                .context("`event` trigger requires a `spec` object with `pluginId` and `eventType`. Call `list_routine_events` to see available plugins and events.")?;
            for rule in spec
                .get("filters")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(op) = rule.get("operator").and_then(Value::as_str) {
                    ensure_known("filter operator", op, FilterOperator::NAMES)?;
                }
            }
        }
        TriggerKind::AppLaunch => {}
    }

    serde_json::from_value(value).map_err(|e| {
        anyhow::anyhow!(
            "Invalid `{kind_name}` trigger: {e}. Example `at`: `{{\"kind\":\"at\",\"spec\":{{\"inMinutes\":20}}}}`; `recurring`: `{{\"kind\":\"recurring\",\"spec\":{{\"frequency\":\"weekly\",\"weekdays\":[\"MO\",\"TU\",\"WE\",\"TH\",\"FR\"],\"time\":\"09:00\"}}}}`; `event`: `{{\"kind\":\"event\",\"spec\":{{\"pluginId\":\"github\",\"eventType\":\"pull_request.review_requested\"}}}}`."
        )
    })
}

fn parse_triggers(items: Vec<Value>) -> Result<Vec<TriggerInput>> {
    items.into_iter().map(parse_trigger).collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRoutineArgs {
    name: String,
    instruction: String,
    conversation: String,
    read_only: bool,
    model: Option<Value>,
    triggers: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateRoutineArgs {
    #[serde(default)]
    routine_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    instruction: Option<String>,
    #[serde(default)]
    model: Option<Value>,
    #[serde(default)]
    add_triggers: Vec<Value>,
    #[serde(default)]
    remove_trigger_ids: Vec<Value>,
    #[serde(default)]
    action: Option<String>,
}

/// External MCP clients address a thread with `thread_id`; it is routing, not
/// a routine field.
fn without_thread_id(mut args: Value) -> Value {
    if let Some(map) = args.as_object_mut() {
        map.remove("thread_id");
    }
    args
}

/// `create_routine` tool handler (§5.1–§5.3). Names, instruction and the
/// trigger list are validated by the store, as for the Routines page.
pub async fn create_routine(
    state: &AppState,
    args: Value,
    owner: &JobOwner,
    run: Option<&crate::routines::types::RunContext>,
) -> Result<Value> {
    let args = serde_json::from_value::<CreateRoutineArgs>(without_thread_id(args)).map_err(|error| {
        anyhow::anyhow!(
            "Invalid `create_routine` arguments: {error}. Use `name`, `instruction`, `conversation`, `read_only`, `triggers`, and optional `model`."
        )
    })?;
    let conversation_mode = parse_known(
        "`conversation`",
        &args.conversation,
        ConversationMode::NAMES,
        ConversationMode::parse,
    )?;
    let read_only = args.read_only;

    // §5.3: a read-only run cannot create a mutative routine.
    if let Some(refusal) =
        run.and_then(|run| guard::refusal_for_routine_mutation(run, "create_routine", read_only))
    {
        bail!("{refusal}");
    }

    let triggers = parse_triggers(args.triggers)?;
    let model = resolve_model_arg(state, args.model.as_ref(), owner)?;

    let origin = RoutineOrigin {
        conversation_id: match owner {
            JobOwner::Conversation(cid) => cid.parse().ok(),
            _ => None,
        },
        run_id: run.map(|run| run.run_id),
    };
    let routine = store::create_routine_with_origin(
        state,
        CreateRoutineInput {
            name: args.name,
            instruction: args.instruction,
            conversation_mode,
            read_only,
            model_ref: Some(model),
            triggers,
        },
        origin,
    )?;
    emit_routine_updated(state, routine.id.parse()?);
    state.routines.nudge();
    Ok(read_back(state, &routine, false).await)
}

/// `update_routine` tool handler (§5.1–§5.3).
pub async fn update_routine(
    state: &AppState,
    args: Value,
    owner: &JobOwner,
    run: Option<&crate::routines::types::RunContext>,
) -> Result<Value> {
    let obj = args
        .as_object()
        .context("`update_routine` arguments must be a JSON object.")?;

    // §5.1: Reject immutable properties with explicit guidance.
    for forbidden in ["conversation", "conversation_mode", "conversationMode"] {
        if obj.contains_key(forbidden) {
            bail!(
                "`conversation` is fixed when a routine is created and cannot be changed. Create a new routine with the desired conversation mode and archive this one instead."
            );
        }
    }
    for forbidden in ["read_only", "readOnly"] {
        if obj.contains_key(forbidden) {
            bail!(
                "`read_only` is fixed when a routine is created and cannot be changed. Create a new routine with the desired read-only setting and archive this one instead."
            );
        }
    }

    let args = serde_json::from_value::<UpdateRoutineArgs>(without_thread_id(args)).map_err(|error| {
        anyhow::anyhow!(
            "Invalid `update_routine` arguments: {error}. Use `routine_id`, `name`, `instruction`, `model`, `add_triggers`, `remove_trigger_ids`, or `action`."
        )
    })?;
    let routine_id = resolve_routine_id(state, args.routine_id.as_deref(), owner)?;
    let existing = store::load_routine(state, routine_id, false)?.ok_or(StoreError::NotFound)?;

    // §5.3: a read-only run cannot edit or run a mutative routine.
    if let Some(refusal) = run.and_then(|run| {
        guard::refusal_for_routine_mutation(run, "update_routine", existing.read_only)
    }) {
        bail!("{refusal}");
    }

    let model_ref = args
        .model
        .as_ref()
        .filter(|v| !v.is_null())
        .map(|v| resolve_model_arg(state, Some(v), owner))
        .transpose()?;
    let add_triggers = parse_triggers(args.add_triggers)?;
    let remove_trigger_ids: Vec<i64> = args
        .remove_trigger_ids
        .iter()
        .map(|v| {
            v.as_str()
                .and_then(|s| s.trim().parse::<i64>().ok())
                .or_else(|| v.as_i64())
                .context("Each entry in `remove_trigger_ids` must be a trigger id.")
        })
        .collect::<Result<Vec<_>>>()?;
    let action = match args
        .action
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(parse_known(
            "action",
            raw,
            RoutineAction::NAMES,
            RoutineAction::parse,
        )?),
        None => None,
    };

    let edit = RoutineBatchEdit {
        fields: UpdateRoutineInput {
            name: args.name,
            instruction: args.instruction,
            model_ref,
        },
        add_triggers,
        update_triggers: Vec::new(),
        remove_trigger_ids,
    };
    let has_field_edit = edit.fields.name.is_some()
        || edit.fields.instruction.is_some()
        || edit.fields.model_ref.is_some()
        || !edit.add_triggers.is_empty()
        || !edit.remove_trigger_ids.is_empty();
    if !has_field_edit && action.is_none() {
        bail!("Provide at least one field to update (`name`, `instruction`, `model`, `add_triggers`, `remove_trigger_ids`) or an `action` (`pause`, `resume`, `archive`, `unarchive`, `run_now`).");
    }

    let mut routine = if has_field_edit {
        store::apply_routine_edits(state, routine_id, edit)?
    } else {
        existing
    };
    if let Some(action) = action {
        routine = match action {
            RoutineAction::Pause => store::set_state(state, routine_id, RoutineState::Paused)?,
            RoutineAction::Resume | RoutineAction::Unarchive => {
                store::set_state(state, routine_id, RoutineState::Active)?
            }
            RoutineAction::Archive => store::set_state(state, routine_id, RoutineState::Archived)?,
            RoutineAction::RunNow => store::record_run_now(state, routine_id)?,
        };
    }

    emit_routine_updated(state, routine_id);
    state.routines.nudge();
    Ok(read_back(state, &routine, false).await)
}

/// `get_routines` tool handler (§5.1).
pub async fn get_routines(state: &AppState, args: Value, owner: &JobOwner) -> Result<Value> {
    let obj = args.as_object();
    if let Some(raw_id) = obj
        .and_then(|o| o.get("routine_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let routine_id = resolve_routine_id(state, Some(raw_id), owner)?;
        let routine = store::load_routine(state, routine_id, true)?.ok_or(StoreError::NotFound)?;
        return Ok(read_back(state, &routine, true).await);
    }

    let state_filter = obj
        .and_then(|o| o.get("state"))
        .and_then(Value::as_str)
        .unwrap_or("active");
    ensure_known("`state`", state_filter, &["active", "archived", "all"])?;
    let query = obj
        .and_then(|o| o.get("query"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let limit = obj
        .and_then(|o| o.get("limit"))
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, MAX_LIST_LIMIT))
        .unwrap_or(DEFAULT_LIST_LIMIT);

    let mut listed = Vec::new();
    let mut total = 0usize;
    if state_filter == "active" || state_filter == "all" {
        let active = store::list_routines(state, RoutineTab::Active, query, limit, 0)?;
        total += active.total;
        listed.extend(active.routines);
    }
    if state_filter == "archived" || state_filter == "all" {
        let remaining = limit.saturating_sub(listed.len());
        let archived = store::list_routines(state, RoutineTab::Archived, query, remaining, 0)?;
        total += archived.total;
        listed.extend(archived.routines);
    }

    let (tz, current_local_time, current_weekday) = local_clock_info();
    let summaries: Vec<Value> = listed
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "name": r.name,
                "conversation": r.conversation_mode,
                "readOnly": r.read_only,
                "state": r.state,
                "model": r.model,
                "lastRanAt": r.last_ran_at,
                "nextFireAt": r.next_fire_at,
                "needsAttention": r.needs_attention,
                "triggers": triggers_view(r, tz, false),
            })
        })
        .collect();
    Ok(json!({
        "timezone": tz.name(),
        "currentLocalTime": current_local_time,
        "currentWeekday": current_weekday,
        "total": total,
        "routines": summaries,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::test_support::{setup_model, StaticProvider};
    use std::sync::{atomic::AtomicUsize, Arc};

    fn state_with_model() -> (tempfile::TempDir, AppState, ModelRef) {
        let (dir, state) = crate::state::test_state();
        let provider = Arc::new(StaticProvider {
            calls: Arc::new(AtomicUsize::new(0)),
            reply: "ok".into(),
        });
        let model = setup_model(&state, "prof-1", "gpt-5", 100_000, 4_000, provider);
        state
            .agent
            .remember_model(&model, &json!({}))
            .expect("default model");
        (dir, state, model)
    }

    #[test]
    fn external_clients_may_send_thread_id() {
        let args = json!({
            "thread_id": "t-1",
            "name": "N",
            "instruction": "Do work.",
            "conversation": "separate",
            "read_only": true,
            "triggers": [{ "kind": "app_launch" }]
        });
        assert!(serde_json::from_value::<CreateRoutineArgs>(without_thread_id(args)).is_ok());
        assert!(
            serde_json::from_value::<UpdateRoutineArgs>(without_thread_id(
                json!({ "thread_id": "t-1", "routine_id": "1", "action": "pause" })
            ))
            .is_ok()
        );
    }

    #[tokio::test]
    async fn create_get_update_duplicate_and_immutable_validation() {
        let (_dir, state, _model) = state_with_model();
        let owner = JobOwner::System;

        // Missing conversation / read_only rejected (no defaults).
        assert!(create_routine(
            &state,
            json!({
                "name": "Morning brief",
                "instruction": "Summarise inbox.",
                "read_only": true,
                "triggers": [{ "kind": "at", "spec": { "inMinutes": 20 } }]
            }),
            &owner,
            None,
        )
        .await
        .is_err());

        // Create succeeds and returns rich read-back.
        let created = create_routine(
            &state,
            json!({
                "name": "Call mum",
                "instruction": "Remind me to call mum.",
                "conversation": "ongoing",
                "read_only": true,
                "triggers": [{ "kind": "at", "spec": { "inMinutes": 20 } }]
            }),
            &owner,
            None,
        )
        .await
        .unwrap();
        let rid = created["routine"]["id"].as_str().unwrap().to_owned();
        assert_eq!(
            created["behaviour"],
            "Every run continues one conversation."
        );
        assert!(created["currentLocalTime"].as_str().is_some());
        assert!(created["routine"]["triggers"][0]["nextFireAtLocal"]
            .as_str()
            .is_some());

        // Exact duplicate rejected with existing routine id.
        let dup_err = create_routine(
            &state,
            json!({
                "name": "Call mum again",
                "instruction": "Remind me to call mum.",
                "conversation": "ongoing",
                "read_only": true,
                "triggers": [{
                    "kind": "at",
                    "spec": {
                        "date": created["routine"]["triggers"][0]["nextFireAtLocal"].as_str().unwrap()[0..10],
                        "time": created["routine"]["triggers"][0]["nextFireAtLocal"].as_str().unwrap()[11..16]
                    }
                }]
            }),
            &owner,
            None,
        ).await
        .unwrap_err()
        .to_string();
        assert!(
            dup_err.contains(&rid),
            "expected existing id {rid} in: {dup_err}"
        );

        // Attempting to change `conversation` or `read_only` via `update_routine` fails cleanly.
        let ro_err = update_routine(
            &state,
            json!({ "routine_id": rid, "read_only": false }),
            &owner,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(ro_err.contains("fixed when a routine is created"));
        assert!(ro_err.contains("archive this one"));

        let conv_err = update_routine(
            &state,
            json!({ "routine_id": rid, "conversation": "separate" }),
            &owner,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(conv_err.contains("fixed when a routine is created"));

        // Past `at` time rejected with corrected example.
        let past_err = create_routine(
            &state,
            json!({
                "name": "Past",
                "instruction": "Do x",
                "conversation": "separate",
                "read_only": true,
                "triggers": [{ "kind": "at", "timezone": "UTC", "spec": { "date": "2020-01-01", "time": "09:00" } }]
            }),
            &owner,
            None,
        ).await
        .unwrap_err()
        .to_string();
        assert!(past_err.contains("in the past"));

        // Unknown timezone rejected with IANA example.
        let tz_err = create_routine(
            &state,
            json!({
                "name": "Bad TZ",
                "instruction": "Do x",
                "conversation": "ongoing",
                "read_only": true,
                "triggers": [{ "kind": "app_launch", "timezone": "Mars/Olympus" }]
            }),
            &owner,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(tz_err.contains("IANA timezone"));

        // Pause / archive / inspect via `get_routines`.
        let paused = update_routine(
            &state,
            json!({ "routine_id": rid, "action": "pause" }),
            &owner,
            None,
        )
        .await
        .unwrap();
        assert_eq!(paused["routine"]["state"], "paused");

        let inspected = get_routines(&state, json!({ "routine_id": rid }), &owner)
            .await
            .unwrap();
        assert_eq!(inspected["routine"]["id"], rid);
        assert!(inspected["routine"]["runs"].is_array());
    }

    #[tokio::test]
    async fn current_resolves_from_routine_conversation_and_read_only_run_cannot_create_or_edit_mutative(
    ) {
        let (_dir, state, model) = state_with_model();
        let ro = store::create_routine(
            &state,
            CreateRoutineInput {
                name: "RO watcher".into(),
                instruction: "Watch.".into(),
                conversation_mode: ConversationMode::Ongoing,
                read_only: true,
                model_ref: Some(model.clone()),
                triggers: vec![TriggerInput {
                    spec: TriggerSpec::AppLaunch,
                    timezone: None,
                }],
            },
        )
        .unwrap();
        let rw = store::create_routine(
            &state,
            CreateRoutineInput {
                name: "RW fixer".into(),
                instruction: "Fix.".into(),
                conversation_mode: ConversationMode::Ongoing,
                read_only: false,
                model_ref: Some(model.clone()),
                triggers: vec![TriggerInput {
                    spec: TriggerSpec::AppLaunch,
                    timezone: None,
                }],
            },
        )
        .unwrap();
        let ro_id: i64 = ro.id.parse().unwrap();

        // Create a conversation owned by `ro` and an open run on `ro`.
        let (cid, run_id) = state
            .store
            .write_blocking(move |db| {
                let pid: i64 = db.query_row(
                    "SELECT id FROM provider_profiles WHERE public_id = 'prof-1'",
                    [],
                    |r| r.get(0),
                )?;
                let cid = store::create_target_conversation_in(
                    db,
                    ro_id,
                    ConversationMode::Ongoing,
                    None,
                    "RO watcher",
                    pid,
                    "gpt-5",
                )?;
                db.execute(
                    "INSERT INTO routine_runs(routine_id, conversation_id, started_at) VALUES (?1, ?2, 0)",
                    rusqlite::params![ro_id, cid],
                )?;
                Ok((cid, db.last_insert_rowid()))
            })
            .unwrap();

        let owner = JobOwner::Conversation(cid.to_string());
        let run = crate::routines::types::RunContext {
            run_id,
            read_only: true,
            routine_name: ro.name.clone(),
        };
        // `"current"` works even outside a run (run_id = None), e.g. user replying "pause this routine".
        let current = get_routines(&state, json!({ "routine_id": "current" }), &owner)
            .await
            .unwrap();
        assert_eq!(current["routine"]["id"], ro.id);

        // Inside the read-only run: creating a mutative routine is refused.
        assert!(create_routine(
            &state,
            json!({
                "name": "Mutative child",
                "instruction": "Merge PRs.",
                "conversation": "separate",
                "read_only": false,
                "triggers": [{ "kind": "app_launch" }]
            }),
            &owner,
            Some(&run),
        )
        .await
        .is_err());

        // Inside the read-only run: creating a read-only routine is allowed and records `origin_run_id`.
        let child = create_routine(
            &state,
            json!({
                "name": "RO child",
                "instruction": "Inspect PRs.",
                "conversation": "separate",
                "read_only": true,
                "triggers": [{ "kind": "app_launch" }]
            }),
            &owner,
            Some(&run),
        )
        .await
        .unwrap();
        let child_id: i64 = child["routine"]["id"].as_str().unwrap().parse().unwrap();
        let stored_origin_run: Option<i64> = state
            .store
            .read_blocking(move |db| {
                Ok(db.query_row(
                    "SELECT origin_run_id FROM routines WHERE id = ?1",
                    [child_id],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(stored_origin_run, Some(run_id));

        // Inside the read-only run: editing or running `rw` (mutative) is refused.
        assert!(update_routine(
            &state,
            json!({ "routine_id": rw.id, "action": "run_now" }),
            &owner,
            Some(&run),
        )
        .await
        .is_err());
        assert!(update_routine(
            &state,
            json!({ "routine_id": rw.id, "name": "Renamed" }),
            &owner,
            Some(&run),
        )
        .await
        .is_err());

        // Inside the read-only run: editing `ro` (read-only) is allowed.
        assert!(update_routine(
            &state,
            json!({ "routine_id": "current", "action": "pause" }),
            &owner,
            Some(&run),
        )
        .await
        .is_ok());
    }

    #[tokio::test]
    async fn model_defaults_from_conversation_then_default_and_errors_when_unconfigured() {
        // 1. Neither conversation nor default model configured -> explicit error.
        let (_dir0, state0) = crate::state::test_state();
        let no_model_err = create_routine(
            &state0,
            json!({
                "name": "No model",
                "instruction": "Do work.",
                "conversation": "ongoing",
                "read_only": true,
                "triggers": [{ "kind": "app_launch" }]
            }),
            &JobOwner::System,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            no_model_err.contains("model") && no_model_err.contains("configured"),
            "unexpected error: {no_model_err}"
        );

        // 2. Conversation model takes precedence over default model.
        let (_dir, state, default_model) = state_with_model();
        let provider2 = Arc::new(StaticProvider {
            calls: Arc::new(AtomicUsize::new(0)),
            reply: "ok".into(),
        });
        let conv_model = setup_model(&state, "prof-2", "claude-sonnet", 100_000, 4_000, provider2);
        let conv = crate::conversations::create(&state).unwrap();
        let conv_id: i64 = conv.id.parse().unwrap();
        state
            .store
            .write_blocking(move |db| {
                db.execute(
                    "UPDATE conversations
                     SET model_profile_id = (SELECT id FROM provider_profiles WHERE public_id = 'prof-2'),
                         model_id = 'claude-sonnet'
                     WHERE id = ?1",
                    [conv_id],
                )?;
                Ok(())
            })
            .unwrap();

        let created = create_routine(
            &state,
            json!({
                "name": "From chat",
                "instruction": "Check inbox.",
                "conversation": "separate",
                "read_only": true,
                "triggers": [{ "kind": "app_launch" }]
            }),
            &JobOwner::Conversation(conv.id.clone()),
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            created["routine"]["model"]["profileId"],
            conv_model.profile_id
        );
        assert_eq!(created["routine"]["model"]["modelId"], conv_model.model_id);
        // Separate mode with subjectless trigger warns and describes per-run behaviour.
        assert_eq!(created["behaviour"], "Each run starts a new conversation.");
        assert!(
            created["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap_or("").contains("no subject")),
            "expected subjectless warning: {:?}",
            created["warnings"]
        );

        // 3. System owner falls back to default model.
        let created_default = create_routine(
            &state,
            json!({
                "name": "From system",
                "instruction": "Check calendar.",
                "conversation": "ongoing",
                "read_only": true,
                "triggers": [{ "kind": "app_launch" }]
            }),
            &JobOwner::System,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            created_default["routine"]["model"]["profileId"],
            default_model.profile_id
        );
        assert_eq!(
            created_default["routine"]["model"]["modelId"],
            default_model.model_id
        );
    }

    #[tokio::test]
    async fn closest_match_validation_and_list_routine_events() {
        let (_dir, state, _model) = state_with_model();

        // Closest-match ranking puts closest candidate first.
        let ranked = rank_closest("githb", ["gmail", "github", "calendar"]);
        assert_eq!(ranked[0], "github");
        let ranked_op = rank_closest("contain", ["is", "is_not", "contains", "matches"]);
        assert_eq!(ranked_op[0], "contains");

        // Unknown conversation mode suggests closest match.
        let conv_err = create_routine(
            &state,
            json!({
                "name": "Typo mode",
                "instruction": "Do work.",
                "conversation": "seperate",
                "read_only": true,
                "triggers": [{ "kind": "app_launch" }]
            }),
            &JobOwner::System,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(conv_err.contains("`separate`"), "err: {conv_err}");

        // Unknown recurrence frequency suggests closest match.
        let freq_err = create_routine(
            &state,
            json!({
                "name": "Typo freq",
                "instruction": "Do work.",
                "conversation": "ongoing",
                "read_only": true,
                "triggers": [{
                    "kind": "recurring",
                    "spec": { "frequency": "weeky", "time": "09:00" }
                }]
            }),
            &JobOwner::System,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(freq_err.contains("`weekly`"), "err: {freq_err}");

        // Unknown filter operator suggests closest match.
        let op_err = create_routine(
            &state,
            json!({
                "name": "Typo op",
                "instruction": "Do work.",
                "conversation": "separate",
                "read_only": true,
                "triggers": [{
                    "kind": "event",
                    "spec": {
                        "pluginId": "github",
                        "eventType": "pull_request.opened",
                        "filters": [{ "field": "repo", "operator": "contain", "values": ["a/b"] }]
                    }
                }]
            }),
            &JobOwner::System,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(op_err.contains("`contains`"), "err: {op_err}");

        // `list_routine_events` returns a `{ plugins: [...] }` array cleanly even with no plugins.
        let listed = list_routine_events(&state).await.unwrap();
        assert!(listed["plugins"].is_array());
    }
}
