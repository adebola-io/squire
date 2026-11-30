//! Domain types for Routines: conversation mode, state, typed trigger specs,
//! firing causes, and run records.
use crate::providers::types::ModelRef;
use anyhow::{Context, Result};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// The fixed permissions and identity of one routine run, captured when it
/// starts so tools, shell tokens and background jobs never re-read the routine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunContext {
    pub run_id: i64,
    pub read_only: bool,
    pub routine_name: String,
}

/// Maximum concurrent active runs per routine.
pub const MAX_CONCURRENT_RUNS: i64 = 3;
/// Maximum pending firings gathered into one run's opening message.
pub const MAX_FIRINGS_PER_RUN: i64 = 20;
/// Maximum pending firing rows held per routine before overflow drops.
pub const MAX_PENDING_FIRINGS: i64 = 100;
/// Minimum polling cadence for event triggers, whatever the plugin allows.
pub const MIN_POLL_INTERVAL_SECONDS: u64 = 60;
/// Polling cadence when neither the trigger nor the plugin names one.
pub const DEFAULT_POLL_INTERVAL_SECONDS: u64 = 300;
/// Largest `interval` a recurring schedule accepts.
pub const MAX_SCHEDULE_INTERVAL: u32 = 365;

crate::text_enum! {
    /// How a routine maps runs to conversations. Set at creation and immutable.
    pub enum ConversationMode {
        Ongoing = "ongoing",
        Separate = "separate",
    }
}

crate::text_enum! {
    /// Stored state on `routines.state`.
    pub enum RoutineState {
        Active = "active",
        Paused = "paused",
        Archived = "archived",
    }
}

crate::text_enum! {
    /// The two tabs on the Routines page.
    pub enum RoutineTab {
        Active = "active",
        Archived = "archived",
    }
}

crate::text_enum! {
    /// Stored trigger kind matching the `triggers.kind` CHECK constraint.
    pub enum TriggerKind {
        At = "at",
        Recurring = "recurring",
        Event = "event",
        AppLaunch = "app_launch",
    }
}

crate::text_enum! {
    /// Why a firing was recorded, matching `firings.cause`.
    pub enum FiringCause {
        Scheduled = "scheduled",
        Event = "event",
        AppLaunch = "app_launch",
        RunNow = "run_now",
    }
}

crate::text_enum! {
    /// A state change or run request on an existing routine.
    pub enum RoutineAction {
        Pause = "pause",
        Resume = "resume",
        Archive = "archive",
        Unarchive = "unarchive",
        RunNow = "run_now",
    }
}

crate::text_enum! {
    /// Final outcome recorded on `routine_runs.outcome`.
    pub enum RunOutcome {
        Finished = "finished",
        Failed = "failed",
        Stopped = "stopped",
    }
}

crate::text_enum! {
    /// Why an event trigger is not delivering, stored on `triggers.error_kind`.
    pub enum TriggerErrorKind {
        PluginDisabled = "plugin_disabled",
        AuthRequired = "auth_required",
        PluginRemoved = "plugin_removed",
        /// A failed poll that retries with backoff; the trigger stays armed.
        Transient = "transient",
    }
}

impl TriggerErrorKind {
    /// Whether the trigger cannot fire until the user acts.
    pub fn needs_attention(self) -> bool {
        !matches!(self, TriggerErrorKind::Transient)
    }
}

crate::text_enum! {
    /// Operator of one event filter rule.
    pub enum FilterOperator {
        Is = "is",
        IsNot = "is_not",
        IsAnyOf = "is_any_of",
        IsNoneOf = "is_none_of",
        /// Case-insensitive glob (`*`, `?`).
        Matches = "matches",
        Contains = "contains",
    }
}

impl FilterOperator {
    pub fn label(self) -> &'static str {
        match self {
            FilterOperator::Is => "is",
            FilterOperator::IsNot => "is not",
            FilterOperator::IsAnyOf => "is any of",
            FilterOperator::IsNoneOf => "is none of",
            FilterOperator::Matches => "matches",
            FilterOperator::Contains => "contains",
        }
    }
}

/// Local wall-clock `HH:MM`, stored as text in `triggers.spec_json`.
mod hh_mm {
    use chrono::NaiveTime;
    use serde::{Deserialize, Deserializer, Serializer};

    const FORMAT: &str = "%H:%M";

    pub fn serialize<S: Serializer>(time: &NaiveTime, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&time.format(FORMAT))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<NaiveTime, D::Error> {
        let raw = String::deserialize(d)?;
        NaiveTime::parse_from_str(raw.trim(), FORMAT)
            .map_err(|_| serde::de::Error::custom(format!("Invalid time `{raw}` (expected HH:MM)")))
    }
}

/// Spec of a one-off `at` trigger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnceSpec {
    pub date: NaiveDate,
    #[serde(with = "hh_mm")]
    pub time: chrono::NaiveTime,
}

/// How often a recurring schedule repeats, with the fields each cadence needs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "frequency", rename_all = "snake_case")]
pub enum Cadence {
    Daily,
    Weekly {
        weekdays: Vec<WeekdayCode>,
    },
    Monthly {
        /// Day of month (1..=31), clamped to shorter months.
        #[serde(rename = "monthDay")]
        month_day: u32,
    },
}

/// When a recurring schedule stops.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ending", rename_all = "snake_case")]
pub enum ScheduleEnding {
    Never,
    /// Inclusive local end date.
    OnDate {
        #[serde(rename = "endDate")]
        end_date: NaiveDate,
    },
    AfterCount {
        #[serde(rename = "endCount")]
        end_count: u32,
    },
}

/// Spec of a `recurring` trigger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleSpec {
    #[serde(flatten)]
    pub cadence: Cadence,
    pub interval: u32,
    /// Anchor date that multi-day/week/month intervals count from.
    pub date: NaiveDate,
    #[serde(with = "hh_mm")]
    pub time: chrono::NaiveTime,
    #[serde(flatten)]
    pub ending: ScheduleEnding,
}

/// ISO weekday code (`MO`..`SU`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum WeekdayCode {
    MO,
    TU,
    WE,
    TH,
    FR,
    SA,
    SU,
}

impl WeekdayCode {
    pub fn to_chrono(self) -> chrono::Weekday {
        match self {
            WeekdayCode::MO => chrono::Weekday::Mon,
            WeekdayCode::TU => chrono::Weekday::Tue,
            WeekdayCode::WE => chrono::Weekday::Wed,
            WeekdayCode::TH => chrono::Weekday::Thu,
            WeekdayCode::FR => chrono::Weekday::Fri,
            WeekdayCode::SA => chrono::Weekday::Sat,
            WeekdayCode::SU => chrono::Weekday::Sun,
        }
    }

    pub fn full_name(self) -> &'static str {
        match self {
            WeekdayCode::MO => "Monday",
            WeekdayCode::TU => "Tuesday",
            WeekdayCode::WE => "Wednesday",
            WeekdayCode::TH => "Thursday",
            WeekdayCode::FR => "Friday",
            WeekdayCode::SA => "Saturday",
            WeekdayCode::SU => "Sunday",
        }
    }
}

/// One filter rule over an event occurrence's `data`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventFilterRule {
    /// Dot-separated path into the occurrence data.
    pub field: String,
    #[serde(default)]
    pub label: String,
    pub operator: FilterOperator,
    pub values: Vec<String>,
}

/// Spec of an `event` trigger. Delivery (poll or push) is not stored: it
/// follows what the plugin's event definition currently offers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventTriggerSpec {
    pub plugin_id: String,
    /// Display names captured when the trigger was saved, so a trigger whose
    /// plugin was removed can still say what it watched.
    #[serde(default)]
    pub plugin_name: String,
    pub event_type: String,
    #[serde(default)]
    pub event_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll_interval_seconds: Option<u64>,
    #[serde(default)]
    pub filters: Vec<EventFilterRule>,
}

/// A trigger's kind and spec; serialized as `{ "kind": …, "spec": … }`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "spec", rename_all = "snake_case")]
pub enum TriggerSpec {
    At(OnceSpec),
    Recurring(ScheduleSpec),
    Event(EventTriggerSpec),
    AppLaunch,
}

impl TriggerSpec {
    pub fn kind(&self) -> TriggerKind {
        match self {
            TriggerSpec::At(_) => TriggerKind::At,
            TriggerSpec::Recurring(_) => TriggerKind::Recurring,
            TriggerSpec::Event(_) => TriggerKind::Event,
            TriggerSpec::AppLaunch => TriggerKind::AppLaunch,
        }
    }

    /// Rebuilds a spec from the `triggers.kind` and `triggers.spec_json` columns.
    pub fn from_columns(kind: &str, spec_json: &str) -> Result<Self> {
        let kind =
            TriggerKind::parse(kind).with_context(|| format!("corrupt trigger kind `{kind}`"))?;
        let corrupt = || format!("corrupt {} trigger spec", kind.as_str());
        Ok(match kind {
            TriggerKind::At => {
                TriggerSpec::At(serde_json::from_str(spec_json).with_context(corrupt)?)
            }
            TriggerKind::Recurring => {
                TriggerSpec::Recurring(serde_json::from_str(spec_json).with_context(corrupt)?)
            }
            TriggerKind::Event => {
                TriggerSpec::Event(serde_json::from_str(spec_json).with_context(corrupt)?)
            }
            TriggerKind::AppLaunch => TriggerSpec::AppLaunch,
        })
    }

    /// The `triggers.spec_json` column value.
    pub fn spec_json(&self) -> Result<String> {
        Ok(match self {
            TriggerSpec::At(spec) => serde_json::to_string(spec)?,
            TriggerSpec::Recurring(spec) => serde_json::to_string(spec)?,
            TriggerSpec::Event(spec) => serde_json::to_string(spec)?,
            TriggerSpec::AppLaunch => "{}".into(),
        })
    }
}

/// One persisted routine run record.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineRunRecord {
    pub id: String,
    pub routine_id: String,
    pub conversation_id: String,
    pub wake_message_id: Option<String>,
    pub subject_id: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub duration_ms: Option<i64>,
    pub outcome: Option<RunOutcome>,
    pub error: Option<String>,
}

/// Trigger record serialized to the desktop API.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerRecord {
    pub id: String,
    #[serde(flatten)]
    pub spec: TriggerSpec,
    pub timezone: Option<String>,
    pub armed: bool,
    pub next_fire_at: Option<String>,
    pub last_fired_at: Option<String>,
    pub fired_count: i64,
    pub summary: String,
    pub error_kind: Option<TriggerErrorKind>,
    pub last_error: Option<String>,
}

impl TriggerRecord {
    /// Whether the trigger can still fire without the user stepping in.
    pub fn is_live(&self) -> bool {
        self.armed
            && !self
                .error_kind
                .is_some_and(TriggerErrorKind::needs_attention)
    }
}

/// Routine summary returned in list and detail endpoints.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineRecord {
    pub id: String,
    pub name: String,
    pub instruction: String,
    pub conversation_mode: ConversationMode,
    pub read_only: bool,
    pub state: RoutineState,
    pub model: ModelRef,
    pub next_fire_at: Option<String>,
    pub last_ran_at: Option<String>,
    pub needs_attention: bool,
    pub created_at: String,
    pub updated_at: String,
    pub rev: i64,
    pub triggers: Vec<TriggerRecord>,
    /// Present on routine detail responses only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runs: Option<Vec<RoutineRunRecord>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerInput {
    #[serde(flatten)]
    pub spec: TriggerSpec,
    /// IANA zone, or none for the machine's current (floating) zone.
    #[serde(default)]
    pub timezone: Option<String>,
}

/// Provenance recorded when a routine is created from a chat or another run.
#[derive(Clone, Debug, Default)]
pub struct RoutineOrigin {
    pub conversation_id: Option<i64>,
    pub run_id: Option<i64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRoutineInput {
    pub name: String,
    pub instruction: String,
    pub conversation_mode: ConversationMode,
    pub read_only: bool,
    #[serde(default)]
    pub model_ref: Option<ModelRef>,
    pub triggers: Vec<TriggerInput>,
}

/// Mutable fields of an existing routine. `conversation_mode` and `read_only`
/// are immutable by design and intentionally absent.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRoutineInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub instruction: Option<String>,
    #[serde(default)]
    pub model_ref: Option<ModelRef>,
}

/// A replacement spec for one existing trigger.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerUpdate {
    pub id: i64,
    #[serde(flatten)]
    pub trigger: TriggerInput,
}

/// Every change to a routine's fields and triggers, applied in one write
/// transaction so a failed edit changes nothing.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineBatchEdit {
    #[serde(flatten)]
    pub fields: UpdateRoutineInput,
    #[serde(default)]
    pub add_triggers: Vec<TriggerInput>,
    #[serde(default)]
    pub update_triggers: Vec<TriggerUpdate>,
    #[serde(default)]
    pub remove_trigger_ids: Vec<i64>,
}
