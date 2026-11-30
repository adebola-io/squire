//! Loopback HTTP bridge for `squire action` invocations inside `shell`.

use super::tokens::{RecordAttachmentsOutcome, ShellCallToken, VerifyError};
use crate::{
    connections,
    plugins::{self, ActionInvokeError, ActionLookupError, PluginCatalog},
    state::AppState,
    tools::{recorder::clean_staging, AttachmentSlot},
    util::collapse_whitespace,
};
use axum::{
    body::Bytes,
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{fmt::Write as _, sync::Arc};

const HELP_MAX_BYTES: usize = 8 * 1024;
const DEFAULT_SEARCH_LIMIT: usize = 10;
const MAX_SEARCH_LIMIT: usize = 50;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/internal/action", post(handle_invoke))
        .route("/internal/action/query", post(handle_query))
}

#[derive(Deserialize)]
struct ActionInvokeRequest {
    action: String,
    #[serde(default)]
    args: Value,
    #[serde(default)]
    cwd: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum ActionQueryRequest {
    List {
        #[serde(default)]
        target: Option<String>,
    },
    Search {
        #[serde(default)]
        keywords: Vec<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    Help {
        target: String,
    },
    Signature {
        target: String,
    },
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
    signature: Option<String>,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            signature: None,
        }
    }

    fn with_signature(status: StatusCode, message: impl Into<String>, sig: &str) -> Self {
        Self {
            status,
            message: message.into(),
            signature: (!sig.is_empty()).then(|| sig.to_string()),
        }
    }
}

impl From<ActionLookupError> for ApiError {
    fn from(err: ActionLookupError) -> Self {
        match err {
            ActionLookupError::NotFound(msg) => Self::new(StatusCode::NOT_FOUND, msg),
            ActionLookupError::Disabled(msg) => Self::new(StatusCode::BAD_REQUEST, msg),
        }
    }
}

impl From<ActionInvokeError> for ApiError {
    fn from(err: ActionInvokeError) -> Self {
        match err {
            ActionInvokeError::Lookup(e) => e.into(),
            ActionInvokeError::Cancelled(msg) => Self::new(StatusCode::CONFLICT, msg),
            ActionInvokeError::TimedOut(msg) => Self::new(StatusCode::REQUEST_TIMEOUT, msg),
            ActionInvokeError::InvalidArgs { message, signature } => {
                Self::with_signature(StatusCode::BAD_REQUEST, message, &signature)
            }
            ActionInvokeError::AuthRequired { reason, .. } => {
                Self::new(StatusCode::UNAUTHORIZED, reason)
            }
            ActionInvokeError::Internal(e) => {
                Self::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
            }
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = json!({ "error": self.message });
        if let Some(sig) = self.signature {
            body["signature"] = Value::String(sig);
        }
        (self.status, Json(body)).into_response()
    }
}

fn verify_request(state: &AppState, headers: &HeaderMap) -> Result<Arc<ShellCallToken>, ApiError> {
    if headers.contains_key(header::ORIGIN) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Origin header is not allowed on internal action endpoints.",
        ));
    }
    let media_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .unwrap_or("")
        .trim();
    if !media_type.eq_ignore_ascii_case("application/json") {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/json.",
        ));
    }
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    state.shell.tokens().verify(auth).map_err(|err| match err {
        VerifyError::MissingOrInvalid => {
            ApiError::new(StatusCode::UNAUTHORIZED, "Invalid or missing action token.")
        }
        VerifyError::CallEnded => ApiError::new(
            StatusCode::CONFLICT,
            "The parent shell call has already ended.",
        ),
    })
}

async fn handle_invoke(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let token = verify_request(&state, &headers)?;
    let req: ActionInvokeRequest = serde_json::from_slice(&body).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Invalid JSON request body: {e}"),
        )
    })?;
    if let Some(run) = token.run.as_ref() {
        if let Some(refusal) =
            crate::routines::guard::refusal_for_plugin_action(&state, run, &req.action)
        {
            return Err(ApiError::new(StatusCode::FORBIDDEN, refusal));
        }
    }

    let make_invocation = |deadline| plugins::ActionInvocation {
        action_id: req.action.clone(),
        args: req.args.clone(),
        cwd: req.cwd.clone(),
        call_id: token.call_id.clone(),
        owner: token.owner.clone(),
        cancellation: token.cancellation.clone(),
        progress: token.progress.clone(),
        deadline,
    };

    let action_result = match plugins::invoke_action(&state, make_invocation(token.deadline)).await
    {
        Ok(result) => result,
        Err(ActionInvokeError::AuthRequired {
            plugin_id,
            plugin_name,
            kind,
            reason,
        }) => {
            let pause_guard = token.progress.begin_pause();
            let wait = crate::plugin_connections::await_reconnection(
                &state,
                &token.owner,
                &plugin_id,
                &plugin_name,
                kind,
                &reason,
                token.deadline,
                &token.cancellation,
            )
            .await;
            drop(pause_guard);
            if let Err(message) = wait {
                return Err(ApiError::new(StatusCode::UNAUTHORIZED, message));
            }
            // Give the retry a fresh per-action budget so time spent waiting
            // for reconnection does not starve the retried invocation.
            let retry_timeout = std::time::Duration::from_millis(
                state.config.settings.limits.action_max_runtime_ms.get(),
            );
            let retry_deadline = std::time::Instant::now()
                .checked_add(retry_timeout)
                .unwrap_or(token.deadline);
            plugins::invoke_action(&state, make_invocation(retry_deadline)).await?
        }
        Err(error) => return Err(error.into()),
    };

    map_action_result(&token, action_result).map(Json)
}

fn map_action_result(
    token: &ShellCallToken,
    mut action_result: plugins::PluginActionResult,
) -> Result<Value, ApiError> {
    let slots: Vec<AttachmentSlot> = action_result
        .attachment_staging
        .into_iter()
        .map(|staging| AttachmentSlot {
            staging,
            bytes: None,
        })
        .collect();

    if let Some(error_msg) = connections::result_error(&action_result.result) {
        clean_staging(&slots);
        return Err(ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error_msg));
    }

    let attachment_items = action_result
        .result
        .as_object_mut()
        .and_then(|o| o.remove("attachments"))
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();

    let mut dropped: Option<(&'static str, Vec<String>)> = None;
    if !attachment_items.is_empty() || !slots.is_empty() {
        if attachment_items.len() != slots.len() {
            clean_staging(&slots);
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!(
                    "Action returned {} attachments but {} staging slots.",
                    attachment_items.len(),
                    slots.len()
                ),
            ));
        }
        // The action already executed; never report an attachment cap or late
        // return as a failure, which would trick the model into retrying writes.
        match token.record_attachments(attachment_items.into_iter().zip(slots).collect()) {
            RecordAttachmentsOutcome::Recorded => {}
            RecordAttachmentsOutcome::LimitExceeded { dropped: list } => {
                dropped = Some(("attachment_limit", list));
            }
            RecordAttachmentsOutcome::ParentEnded { dropped: list } => {
                dropped = Some(("parent_ended", list));
            }
        }
    }

    let structured = action_result
        .result
        .get("structuredContent")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let mut body = json!({ "structuredContent": structured });
    if let Some((reason, list)) = dropped {
        body["droppedAttachments"] = json!(list);
        body["droppedReason"] = Value::String(reason.into());
    }
    Ok(body)
}

async fn handle_query(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    verify_request(&state, &headers)?;
    let req: ActionQueryRequest = serde_json::from_slice(&body).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Invalid JSON query request: {e}"),
        )
    })?;
    let catalog = plugins::catalog(&state).map_err(|e| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to load plugin catalog: {e:#}"),
        )
    })?;
    execute_query(&catalog, req).map(Json)
}

fn execute_query(catalog: &PluginCatalog, req: ActionQueryRequest) -> Result<Value, ApiError> {
    match req {
        ActionQueryRequest::List { target } => {
            Ok(json!({ "text": format_list(catalog, target.as_deref())? }))
        }
        ActionQueryRequest::Search { keywords, limit } => {
            let trimmed: Vec<&str> = keywords
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();
            if trimmed.is_empty() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Provide at least one search keyword.",
                ));
            }
            Ok(json!({ "text": format_search(catalog, &trimmed, limit) }))
        }
        ActionQueryRequest::Help { target } => {
            Ok(json!({ "text": format_help(catalog, &target)? }))
        }
        ActionQueryRequest::Signature { target } => {
            let (_, action) = plugins::lookup_enabled_action(catalog, &target)?;
            Ok(json!({ "signature": plugins::action_signature(&action.input_schema).text }))
        }
    }
}

fn format_list(catalog: &PluginCatalog, target: Option<&str>) -> Result<String, ActionLookupError> {
    let mut out = String::new();
    if let Some(plugin_id) = target.map(str::trim).filter(|s| !s.is_empty()) {
        let plugin = plugins::lookup_enabled_plugin(catalog, plugin_id)?;
        let actions: Vec<_> = plugin.actions.iter().filter(|a| a.enabled).collect();
        if actions.is_empty() {
            return Ok(format!("Plugin `{plugin_id}` has no enabled actions.\n"));
        }
        for a in actions {
            let desc = collapse_whitespace(&a.description);
            let _ = writeln!(
                out,
                "{}.{}{}{desc}",
                plugin.id,
                a.name,
                if desc.is_empty() { "" } else { "  " }
            );
        }
        return Ok(out);
    }

    let mut plugins_list: Vec<_> = catalog
        .index
        .plugins
        .iter()
        .filter(|p| p.enabled)
        .filter_map(|p| {
            let count = p.actions.iter().filter(|a| a.enabled).count();
            (count > 0).then_some((p, count))
        })
        .collect();
    plugins_list.sort_by(|(a, _), (b, _)| a.id.cmp(&b.id));
    if plugins_list.is_empty() {
        return Ok("No enabled plugins with actions.\n".into());
    }
    for (p, count) in plugins_list {
        let noun = if count == 1 { "action" } else { "actions" };
        let desc = collapse_whitespace(&p.description);
        let _ = writeln!(
            out,
            "{}  ({count} {noun}){}{desc}",
            p.id,
            if desc.is_empty() { "" } else { "  " }
        );
    }
    Ok(out)
}

fn format_search(catalog: &PluginCatalog, keywords: &[&str], limit: Option<usize>) -> String {
    let intents = plugins::search_action_intents(keywords);
    if intents.is_empty() {
        return "No matching actions.\n".into();
    }
    let response = plugins::search_actions_in_catalog(
        catalog,
        &intents,
        limit
            .unwrap_or(DEFAULT_SEARCH_LIMIT)
            .clamp(1, MAX_SEARCH_LIMIT),
    );
    if response.matches.is_empty() {
        return "No matching actions.\n".into();
    }
    let mut out = String::new();
    for item in &response.matches {
        let desc = collapse_whitespace(&item.description);
        let _ = writeln!(
            out,
            "{}{}{desc}",
            item.name,
            if desc.is_empty() { "" } else { "  " }
        );
        if !item.args.is_empty() {
            let _ = writeln!(out, "  args: {}", item.args);
        }
    }
    if response.has_more {
        let _ = writeln!(
            out,
            "\nShowing {} of {} matching actions.",
            response.matches.len(),
            response.total
        );
    }
    out
}

fn format_help(catalog: &PluginCatalog, target: &str) -> Result<String, ActionLookupError> {
    let (plugin, action) = plugins::lookup_enabled_action(catalog, target)?;
    let sig = plugins::action_signature(&action.input_schema).text;
    let mut out = format!("{}.{}\n", plugin.id, action.name);
    if !action.description.trim().is_empty() {
        let _ = writeln!(out, "\n{}", action.description.trim());
    }
    if !sig.is_empty() {
        let _ = writeln!(out, "\nargs: {sig}");
    }
    if let Ok(pretty) = serde_json::to_string_pretty(&*action.input_schema) {
        let _ = writeln!(out, "\nschema:\n{pretty}");
    }
    if out.len() <= HELP_MAX_BYTES {
        return Ok(out);
    }
    const NOTICE: &str = "\n… [help output truncated at 8 KiB]\n";
    let mut end = HELP_MAX_BYTES.saturating_sub(NOTICE.len()).min(out.len());
    while end > 0 && !out.is_char_boundary(end) {
        end -= 1;
    }
    out.truncate(end);
    out.push_str(NOTICE);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        jobs::{ActionProgress, JobOwner},
        plugins::test_fixtures::{action, catalog, plugin},
        shell::tokens::TokenRegistry,
    };
    use std::time::{Duration, Instant};
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;

    fn sample_catalog() -> PluginCatalog {
        catalog(vec![
            plugin(
                "gmail",
                "Gmail",
                "Email access",
                true,
                vec![
                    action(
                        "gmail",
                        "search_messages",
                        "Search Gmail messages",
                        false,
                        json!({
                            "type": "object",
                            "properties": { "query": { "type": "string" }, "cwd": { "type": "string" } },
                            "required": ["query"]
                        }),
                    ),
                    action(
                        "gmail",
                        "big_help",
                        "Oversized help test",
                        true,
                        json!({
                            "type": "object",
                            "description": "x".repeat(12_000),
                            "properties": { "a": { "type": "string" } }
                        }),
                    ),
                ],
            ),
            plugin("disabled_plug", "Disabled", "Off", false, vec![]),
        ])
    }

    #[test]
    fn query_list_search_help_and_8k_cap() {
        let catalog = sample_catalog();
        let list_all = execute_query(&catalog, ActionQueryRequest::List { target: None }).unwrap();
        assert!(list_all["text"]
            .as_str()
            .unwrap()
            .contains("gmail  (2 actions)"));
        assert!(!list_all["text"].as_str().unwrap().contains("disabled_plug"));

        let list_one = execute_query(
            &catalog,
            ActionQueryRequest::List {
                target: Some("gmail".into()),
            },
        )
        .unwrap();
        let text = list_one["text"].as_str().unwrap();
        assert!(text.contains("gmail.search_messages  Search Gmail messages"));
        assert!(text.contains("gmail.big_help  Oversized help test"));
        assert!(!text.contains("[read]") && !text.contains("[write]"));

        let search = execute_query(
            &catalog,
            ActionQueryRequest::Search {
                keywords: vec!["gmail".into(), "messages".into()],
                limit: None,
            },
        )
        .unwrap();
        let search_text = search["text"].as_str().unwrap();
        assert!(search_text.contains("gmail.search_messages  Search Gmail messages"));
        assert!(!search_text.contains("[read]") && !search_text.contains("[write]"));
        assert!(search_text.contains("args:"));

        let help = execute_query(
            &catalog,
            ActionQueryRequest::Help {
                target: "gmail.big_help".into(),
            },
        )
        .unwrap();
        let help_str = help["text"].as_str().unwrap();
        assert!(help_str.len() <= HELP_MAX_BYTES && help_str.contains("truncated at 8 KiB"));

        let missing = execute_query(
            &catalog,
            ActionQueryRequest::Help {
                target: "gmail.nope".into(),
            },
        )
        .unwrap_err();
        assert_eq!(missing.status, StatusCode::NOT_FOUND);
    }

    #[test]
    fn map_action_result_maps_validation_errors_attachments_and_dropped_files() {
        let registry = Arc::new(TokenRegistry::default());
        let guard = registry
            .mint(
                JobOwner::Conversation("c1".into()),
                CancellationToken::new(),
                ActionProgress::default(),
                Instant::now() + Duration::from_secs(60),
                "call-1".into(),
                None,
            )
            .unwrap();
        let token = registry
            .verify(Some(&format!("Bearer {}", guard.secret())))
            .unwrap();

        let runtime_err = plugins::PluginActionResult {
            result: connections::error_result("upstream failure"),
            attachment_staging: vec![],
        };
        let err = map_action_result(&token, runtime_err).unwrap_err();
        assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);

        let staging_path = TempDir::new().unwrap().keep();
        let with_att = plugins::PluginActionResult {
            result: json!({
                "structuredContent": { "ok": true },
                "attachments": [{ "path": "/tmp/shot.png", "mimeType": "image/png" }]
            }),
            attachment_staging: vec![Some(staging_path.clone())],
        };
        let ok = map_action_result(&token, with_att).unwrap();
        assert_eq!(ok["structuredContent"], json!({ "ok": true }));
        assert!(ok.get("droppedAttachments").is_none());

        // Exceeding MAX_ATTACHMENTS still succeeds (200) and reports dropped attachments.
        let overflow_items: Vec<Value> = (0..connections::MAX_ATTACHMENTS)
            .map(|i| json!({ "path": format!("/tmp/extra{i}.png"), "mimeType": "image/png" }))
            .collect();
        let overflow_res = plugins::PluginActionResult {
            result: json!({
                "structuredContent": { "sent": true },
                "attachments": overflow_items,
            }),
            attachment_staging: vec![None; connections::MAX_ATTACHMENTS],
        };
        let overflow_ok = map_action_result(&token, overflow_res).unwrap();
        assert_eq!(overflow_ok["structuredContent"], json!({ "sent": true }));
        assert_eq!(
            overflow_ok["droppedAttachments"].as_array().unwrap().len(),
            connections::MAX_ATTACHMENTS
        );
        assert_eq!(overflow_ok["droppedReason"], "attachment_limit");

        assert_eq!(guard.finish_and_drain().len(), 1);
        let _ = std::fs::remove_dir_all(&staging_path);

        let late_path = TempDir::new().unwrap().keep();
        let late_att = plugins::PluginActionResult {
            result: json!({
                "structuredContent": { "ok": true },
                "attachments": [{ "path": "/tmp/late.png", "mimeType": "image/png" }]
            }),
            attachment_staging: vec![Some(late_path.clone())],
        };
        let late_ok = map_action_result(&token, late_att).unwrap();
        assert_eq!(
            late_ok["droppedAttachments"],
            json!(["/tmp/late.png (image/png)"])
        );
        assert_eq!(late_ok["droppedReason"], "parent_ended");
        assert!(!late_path.exists());
    }

    #[tokio::test]
    async fn http_guards_reject_origin_403_bad_content_type_415_unknown_401_and_ended_409() {
        let (_dir, state) = crate::state::test_state();

        let guard = state
            .shell
            .tokens()
            .mint(
                JobOwner::Conversation("c1".into()),
                CancellationToken::new(),
                ActionProgress::default(),
                Instant::now() + Duration::from_secs(60),
                "call-guard".into(),
                None,
            )
            .unwrap();
        let bearer = format!("Bearer {}", guard.secret());

        let mut headers = HeaderMap::new();
        headers.insert(header::ORIGIN, "https://evil.example".parse().unwrap());
        headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        headers.insert(header::AUTHORIZATION, bearer.parse().unwrap());
        assert_eq!(
            verify_request(&state, &headers).err().map(|e| e.status),
            Some(StatusCode::FORBIDDEN)
        );

        headers.remove(header::ORIGIN);
        headers.remove(header::CONTENT_TYPE);
        assert_eq!(
            verify_request(&state, &headers).err().map(|e| e.status),
            Some(StatusCode::UNSUPPORTED_MEDIA_TYPE)
        );

        headers.insert(
            header::CONTENT_TYPE,
            "application/json; charset=utf-8".parse().unwrap(),
        );
        headers.insert(header::AUTHORIZATION, "Bearer nope".parse().unwrap());
        assert_eq!(
            verify_request(&state, &headers).err().map(|e| e.status),
            Some(StatusCode::UNAUTHORIZED)
        );

        headers.insert(header::AUTHORIZATION, bearer.parse().unwrap());
        assert!(verify_request(&state, &headers).is_ok());

        let _ = guard.finish_and_drain();
        assert_eq!(
            verify_request(&state, &headers).err().map(|e| e.status),
            Some(StatusCode::CONFLICT)
        );
    }
}
