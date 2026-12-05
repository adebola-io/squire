//! ACP client for one agent process, on the official `agent-client-protocol` SDK.

use super::{
    mcp_bridge,
    policy::{McpEndpoint, PreparedLaunch},
    types::{
        AcpAuthMethod, AcpCapabilities, AcpDriver, AdapterInfo, DiscoveredAcpModel,
        DiscoveredOptions,
    },
};
use crate::providers::types::Usage;
use agent_client_protocol::{
    schema::ProtocolVersion,
    v1::{self, schema},
    Agent, ByteStreams, Client, JsonRpcRequest,
};
use anyhow::{Context, Result};
use serde_json::{json, Map, Value};
use std::{
    collections::VecDeque,
    fmt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::{mpsc, oneshot},
};
use tokio_util::{
    compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt},
    sync::CancellationToken,
};

/// JSON-RPC error code ACP defines for "authentication required".
const AUTH_REQUIRED_CODE: i32 = -32000;

/// An ACP error response, keeping its JSON-RPC code and the agent's own
/// `data`, whose shape varies by agent.
#[derive(Debug)]
pub struct AcpRpcError {
    code: i32,
    message: String,
    data: Option<Value>,
}

impl From<agent_client_protocol::Error> for AcpRpcError {
    fn from(error: agent_client_protocol::Error) -> Self {
        Self {
            code: i32::from(error.code),
            message: error.to_string(),
            data: error.data.clone(),
        }
    }
}

impl fmt::Display for AcpRpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AcpRpcError {}

pub fn is_auth_required(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<AcpRpcError>()
        .is_some_and(|rpc| rpc.code == AUTH_REQUIRED_CODE)
}

/// The agent's own `data` on an ACP error response, when the error was one.
pub fn error_data(error: &anyhow::Error) -> Option<&Value> {
    error.downcast_ref::<AcpRpcError>()?.data.as_ref()
}

pub struct SessionOpened {
    pub session_id: String,
    pub options: DiscoveredOptions,
}

/// How a session opens: fresh, picking up a stored agent session, or as a
/// copy of another one.
#[derive(Clone, Copy)]
pub enum SessionOpen<'a> {
    New,
    Resume(&'a str),
    Load(&'a str),
    Fork(&'a str),
}

/// What a session is opened with. Antigravity's launch files carry its
/// configuration, so it takes an empty setup; Claude Code is configured by
/// the request itself.
pub struct AcpSessionSetup<'a> {
    pub driver: AcpDriver,
    /// What the adapter said it accepts, which decides what is sent.
    pub capabilities: AcpCapabilities,
    /// The live session's route; `None` for a probe.
    pub mcp: Option<McpEndpoint<'a>>,
    pub additional_directories: Vec<PathBuf>,
    /// The prompt appended to the agent's own instructions.
    pub system_prompt: Option<String>,
}

impl AcpSessionSetup<'_> {
    fn mcp_servers(&self) -> Vec<schema::McpServer> {
        let Some(mcp) = &self.mcp else {
            return Vec::new();
        };
        vec![schema::McpServer::Http(
            schema::McpServerHttp::new("squire", mcp.url).headers(vec![schema::HttpHeader::new(
                "Authorization",
                format!("Bearer {}", mcp.token),
            )]),
        )]
    }

    fn system_prompt(&self) -> Option<schema::SystemPrompt> {
        let text = self.system_prompt.as_deref()?;
        Some(schema::SystemPrompt::new(vec![schema::ContentBlock::Text(
            schema::TextContent::new(text),
        )]))
    }

    /// Claude Code's isolation (plan 048, D6). The adapter applies these after
    /// its own defaults, so they win: no built-in tools, no settings files, MCP
    /// servers only from this session, no plugins or skills, no bypass mode.
    fn meta(&self) -> Option<schema::Meta> {
        (self.driver == AcpDriver::ClaudeAgent).then(|| {
            let mut meta = Map::new();
            meta.insert(
                "claudeCode".into(),
                json!({
                    "options": {
                        "tools": [],
                        "settingSources": [],
                        "strictMcpConfig": true,
                        "plugins": [],
                        "skills": [],
                        "allowDangerouslySkipPermissions": false
                    }
                }),
            );
            meta
        })
    }
}

pub struct PromptResult {
    pub stop_reason: &'static str,
    pub usage: Option<Usage>,
}

impl PromptResult {
    pub fn cancelled(&self) -> bool {
        self.stop_reason == "cancelled"
    }
}

/// What a turn produced so far.
#[derive(Default)]
pub struct TurnOutput {
    pub text: String,
    pub reasoning: String,
}

/// Everything a live session's event pump handles, in order. Agent updates
/// are sent from the SDK's single dispatch loop before the response that
/// follows them resolves, so a marker sent once a prompt resolves is queued
/// after every update the agent sent for it.
pub enum SessionEvent {
    ThoughtDelta(String),
    TextDelta(String),
    OptionsUpdated(DiscoveredOptions),
    TitleUpdated(String),
    Disconnected(String),
    /// A turn begins: output from here on belongs to it.
    TurnStarted,
    /// Hand over the output so far and keep the turn open (a tool step).
    Flush(oneshot::Sender<TurnOutput>),
    /// Hand over the rest of the output and close the turn.
    TurnFinished(oneshot::Sender<TurnOutput>),
}

/// How many of the agent's last stderr lines a startup failure reports.
const STDERR_TAIL_LINES: usize = 8;

/// The agent's most recent stderr lines, kept to explain a crash.
#[derive(Default)]
struct StderrLog {
    lines: Mutex<VecDeque<String>>,
    /// Cancelled once stderr reaches its end.
    closed: CancellationToken,
}

/// A running agent process and its ACP connection. Dropping it stops both.
pub struct AcpClientHandle {
    cx: v1::ConnectionTo<Agent>,
    stop: CancellationToken,
    stderr: Arc<StderrLog>,
}

impl AcpClientHandle {
    pub async fn spawn(
        launch: PreparedLaunch,
        events: mpsc::UnboundedSender<SessionEvent>,
    ) -> Result<Self> {
        let driver = launch.driver;
        let PreparedLaunch {
            command,
            args,
            env,
            env_remove,
            cwd,
            session_dir,
            media_dir,
            ..
        } = launch;
        let mut cmd = Command::new(&command);
        cmd.args(&args)
            .envs(&env)
            .current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for name in &env_remove {
            cmd.env_remove(name);
        }
        let mut wrap = process_wrap::tokio::CommandWrap::from(cmd);
        #[cfg(unix)]
        wrap.wrap(process_wrap::tokio::ProcessGroup::leader());
        #[cfg(windows)]
        {
            wrap.wrap(process_wrap::tokio::CreationFlags(
                windows::Win32::System::Threading::CREATE_NO_WINDOW,
            ));
            wrap.wrap(process_wrap::tokio::JobObject);
            wrap.wrap(process_wrap::tokio::KillOnDrop);
        }
        let mut child = wrap
            .spawn()
            .with_context(|| format!("Failed to start the ACP adapter `{}`", command.display()))?;
        let stdin = child.stdin().take().expect("stdin is piped");
        let stdout = child.stdout().take().expect("stdout is piped");
        let stderr = child.stderr().take().expect("stderr is piped");
        let label = command.display().to_string();
        let stderr_log = Arc::new(StderrLog::default());
        let log = stderr_log.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                tracing::debug!(target: "squire_acp::stderr", adapter = %label, "{line}");
                let mut tail = log.lines.lock().unwrap();
                if tail.len() == STDERR_TAIL_LINES {
                    tail.pop_front();
                }
                tail.push_back(line.to_string());
            }
            log.closed.cancel();
        });

        let stop = CancellationToken::new();
        let (connected, connection) = oneshot::channel();
        let updates = events.clone();
        let stopped = stop.clone();
        tokio::spawn(async move {
            // Keep `session_dir` alive until the child has been killed and
            // exited so Windows does not fail cleanup with a sharing violation.
            let _session_dir = session_dir;
            let transport = ByteStreams::new(stdin.compat_write(), stdout.compat());
            let run = Client
                .v1()
                .name("squire-acp-client")
                .on_receive_notification(
                    async move |notification: schema::SessionNotification,
                                _cx: v1::ConnectionTo<Agent>| {
                        forward_session_update(notification, &updates);
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .on_receive_request(
                    async move |request: schema::RequestPermissionRequest,
                                responder: v1::Responder<schema::RequestPermissionResponse>,
                                _cx: v1::ConnectionTo<Agent>| {
                        responder.respond(answer_permission(driver, media_dir.as_deref(), &request))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(transport, async move |cx: v1::ConnectionTo<Agent>| {
                    let _ = connected.send(cx.clone());
                    // A clean EOF from the agent does not end the connection by
                    // itself; stop on it so a crashed agent is noticed.
                    tokio::select! {
                        () = cx.incoming_closed() => {}
                        () = stopped.cancelled() => {}
                    }
                    Ok(())
                })
                .await;
            let reason = match run {
                Ok(()) => "The agent process ended.".to_string(),
                Err(error) => format!("The ACP connection failed: {error}"),
            };
            let _ = events.send(SessionEvent::Disconnected(reason));
            let _ = Box::into_pin(child.kill()).await;
            drop(child);
        });

        let cx = connection
            .await
            .context("The ACP adapter exited before its connection started")?;
        Ok(Self {
            cx,
            stop,
            stderr: stderr_log,
        })
    }

    /// The agent's last stderr lines. A process that just died may still be
    /// flushing them, so this waits briefly for stderr to close.
    pub async fn stderr_tail(&self) -> String {
        let _ =
            tokio::time::timeout(Duration::from_millis(500), self.stderr.closed.cancelled()).await;
        let lines = self.stderr.lines.lock().unwrap();
        lines
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n")
    }

    async fn request<Req: JsonRpcRequest>(&self, request: Req) -> Result<Req::Response> {
        Ok(self
            .cx
            .send_request(request)
            .block_task()
            .await
            .map_err(AcpRpcError::from)?)
    }

    pub async fn initialize(&self) -> Result<AdapterInfo> {
        let request = schema::InitializeRequest::new(ProtocolVersion::V1)
            .client_capabilities(schema::ClientCapabilities::default())
            .client_info(schema::Implementation::new(
                "Squire",
                env!("CARGO_PKG_VERSION"),
            ));
        Ok(adapter_info(self.request(request).await?))
    }

    pub async fn authenticate(&self, method_id: &str) -> Result<()> {
        self.request(schema::AuthenticateRequest::new(method_id.to_string()))
            .await?;
        Ok(())
    }

    pub async fn logout(&self) -> Result<()> {
        self.request(schema::LogoutRequest::new()).await?;
        Ok(())
    }

    /// Opens a session with what `setup` gives the agent. A fresh session
    /// without a Squire MCP route has no tools at all, which is what a probe
    /// wants: it learns the models and sign-in state without acting.
    pub async fn open_session(
        &self,
        how: SessionOpen<'_>,
        cwd: &Path,
        setup: &AcpSessionSetup<'_>,
    ) -> Result<SessionOpened> {
        let cwd = cwd.to_path_buf();
        let mcp_servers = setup.mcp_servers();
        let additional_directories = if setup.capabilities.additional_directories {
            setup.additional_directories.clone()
        } else {
            Vec::new()
        };
        let system_prompt = setup
            .capabilities
            .system_prompt
            .then(|| setup.system_prompt())
            .flatten();
        let meta = setup.meta();
        let (session_id, options) = match how {
            SessionOpen::New => {
                let mut request = schema::NewSessionRequest::new(cwd);
                request.mcp_servers = mcp_servers;
                request.additional_directories = additional_directories;
                request.system_prompt = system_prompt;
                request.meta = meta;
                let response = self.request(request).await?;
                (response.session_id.0.to_string(), response.config_options)
            }
            SessionOpen::Resume(id) => {
                let mut request = schema::ResumeSessionRequest::new(id.to_string(), cwd);
                request.mcp_servers = mcp_servers;
                request.additional_directories = additional_directories;
                request.system_prompt = system_prompt;
                request.meta = meta;
                (id.to_string(), self.request(request).await?.config_options)
            }
            SessionOpen::Load(id) => {
                let mut request = schema::LoadSessionRequest::new(id.to_string(), cwd);
                request.mcp_servers = mcp_servers;
                request.additional_directories = additional_directories;
                request.system_prompt = system_prompt;
                request.meta = meta;
                (id.to_string(), self.request(request).await?.config_options)
            }
            SessionOpen::Fork(id) => {
                let mut request = schema::ForkSessionRequest::new(id.to_string(), cwd);
                request.mcp_servers = mcp_servers;
                request.additional_directories = additional_directories;
                request.system_prompt = system_prompt;
                request.meta = meta;
                let response = self.request(request).await?;
                (response.session_id.0.to_string(), response.config_options)
            }
        };
        Ok(SessionOpened {
            session_id,
            options: extract_options(options),
        })
    }

    /// Removes the agent's own stored copy of a session, when it can.
    pub async fn delete_session(&self, session_id: &str) -> Result<()> {
        self.request(schema::DeleteSessionRequest::new(session_id.to_string()))
            .await?;
        Ok(())
    }

    pub async fn set_config_option(
        &self,
        session_id: &str,
        config_id: &str,
        value: &str,
    ) -> Result<DiscoveredOptions> {
        let request = schema::SetSessionConfigOptionRequest::new(
            session_id.to_string(),
            config_id.to_string(),
            schema::SessionConfigOptionValue::ValueId {
                value: schema::SessionConfigValueId::new(value.to_string()),
            },
        );
        let response = self.request(request).await?;
        Ok(extract_options(Some(response.config_options)))
    }

    pub async fn prompt(
        &self,
        session_id: &str,
        blocks: Vec<schema::ContentBlock>,
    ) -> Result<PromptResult> {
        let response = self
            .request(schema::PromptRequest::new(session_id.to_string(), blocks))
            .await?;
        Ok(prompt_result(response))
    }

    pub fn cancel(&self, session_id: &str) {
        let _ = self
            .cx
            .send_notification(schema::CancelNotification::new(session_id.to_string()));
    }

    /// Ends the connection and the agent process.
    pub fn shutdown(&self) {
        self.stop.cancel();
    }
}

impl Drop for AcpClientHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Antigravity asks before every MCP tool call, Squire's included, even with
/// `mcp(squire/*)` allowed. Claude Code asks before whatever it would run.
/// A call to one of Squire's own tools is allowed once; the bridge still
/// checks the session's token and turn. Every other request is refused.
///
/// The decision rests on `toolCall.name` alone: the title, `_meta` and raw
/// input can all be controlled by whatever produced the call.
///
/// The one exception is Antigravity reading a tool image it saved because it
/// was too large to pass inline (`media_dir`): that read is allowed once
/// when every path the request names resolves to such a file.
fn answer_permission(
    driver: AcpDriver,
    media_dir: Option<&Path>,
    request: &schema::RequestPermissionRequest,
) -> schema::RequestPermissionResponse {
    let name = request.tool_call.fields.name.as_deref();
    if name.is_none() {
        tracing::warn!(target: "squire_acp", "Permission request without a tool name: {request:?}");
    }
    let ours = name.is_some_and(|name| is_squire_tool(driver, name))
        || (driver == AcpDriver::Antigravity
            && matches!(name, Some("read_file" | "view_file"))
            && media_dir.is_some_and(|dir| reads_offloaded_media(dir, request)));
    let outcome = request
        .options
        .iter()
        .find(|option| {
            if ours {
                matches!(option.kind, schema::PermissionOptionKind::AllowOnce)
            } else {
                matches!(
                    option.kind,
                    schema::PermissionOptionKind::RejectOnce
                        | schema::PermissionOptionKind::RejectAlways
                )
            }
        })
        .map_or(schema::RequestPermissionOutcome::Cancelled, |option| {
            schema::RequestPermissionOutcome::Selected(schema::SelectedPermissionOutcome::new(
                option.option_id.clone(),
            ))
        });
    schema::RequestPermissionResponse::new(outcome)
}

/// Whether every path a read request names, as the agent asked for it and as
/// it resolved it, is a file Antigravity saved for a tool result:
/// `<media_dir>/<session>/.system_generated/steps/<step>/media_<n>.<ext>`,
/// after links and `..` are resolved. A path that does not exist is refused.
fn reads_offloaded_media(media_dir: &Path, request: &schema::RequestPermissionRequest) -> bool {
    let Ok(root) = media_dir.canonicalize() else {
        return false;
    };
    let fields = &request.tool_call.fields;
    let mut paths: Vec<PathBuf> = fields
        .locations
        .iter()
        .flatten()
        .map(|location| location.path.clone())
        .collect();
    match fields.raw_input.as_ref().map(|input| input.get("Path")) {
        Some(Some(Value::String(path))) => paths.push(PathBuf::from(path)),
        Some(Some(_)) => return false,
        _ => {}
    }
    !paths.is_empty()
        && paths.iter().all(|path| {
            let Ok(real) = path.canonicalize() else {
                return false;
            };
            let Ok(rest) = real.strip_prefix(&root) else {
                return false;
            };
            let parts: Vec<&str> = rest.iter().filter_map(|part| part.to_str()).collect();
            matches!(
                parts.as_slice(),
                [_, ".system_generated", "steps", _, file]
                    if file.starts_with("media_") && rest.iter().count() == 5
            ) && real.is_file()
        })
}

/// Each agent names a server's MCP tool its own way: Antigravity
/// `mcp_<server>_<tool>`, Claude Code `mcp__<server>__<tool>`.
fn is_squire_tool(driver: AcpDriver, name: &str) -> bool {
    let tool = match driver {
        AcpDriver::Antigravity => name.strip_prefix("mcp_squire_"),
        AcpDriver::ClaudeAgent => name.strip_prefix("mcp__squire__"),
    };
    tool.is_some_and(|tool| mcp_bridge::tool_names().contains(&tool))
}

fn adapter_info(response: schema::InitializeResponse) -> AdapterInfo {
    let caps = &response.agent_capabilities;
    let capabilities = AcpCapabilities {
        load_session: caps.load_session,
        resume_session: caps.session_capabilities.resume.is_some(),
        image_prompt: caps.prompt_capabilities.image,
        logout: caps.auth.logout.is_some(),
        http_mcp: caps.mcp_capabilities.http,
        system_prompt: caps.session_capabilities.system_prompt.is_some(),
        additional_directories: caps.session_capabilities.additional_directories.is_some(),
        delete_session: caps.session_capabilities.delete.is_some(),
        fork_session: caps.session_capabilities.fork.is_some(),
    };
    let auth_methods = response
        .auth_methods
        .into_iter()
        .filter_map(|method| match method {
            schema::AuthMethod::Terminal(t) => Some(AcpAuthMethod {
                id: t.id.0.to_string(),
                name: t.name,
                description: t.description,
                terminal: true,
            }),
            schema::AuthMethod::Agent(a) => Some(AcpAuthMethod {
                id: a.id.0.to_string(),
                name: a.name,
                description: a.description,
                terminal: false,
            }),
            _ => None,
        })
        .collect();
    let (name, version) = response
        .agent_info
        .map_or((None, None), |info| (Some(info.name), Some(info.version)));
    AdapterInfo {
        name,
        version,
        capabilities,
        auth_methods,
    }
}

fn extract_options(config_options: Option<Vec<schema::SessionConfigOption>>) -> DiscoveredOptions {
    let mut out = DiscoveredOptions::default();
    for option in config_options.into_iter().flatten() {
        let is_model = matches!(
            option.category,
            Some(schema::SessionConfigOptionCategory::Model)
        );
        let is_thought = matches!(
            option.category,
            Some(schema::SessionConfigOptionCategory::ThoughtLevel)
        );
        if !is_model && !is_thought {
            continue;
        }
        let schema::SessionConfigKind::Select(select) = option.kind else {
            continue;
        };
        let items: Vec<_> = match select.options {
            schema::SessionConfigSelectOptions::Ungrouped(items) => items,
            schema::SessionConfigSelectOptions::Grouped(groups) => {
                groups.into_iter().flat_map(|group| group.options).collect()
            }
            _ => continue,
        };
        let id = Some(option.id.0.to_string());
        let current = Some(select.current_value.0.to_string());
        if is_model {
            out.model_option_id = id;
            out.current_model_id = current;
            out.models = items
                .into_iter()
                .map(|item| DiscoveredAcpModel {
                    id: item.value.0.to_string(),
                    name: item.name,
                })
                .collect();
        } else {
            out.thought_option_id = id;
            out.current_thought_level = current;
            out.thought_levels = items
                .into_iter()
                .map(|item| item.value.0.to_string())
                .collect();
        }
    }
    out
}

fn prompt_result(response: schema::PromptResponse) -> PromptResult {
    let stop_reason = match response.stop_reason {
        schema::StopReason::EndTurn => "end_turn",
        schema::StopReason::MaxTokens => "max_tokens",
        schema::StopReason::MaxTurnRequests => "max_turn_requests",
        schema::StopReason::Refusal => "refusal",
        schema::StopReason::Cancelled => "cancelled",
        _ => "other",
    };
    PromptResult {
        stop_reason,
        usage: response.usage.map(|usage| Usage {
            input: usage.input_tokens,
            output: usage.output_tokens,
            cached_read: usage.cached_read_tokens.unwrap_or(0),
            cached_write: usage.cached_write_tokens.unwrap_or(0),
        }),
    }
}

fn forward_session_update(
    notification: schema::SessionNotification,
    events: &mpsc::UnboundedSender<SessionEvent>,
) {
    let event = match notification.update {
        schema::SessionUpdate::AgentMessageChunk(chunk) => match chunk.content {
            schema::ContentBlock::Text(text) if !text.text.is_empty() => {
                SessionEvent::TextDelta(text.text)
            }
            _ => return,
        },
        schema::SessionUpdate::AgentThoughtChunk(chunk) => match chunk.content {
            schema::ContentBlock::Text(text) if !text.text.is_empty() => {
                SessionEvent::ThoughtDelta(text.text)
            }
            _ => return,
        },
        schema::SessionUpdate::ConfigOptionUpdate(update) => {
            SessionEvent::OptionsUpdated(extract_options(Some(update.config_options)))
        }
        schema::SessionUpdate::SessionInfoUpdate(update) => match update.title {
            agent_client_protocol::schema::MaybeUndefined::Value(title)
                if !title.trim().is_empty() =>
            {
                SessionEvent::TitleUpdated(title.trim().to_string())
            }
            _ => return,
        },
        _ => return,
    };
    let _ = events.send(event);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select_option(
        id: &str,
        category: schema::SessionConfigOptionCategory,
        current: &str,
        values: &[(&str, &str)],
    ) -> schema::SessionConfigOption {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": id,
            "category": category,
            "type": "select",
            "currentValue": current,
            "options": values
                .iter()
                .map(|(value, name)| serde_json::json!({ "value": value, "name": name }))
                .collect::<Vec<_>>(),
        }))
        .expect("valid session config option")
    }

    #[test]
    fn extract_options_reads_model_and_thought_selectors_by_category() {
        let options = extract_options(Some(vec![
            select_option(
                "m",
                schema::SessionConfigOptionCategory::Model,
                "pro",
                &[("pro", "Pro"), ("flash", "Flash")],
            ),
            select_option(
                "t",
                schema::SessionConfigOptionCategory::ThoughtLevel,
                "high",
                &[("low", "Low"), ("high", "High")],
            ),
        ]));
        assert_eq!(options.model_option_id.as_deref(), Some("m"));
        assert_eq!(options.current_model_id.as_deref(), Some("pro"));
        assert_eq!(
            options
                .models
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["pro", "flash"]
        );
        assert_eq!(options.thought_option_id.as_deref(), Some("t"));
        assert_eq!(options.current_thought_level.as_deref(), Some("high"));
        assert_eq!(options.thought_levels, ["low", "high"]);
    }

    #[test]
    fn extract_options_ignores_uncategorized_selectors_even_when_named_model() {
        let mut option = select_option(
            "model",
            schema::SessionConfigOptionCategory::Model,
            "pro",
            &[("pro", "Pro")],
        );
        option.category = None;
        let options = extract_options(Some(vec![option]));
        assert!(options.model_option_id.is_none());
        assert!(options.models.is_empty());
    }

    /// The request Antigravity 1.5.13 sends before a Squire tool call, as captured.
    fn permission_request(name: &str) -> schema::RequestPermissionRequest {
        serde_json::from_value(serde_json::json!({
            "sessionId": "s",
            "toolCall": {
                "toolCallId": "c",
                "name": name,
                "kind": "other",
                "status": "pending",
                "title": format!("Run {name}"),
            },
            "options": [
                { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
            ]
        }))
        .expect("valid permission request")
    }

    fn answer(driver: AcpDriver, request: &schema::RequestPermissionRequest) -> serde_json::Value {
        answer_with_media(driver, None, request)
    }

    fn answer_with_media(
        driver: AcpDriver,
        media_dir: Option<&Path>,
        request: &schema::RequestPermissionRequest,
    ) -> serde_json::Value {
        serde_json::to_value(answer_permission(driver, media_dir, request)).unwrap()["outcome"]
            .clone()
    }

    /// The request Antigravity 1.5.25 sends before `view_file`, as captured.
    fn read_request(path: &Path) -> schema::RequestPermissionRequest {
        serde_json::from_value(serde_json::json!({
            "sessionId": "s",
            "toolCall": {
                "toolCallId": "c",
                "name": "read_file",
                "kind": "read",
                "status": "pending",
                "title": "File media_0.png",
                "locations": [{ "path": path }],
                "rawInput": { "Path": path },
            },
            "options": [
                { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
            ]
        }))
        .expect("valid permission request")
    }

    #[test]
    fn only_offloaded_media_can_be_read() {
        let home = tempfile::tempdir().unwrap();
        let brain = home.path().join("brain");
        let steps = brain.join("session-1/.system_generated/steps/7");
        std::fs::create_dir_all(&steps).unwrap();
        let media = steps.join("media_0.png");
        std::fs::write(&media, b"png").unwrap();
        let outside = home.path().join("secret.txt");
        std::fs::write(&outside, b"secret").unwrap();
        let other = steps.join("notes.txt");
        std::fs::write(&other, b"notes").unwrap();
        let transcript = brain.join("session-1/.system_generated/logs");
        std::fs::create_dir_all(&transcript).unwrap();
        std::fs::write(transcript.join("media_9.png"), b"png").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, steps.join("media_1.png")).unwrap();

        let allowed = |path: &Path, driver| {
            answer_with_media(driver, Some(&brain), &read_request(path))["optionId"] == "allow"
        };
        assert!(allowed(&media, AcpDriver::Antigravity));
        // Reached through `..`, the same file is still the saved image.
        assert!(allowed(
            &steps.join("../7/media_0.png"),
            AcpDriver::Antigravity
        ));
        for refused in [
            outside.clone(),
            other,
            transcript.join("media_9.png"),
            steps.join("media_missing.png"),
            steps.join("../../../../../secret.txt"),
            brain.clone(),
        ] {
            assert!(
                !allowed(&refused, AcpDriver::Antigravity),
                "{}",
                refused.display()
            );
        }
        // A link named like a saved image is followed to where it points.
        #[cfg(unix)]
        assert!(!allowed(&steps.join("media_1.png"), AcpDriver::Antigravity));
        // Claude Code keeps no such folder.
        assert!(!allowed(&media, AcpDriver::ClaudeAgent));
        // Every path named must qualify, not just one of them.
        let mut mixed = read_request(&media);
        mixed.tool_call.fields.raw_input = Some(serde_json::json!({ "Path": outside }));
        assert_eq!(
            answer_with_media(AcpDriver::Antigravity, Some(&brain), &mixed)["optionId"],
            "deny"
        );
        // Another tool naming the same file is not a read.
        let mut command = read_request(&media);
        command.tool_call.fields.name = Some("run_command".into());
        assert_eq!(
            answer_with_media(AcpDriver::Antigravity, Some(&brain), &command)["optionId"],
            "deny"
        );
    }

    #[test]
    fn squire_tools_are_allowed_once() {
        let antigravity = permission_request("mcp_squire_squire_context");
        assert_eq!(
            answer(AcpDriver::Antigravity, &antigravity)["optionId"],
            "allow"
        );
        let claude = permission_request("mcp__squire__squire_context");
        assert_eq!(answer(AcpDriver::ClaudeAgent, &claude)["optionId"], "allow");
    }

    #[test]
    fn everything_else_is_refused() {
        for name in [
            "mcp_squire_rm",
            "mcp_other_squire_context",
            "mcp__squire__rm",
            "mcp__other__squire_context",
            "run_command",
        ] {
            for driver in [AcpDriver::Antigravity, AcpDriver::ClaudeAgent] {
                assert_eq!(
                    answer(driver, &permission_request(name))["optionId"],
                    "deny",
                    "{name}"
                );
            }
        }
        // Each agent's own naming is not the other's: Antigravity's form is
        // refused for Claude Code and the other way round.
        let antigravity_form = permission_request("mcp_squire_squire_context");
        assert_eq!(
            answer(AcpDriver::ClaudeAgent, &antigravity_form)["optionId"],
            "deny"
        );
        // A title that looks like a Squire tool is not its name.
        let mut titled = permission_request("run_command");
        titled.tool_call.fields.title = Some("mcp_squire_squire_context".into());
        assert_eq!(answer(AcpDriver::Antigravity, &titled)["optionId"], "deny");

        let mut no_reject = permission_request("run_command");
        no_reject
            .options
            .retain(|option| option.option_id.0.as_ref() == "allow");
        assert_eq!(
            answer(AcpDriver::Antigravity, &no_reject)["outcome"],
            "cancelled"
        );
    }
}
