//! MCP SEP-3415 Events client (`io.modelcontextprotocol/events`) and the
//! event catalog / occurrence types shared by MCP and WASM event sources.
use crate::mcp_runtime::{McpConnectionParams, McpRuntime};
use anyhow::{Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

/// SEP-3415 extension identifier advertised in `ClientCapabilities.extensions`
/// and `ServerCapabilities.extensions`.
pub const MCP_EVENTS_EXTENSION_ID: &str = "io.modelcontextprotocol/events";

/// Notification method SEP-3415 servers emit for a pushed event.
pub const MCP_EVENTS_NOTIFICATION_METHOD: &str = "notifications/events/occurred";

const FILTER_VALUES_TIMEOUT: Duration = Duration::from_secs(15);
const EVENTS_POLL_TIMEOUT: Duration = Duration::from_secs(20);
const EVENTS_SUB_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventDeliveryMode {
    Poll,
    Push,
    Webhook,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventFilterKind {
    Enum,
    Glob,
    Boolean,
    Text,
    Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventFilterField {
    pub name: String,
    pub label: String,
    pub kind: EventFilterKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub operators: Vec<crate::routines::types::FilterOperator>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
}

/// Declares what kind of entity an event occurrence's `subject` refers to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSubjectSchema {
    pub label: String,
}

/// Optional subject carried by an individual event occurrence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSubject {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// One event type offered by an MCP server or WASM plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventTypeDefinition {
    /// Stable event type identifier (e.g. `ci.workflow_run`).
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub type_version: i64,
    pub delivery: Vec<EventDeliveryMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_poll_interval_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_poll_interval_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<EventSubjectSchema>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<EventFilterField>,
}

/// How an event reaches Squire, from its runtime and declared delivery modes:
/// push when an MCP server pushes it, otherwise polling.
pub(crate) fn delivery_for_runtime(
    is_mcp: bool,
    event: &EventTypeDefinition,
) -> Option<EventDeliveryMode> {
    if is_mcp && event.delivery.contains(&EventDeliveryMode::Push) {
        Some(EventDeliveryMode::Push)
    } else {
        event
            .delivery
            .contains(&EventDeliveryMode::Poll)
            .then_some(EventDeliveryMode::Poll)
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginEventFilter {
    pub name: String,
    pub label: String,
}

/// Shared desktop/marketplace summary of one event a plugin publishes.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginEventSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    pub delivery: Option<EventDeliveryMode>,
    pub filters: Vec<PluginEventFilter>,
}

impl PluginEventSummary {
    pub fn from_definition(is_mcp: bool, event: &EventTypeDefinition) -> Self {
        Self {
            id: event.id.clone(),
            name: event.name.clone(),
            description: event.description.clone(),
            delivery: delivery_for_runtime(is_mcp, event),
            filters: event
                .filters
                .iter()
                .map(|field| PluginEventFilter {
                    name: field.name.clone(),
                    label: field.label.clone(),
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventOccurrence {
    pub id: String,
    pub event_type: String,
    pub type_version: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_at: Option<chrono::DateTime<chrono::FixedOffset>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<EventSubject>,
    #[serde(default)]
    pub data: Value,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventPollResponse {
    #[serde(default)]
    pub events: Vec<EventOccurrence>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub cursor_expired: bool,
    #[serde(default)]
    pub next_poll_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventSubscribeResponse {
    #[serde(default)]
    subscription_id: Option<String>,
}

#[derive(Deserialize)]
struct FilterValuesResponse {
    values: Vec<String>,
}

#[derive(Deserialize)]
struct PushedEvent {
    event: EventOccurrence,
}

async fn request<T: DeserializeOwned>(
    runtime: &McpRuntime,
    params: &McpConnectionParams,
    method: &str,
    body: Value,
    timeout: Duration,
) -> Result<T> {
    let raw = runtime
        .send_custom_request(params, method, Some(body), timeout)
        .await?;
    serde_json::from_value(raw).with_context(|| format!("invalid MCP {method} payload"))
}

/// Calls SEP-3415 `events/poll` for `event_type` from `cursor`; no cursor
/// asks for the server's current head (start from now).
pub async fn poll_events(
    runtime: &McpRuntime,
    params: &McpConnectionParams,
    event_type: &str,
    cursor: Option<&str>,
    limit: usize,
) -> Result<EventPollResponse> {
    let mut body = json!({ "eventType": event_type, "limit": limit });
    if let Some(cursor) = cursor {
        body["cursor"] = cursor.into();
    }
    request(runtime, params, "events/poll", body, EVENTS_POLL_TIMEOUT).await
}

/// Calls SEP-3415 `events/subscribe` for a push-capable event type. Returns
/// the subscription id, when the server issues one.
pub async fn subscribe_events(
    runtime: &McpRuntime,
    params: &McpConnectionParams,
    event_type: &str,
) -> Result<Option<String>> {
    let body = json!({ "eventType": event_type });
    let response: EventSubscribeResponse = request(
        runtime,
        params,
        "events/subscribe",
        body,
        EVENTS_SUB_TIMEOUT,
    )
    .await?;
    Ok(response.subscription_id)
}

/// Calls SEP-3415 `events/unsubscribe` when a push trigger goes away.
pub async fn unsubscribe_events(
    runtime: &McpRuntime,
    params: &McpConnectionParams,
    subscription_id: &str,
) -> Result<()> {
    let body = json!({ "subscriptionId": subscription_id });
    runtime
        .send_custom_request(params, "events/unsubscribe", Some(body), EVENTS_SUB_TIMEOUT)
        .await
        .map(|_| ())
}

/// Calls `events/filterValues` for a field's dynamic options.
pub async fn list_filter_values(
    runtime: &McpRuntime,
    params: &McpConnectionParams,
    event_type: &str,
    field: &str,
) -> Result<Vec<String>> {
    let body = json!({ "eventType": event_type, "field": field });
    let response: FilterValuesResponse = request(
        runtime,
        params,
        "events/filterValues",
        body,
        FILTER_VALUES_TIMEOUT,
    )
    .await?;
    Ok(response.values)
}

/// The occurrence carried by a `notifications/events/occurred` notification.
pub fn parse_pushed_occurrence(params: Value) -> Result<EventOccurrence> {
    Ok(serde_json::from_value::<PushedEvent>(params)
        .context("invalid MCP events push payload")?
        .event)
}
