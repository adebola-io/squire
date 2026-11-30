//! Loopback MCP server through which an ACP agent reaches Squire's tools.
//!
//! Each live session has its own route and bearer token, bound to its
//! Conversation. A tool runs only while that Conversation has a turn in
//! progress, is recorded like a native tool call, and is preceded in the
//! transcript by whatever the agent said before calling it.

use super::client::{SessionEvent, TurnOutput};
use crate::{
    agent::tools as agent_tools,
    conversations::{self, events, NewToolCall},
    jobs::JobOwner,
    providers::types::{ContentPart, ModelRef},
    state::AppState,
    tools::{self, recorder::CallRecorder, AGENT_NATIVE_TOOLS},
};
use anyhow::{Context, Result};
use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use base64::Engine;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Instant,
};
use subtle::ConstantTimeEq;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// The tool that returns the bootstrap context the agent is told to load first.
pub const BOOTSTRAP_TOOL: &str = "squire_context";

/// The MCP protocol version this server speaks.
const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

/// Every tool the bridge exposes, in listing order.
pub fn tool_names() -> Vec<&'static str> {
    std::iter::once(BOOTSTRAP_TOOL)
        .chain(AGENT_NATIVE_TOOLS.iter().copied())
        .collect()
}

/// The turn a Conversation is running, as the bridge needs it.
pub struct ActiveTurn {
    pub model: ModelRef,
    pub cancel: CancellationToken,
    /// The model call this turn's messages are recorded against.
    pub model_call: i64,
    pub events: mpsc::UnboundedSender<SessionEvent>,
    /// Present when this execution is a routine run (or its reopened job wake).
    pub run: Option<crate::routines::types::RunContext>,
}

pub struct McpRoute {
    pub id: String,
    token: String,
    conversation_id: String,
    turn: Mutex<Option<Arc<ActiveTurn>>>,
}

impl McpRoute {
    pub fn url(&self, web_port: u16) -> String {
        format!("http://127.0.0.1:{web_port}/internal/acp/mcp/{}", self.id)
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn begin_turn(&self, turn: ActiveTurn) {
        *self.turn.lock().unwrap() = Some(Arc::new(turn));
    }

    pub fn end_turn(&self) {
        *self.turn.lock().unwrap() = None;
    }

    fn active_turn(&self) -> Option<Arc<ActiveTurn>> {
        self.turn.lock().unwrap().clone()
    }
}

#[derive(Default)]
pub struct McpBridge {
    routes: Mutex<HashMap<String, Arc<McpRoute>>>,
}

impl McpBridge {
    pub fn register(&self, conversation_id: &str) -> Result<Arc<McpRoute>> {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).context("Failed to generate an MCP session token")?;
        let route = Arc::new(McpRoute {
            id: uuid::Uuid::new_v4().simple().to_string(),
            token: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret),
            conversation_id: conversation_id.to_string(),
            turn: Mutex::new(None),
        });
        self.routes
            .lock()
            .unwrap()
            .insert(route.id.clone(), route.clone());
        Ok(route)
    }

    pub fn unregister(&self, route_id: &str) {
        self.routes.lock().unwrap().remove(route_id);
    }

    fn verify(&self, route_id: &str, authorization: Option<&str>) -> Option<Arc<McpRoute>> {
        let route = self.routes.lock().unwrap().get(route_id)?.clone();
        let presented = authorization?.strip_prefix("Bearer ")?;
        bool::from(presented.as_bytes().ct_eq(route.token.as_bytes())).then_some(route)
    }
}

pub fn router() -> Router<AppState> {
    Router::new().route("/internal/acp/mcp/:route_id", post(handle_rpc))
}

async fn handle_rpc(
    State(state): State<AppState>,
    Path(route_id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Response {
    let authorization = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    let Some(route) = state.acp.mcp_bridge.verify(&route_id, authorization) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response();
    };

    let Some(id) = payload.get("id").cloned() else {
        // Notifications need no reply.
        return StatusCode::ACCEPTED.into_response();
    };
    let method = payload
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = payload.get("params").cloned().unwrap_or(Value::Null);
    let response = match method {
        "initialize" => rpc_result(
            id,
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "squire", "version": env!("CARGO_PKG_VERSION") }
            }),
        ),
        "ping" => rpc_result(id, json!({})),
        "tools/list" => rpc_result(id, json!({ "tools": tool_schemas() })),
        "resources/list" => rpc_result(id, json!({ "resources": [] })),
        "prompts/list" => rpc_result(id, json!({ "prompts": [] })),
        "tools/call" => rpc_result(id, call_tool(&state, &route, &params).await),
        _ => rpc_error(id, -32601, format!("Method not found: {method}")),
    };
    Json(response).into_response()
}

fn tool_schemas() -> Vec<Value> {
    let native = AGENT_NATIVE_TOOLS.iter().map(|name| {
        let def = tools::definition(name).expect("every agent-native tool is defined");
        json!({
            "name": def.name,
            "description": def.description(),
            "inputSchema": Value::Object(def.agent_schema()),
        })
    });
    std::iter::once(json!({
        "name": BOOTSTRAP_TOOL,
        "description": "Return Squire's context for this conversation: visible workspace roots, installed skills, available Plugin Actions, background job guidance and the user's preferences.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "task": { "type": "string", "description": "Optional summary of the current task, used to rank Plugin Actions." }
            },
            "required": []
        }
    }))
    .chain(native)
    .collect()
}

async fn call_tool(state: &AppState, route: &McpRoute, params: &Value) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return mcp_text("Missing tool name", true);
    };
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if name == BOOTSTRAP_TOOL {
        let task = args.get("task").and_then(Value::as_str).unwrap_or_default();
        return match tools::bootstrap_context(state, task) {
            Ok(context) => mcp_text(&context.to_string(), false),
            Err(error) => mcp_text(&format!("{error:#}"), true),
        };
    }
    if !AGENT_NATIVE_TOOLS.contains(&name) {
        return mcp_text(&format!("Unknown or disallowed Squire tool: {name}"), true);
    }
    let Some(turn) = route.active_turn() else {
        return mcp_text("No turn is in progress for this conversation.", true);
    };
    if turn.cancel.is_cancelled() {
        return mcp_text("The user stopped this turn.", true);
    }
    match run_tool(state, &route.conversation_id, &turn, name, args).await {
        Ok(result) => result,
        Err(error) => mcp_text(&format!("{error:#}"), true),
    }
}

async fn run_tool(
    state: &AppState,
    conversation_id: &str,
    turn: &ActiveTurn,
    name: &str,
    args: Value,
) -> Result<Value> {
    // The step's message carries what the agent said before this call, so the
    // transcript keeps the order the agent worked in.
    let (reply, said) = oneshot::channel();
    turn.events
        .send(SessionEvent::Flush(reply))
        .ok()
        .context("The agent session ended.")?;
    let said = said.await.context("The agent session ended.")?;

    let meta = agent_tools::metadata(state, name, &args);
    let call = NewToolCall {
        call_id: format!("acp_{}", uuid::Uuid::new_v4().simple()),
        tool: name.to_string(),
        label: meta.label,
        plugin_id: meta.plugin_id,
        action: meta.action,
        args: args.clone(),
        mutative: meta.mutative,
    };
    let step = conversations::append_assistant(
        state,
        conversation_id,
        &turn.model,
        &output_parts(said),
        None,
        &[call],
        turn.model_call,
    )?;
    let record = step
        .tool_calls
        .first()
        .cloned()
        .context("The recorded tool call is missing")?;
    events::message_appended(state, conversation_id, &step.id, "assistant");

    let recorder = CallRecorder::Conversation {
        conversation: conversation_id,
        call: &record,
    };
    recorder.start(state)?;
    events::tool_started(state, conversation_id, &record);
    let started = Instant::now();
    let produced = if args.is_object() {
        tools::execute(
            state,
            JobOwner::Conversation(conversation_id.to_string()),
            &record.id,
            name,
            args,
            turn.cancel.clone(),
            turn.run.clone(),
        )
        .await
    } else {
        tools::ProducedResult::error("Tool arguments must be a JSON object.")
    };
    let prepared = recorder.finish(state, produced, started.elapsed().as_millis() as i64)?;
    events::conversation_updated(state, conversation_id);
    let is_error = crate::connections::result_error(&prepared.result).is_some();
    Ok(mcp_text(
        &agent_tools::render_for_model(&prepared.result),
        is_error,
    ))
}

/// Message parts for output the agent produced: its reasoning, then its text.
pub fn output_parts(output: TurnOutput) -> Vec<ContentPart> {
    let mut parts = Vec::new();
    if !output.reasoning.trim().is_empty() {
        parts.push(ContentPart::Reasoning {
            opaque: Value::Null,
            text: Some(output.reasoning),
        });
    }
    if !output.text.trim().is_empty() {
        parts.push(ContentPart::Text { text: output.text });
    }
    parts
}

fn mcp_text(text: &str, is_error: bool) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error,
    })
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: Value, code: i32, message: String) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}
