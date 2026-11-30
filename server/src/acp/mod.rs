//! Google Antigravity over ACP, run as a Squire provider. Each ACP
//! Conversation owns one agent process, which reaches Squire's tools only
//! through that Conversation's MCP route; `policy` describes the isolation.

pub mod client;
pub mod http;
pub mod installer;
pub mod mcp_bridge;
pub mod policy;
pub mod store;
pub mod types;

use crate::{
    agent::{settle_turn, AgentError, ExecutionHandle, Interrupt},
    conversations::{self, events, remember::NewAttachment},
    providers::{
        catalog::ModelMetadata,
        types::{ContentPart, ModelProvider, ModelRef, ModelRequest, ModelStream, Usage},
    },
    state::AppState,
    store::Store,
};
use agent_client_protocol::v1::schema;
use anyhow::{anyhow, bail, ensure, Context, Result};
use async_trait::async_trait;
use base64::Engine;
use client::{
    is_auth_required, AcpClientHandle, PromptResult, SessionEvent, SessionOpen, SessionOpened,
    TurnOutput,
};
use installer::CliInstaller;
use mcp_bridge::{ActiveTurn, McpBridge, McpRoute};
use policy::McpEndpoint;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use store::StoredAcpSession;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use types::{
    AcpAuthState, AcpProbeState, AcpRuntimeConfig, AcpStatus, AcpStatusView, AdapterInfo,
    DiscoveredOptions, ResolvedRuntime, UpdateAcpConfigInput, ANTIGRAVITY, DEFAULT_MODEL,
};

const PROBE_TIMEOUT: Duration = Duration::from_secs(45);
const AUTH_TIMEOUT: Duration = Duration::from_secs(180);
/// How long a stopped turn waits for the agent to end it before its process
/// is ended instead.
const CANCEL_GRACE: Duration = Duration::from_secs(30);
const ACP_IDLE_SWEEP_INTERVAL: Duration = Duration::from_secs(60);

fn acp_idle_timeout() -> Duration {
    if crate::util::low_ram_host() {
        Duration::from_secs(300)
    } else {
        Duration::from_secs(600)
    }
}

fn acp_max_live_sessions() -> usize {
    if crate::util::low_ram_host() {
        2
    } else {
        4
    }
}

struct TurnGuard<'a>(&'a LiveAcpSession);

impl<'a> TurnGuard<'a> {
    fn enter(session: &'a LiveAcpSession) -> Self {
        session.in_turn.store(true, Ordering::Release);
        session.touch();
        Self(session)
    }
}

impl Drop for TurnGuard<'_> {
    fn drop(&mut self) {
        self.0.touch();
        self.0.in_turn.store(false, Ordering::Release);
    }
}
const NO_RUNTIME: &str = "Antigravity isn't installed on this computer.";
const NOT_CHECKED: &str = "Squire is checking Antigravity on this computer. Try again in a moment.";

/// The `ModelProvider` registered for `kind = "acp"` profiles. It serves model
/// discovery only: turns run through `run_execution`, and every path that
/// would stream (sending, compaction, branching) routes ACP chats away first.
pub struct AcpCatalogProvider {
    profile_id: String,
    acp: Arc<AcpRuntime>,
}

impl AcpCatalogProvider {
    pub fn new(profile_id: impl Into<String>, acp: Arc<AcpRuntime>) -> Self {
        Self {
            profile_id: profile_id.into(),
            acp,
        }
    }
}

#[async_trait]
impl ModelProvider for AcpCatalogProvider {
    async fn list_models(&self) -> Result<Vec<String>> {
        self.acp.model_ids(&self.profile_id)
    }

    async fn stream(
        &self,
        _request: ModelRequest,
        _cancel: CancellationToken,
    ) -> Result<ModelStream> {
        bail!("ACP providers run turns through the ACP runtime, not ModelProvider::stream.")
    }
}

/// The models a ready probe offers.
fn model_ids(probe: &AcpProbeState) -> Result<Vec<String>> {
    if let Some(problem) = probe.problem() {
        bail!(problem);
    }
    let options = &probe.options;
    Ok(match options.model_option_id {
        None => vec![DEFAULT_MODEL.into()],
        Some(_) => options
            .models
            .iter()
            .map(|model| model.id.clone())
            .collect(),
    })
}

/// A Conversation's agent process and the agent session its turns run in.
struct LiveAcpSession {
    conversation_id: String,
    profile_id: String,
    agent_session_id: String,
    image_prompt: bool,
    route: Arc<McpRoute>,
    handle: AcpClientHandle,
    events: mpsc::UnboundedSender<SessionEvent>,
    options: Mutex<DiscoveredOptions>,
    last_used: Mutex<Instant>,
    in_turn: AtomicBool,
}

impl LiveAcpSession {
    fn touch(&self) {
        *self.last_used.lock().unwrap() = Instant::now();
    }

    fn is_idle(&self) -> bool {
        !self.in_turn.load(Ordering::Acquire)
    }

    fn last_used_at(&self) -> Instant {
        *self.last_used.lock().unwrap()
    }
    async fn set_option(
        &self,
        option_id: Option<&str>,
        current: Option<&str>,
        value: &str,
        kind: &str,
    ) -> Result<()> {
        if let Some(option_id) = option_id.filter(|_| current != Some(value)) {
            let updated = self
                .handle
                .set_config_option(&self.agent_session_id, option_id, value)
                .await
                .with_context(|| format!("Antigravity refused {kind} `{value}`"))?;
            *self.options.lock().unwrap() = updated;
        }
        Ok(())
    }

    /// Points the agent at the turn's model and reasoning level. A value the
    /// agent refuses fails the turn rather than running it on another model.
    async fn select(&self, model: &ModelRef, native_options: &Value) -> Result<()> {
        let options = self.options.lock().unwrap().clone();
        self.set_option(
            options.model_option_id.as_deref(),
            options.current_model_id.as_deref(),
            &model.model_id,
            "model",
        )
        .await?;
        if let Some(effort) = native_options.get("effort").and_then(Value::as_str) {
            let options = self.options.lock().unwrap().clone();
            self.set_option(
                options.thought_option_id.as_deref(),
                options.current_thought_level.as_deref(),
                effort,
                "reasoning level",
            )
            .await?;
        }
        Ok(())
    }

    /// Runs one prompt. After a stop, ACP expects the client to wait for the
    /// agent to end the turn, so the next prompt never overlaps this one.
    async fn prompt(
        &self,
        blocks: Vec<schema::ContentBlock>,
        cancel: &CancellationToken,
    ) -> Result<PromptResult> {
        let prompt = self.handle.prompt(&self.agent_session_id, blocks);
        tokio::pin!(prompt);
        tokio::select! {
            result = &mut prompt => return result,
            () = cancel.cancelled() => {}
        }
        self.handle.cancel(&self.agent_session_id);
        match tokio::time::timeout(CANCEL_GRACE, prompt).await {
            Ok(result) => result,
            Err(_) => {
                self.handle.shutdown();
                bail!(
                    "Antigravity did not stop within {} seconds, so its process was ended.",
                    CANCEL_GRACE.as_secs()
                )
            }
        }
    }

    /// Collects output through the event pump, after every update queued before it.
    async fn collect(
        &self,
        event: fn(oneshot::Sender<TurnOutput>) -> SessionEvent,
    ) -> Result<TurnOutput> {
        let (reply, output) = oneshot::channel();
        self.events
            .send(event(reply))
            .ok()
            .context("The agent session's event pump stopped")?;
        output
            .await
            .context("The agent session's event pump stopped")
    }
}

pub struct AcpRuntime {
    store: Arc<Store>,
    squire_home: PathBuf,
    pub installer: CliInstaller,
    pub mcp_bridge: McpBridge,
    probes: Mutex<HashMap<String, AcpProbeState>>,
    probing: Mutex<HashSet<String>>,
    /// Probes run one at a time, so a later one always reflects later changes.
    probe_gate: tokio::sync::Mutex<()>,
    sessions: Mutex<HashMap<String, Arc<LiveAcpSession>>>,
}

impl AcpRuntime {
    pub fn new(store: Arc<Store>, squire_home: PathBuf) -> Result<Self> {
        policy::sweep_stale_sessions(&squire_home);
        Ok(Self {
            installer: CliInstaller::new()?,
            mcp_bridge: McpBridge::default(),
            store,
            squire_home,
            probes: Mutex::new(HashMap::new()),
            probing: Mutex::new(HashSet::new()),
            probe_gate: tokio::sync::Mutex::new(()),
            sessions: Mutex::new(HashMap::new()),
        })
    }

    /// Whether the provider can run a chat now. Feeds `ProfileInfo.configured`.
    pub fn is_configured(&self, profile_id: &str) -> bool {
        self.probes
            .lock()
            .unwrap()
            .get(profile_id)
            .is_some_and(|probe| probe.status() == AcpStatus::Ready)
    }

    /// Fails with why the provider cannot run a chat, checking it first if it
    /// never has been.
    pub fn ensure_ready(&self, state: &AppState, profile_id: &str) -> Result<()> {
        let problem = self
            .probes
            .lock()
            .unwrap()
            .get(profile_id)
            .map(AcpProbeState::problem);
        match problem {
            Some(None) => Ok(()),
            Some(Some(problem)) => Err(AgentError::AcpNotReady(problem).into()),
            None => {
                spawn_probe(state, profile_id);
                Err(AgentError::AcpNotReady(NOT_CHECKED.into()).into())
            }
        }
    }

    pub fn model_ids(&self, profile_id: &str) -> Result<Vec<String>> {
        let probes = self.probes.lock().unwrap();
        model_ids(probes.get(profile_id).context(NOT_CHECKED)?)
    }

    /// Fills in what the agent advertises about `model_id`: its name, image
    /// input and reasoning levels. Limits stay the catalog's defaults, since
    /// the agent does not report them.
    pub fn describe_model(&self, profile_id: &str, model_id: &str, metadata: &mut ModelMetadata) {
        let probes = self.probes.lock().unwrap();
        let Some(probe) = probes.get(profile_id) else {
            return;
        };
        let options = &probe.options;
        metadata.name = options
            .models
            .iter()
            .find(|model| model.id == model_id)
            .map(|model| model.name.clone())
            .or_else(|| (model_id == DEFAULT_MODEL).then(|| "Agent default".into()));
        metadata.tools = true;
        metadata.vision = probe
            .adapter
            .as_ref()
            .is_some_and(|adapter| adapter.capabilities.image_prompt);
        metadata.reasoning_style = if options.thought_levels.is_empty() {
            "none"
        } else {
            "effort"
        }
        .into();
        metadata.reasoning_levels = options.thought_levels.clone();
        metadata.reasoning_default = options.current_thought_level.clone();
    }

    /// Whether the Conversation can take another turn: a live process, no
    /// agent session yet, or one a new process can reopen.
    pub fn continuable(&self, conversation_id: &str, stored: Option<&StoredAcpSession>) -> bool {
        self.sessions.lock().unwrap().contains_key(conversation_id)
            || stored.is_none_or(StoredAcpSession::reopenable)
    }

    pub fn status_view(&self, profile_id: &str) -> Result<AcpStatusView> {
        let cfg = store::get_config(&self.store, profile_id)?;
        let probe = self.probes.lock().unwrap().get(profile_id).cloned();
        let status = if self.installer.installing() {
            AcpStatus::Installing
        } else if self.probing.lock().unwrap().contains(profile_id) {
            AcpStatus::Checking
        } else {
            probe
                .as_ref()
                .map_or(AcpStatus::Checking, AcpProbeState::status)
        };
        Ok(AcpStatusView {
            status,
            command: cfg.command,
            args: cfg.args,
            default_cwd: cfg.default_cwd,
            has_api_key: store::get_api_key(&self.store, profile_id)?.is_some(),
            can_install: installer::can_install(),
            probe,
        })
    }

    pub fn has_probe(&self, profile_id: &str) -> bool {
        self.probes.lock().unwrap().contains_key(profile_id)
            || self.probing.lock().unwrap().contains(profile_id)
    }

    /// Resolves the runtime, initializes it, confirms it can be confined and
    /// opens a discovery session for its models and sign-in state.
    pub async fn probe(&self, state: &AppState, profile_id: &str) {
        let _gate = self.probe_gate.lock().await;
        self.probing.lock().unwrap().insert(profile_id.to_string());
        emit(state, "acp.changed", profile_id);
        let probe = self.run_probe(state, profile_id).await;
        self.probes
            .lock()
            .unwrap()
            .insert(profile_id.to_string(), probe);
        self.probing.lock().unwrap().remove(profile_id);
        state.agent.forget_discovery(profile_id);
        emit(state, "acp.changed", profile_id);
    }

    async fn run_probe(&self, state: &AppState, profile_id: &str) -> AcpProbeState {
        let resolved = store::get_config(&self.store, profile_id)
            .and_then(|cfg| Ok((policy::resolve_runtime(&cfg)?, cfg)));
        let (runtime, cfg) = match resolved {
            Ok((Some(runtime), cfg)) => (runtime, cfg),
            Ok((None, _)) => return AcpProbeState::unverified(None, None, NO_RUNTIME.into(), None),
            Err(error) => {
                return AcpProbeState::unverified(
                    None,
                    None,
                    String::new(),
                    Some(format!("{error:#}")),
                )
            }
        };
        match self.probe_runtime(state, &cfg, &runtime).await {
            Ok(probe) => probe,
            Err(error) => AcpProbeState::unverified(
                Some(runtime),
                None,
                String::new(),
                Some(format!("{error:#}")),
            ),
        }
    }

    async fn probe_runtime(
        &self,
        state: &AppState,
        cfg: &AcpRuntimeConfig,
        runtime: &ResolvedRuntime,
    ) -> Result<AcpProbeState> {
        let cwd = policy::resolve_working_dir(state, cfg.default_cwd.as_deref())?;
        let client = self
            .launch(cfg, runtime, &cwd, None, mpsc::unbounded_channel().0)
            .await?;
        let adapter = initialize(&client).await?;
        let detail = match policy::verify_adapter(&adapter) {
            Ok(detail) => detail,
            Err(reason) => {
                return Ok(AcpProbeState::unverified(
                    Some(runtime.clone()),
                    Some(adapter),
                    reason,
                    None,
                ))
            }
        };
        let opened = tokio::time::timeout(
            PROBE_TIMEOUT,
            with_preferred_auth(&client, cfg, SessionOpen::New, &cwd),
        )
        .await;
        let (auth_state, options, error) = match opened {
            Ok(Ok(opened)) => (AcpAuthState::Authenticated, opened.options, None),
            Ok(Err(error)) if is_auth_required(&error) => (
                AcpAuthState::AuthRequired,
                DiscoveredOptions::default(),
                None,
            ),
            Ok(Err(error)) => (
                AcpAuthState::Unknown,
                DiscoveredOptions::default(),
                Some(format!("{error:#}")),
            ),
            Err(_) => (
                AcpAuthState::Unknown,
                DiscoveredOptions::default(),
                Some("Timed out opening Antigravity's discovery session.".into()),
            ),
        };
        Ok(AcpProbeState {
            runtime: Some(runtime.clone()),
            adapter: Some(adapter),
            adapter_verified: true,
            detail,
            auth_state,
            options,
            error,
        })
    }

    async fn launch(
        &self,
        cfg: &AcpRuntimeConfig,
        runtime: &ResolvedRuntime,
        cwd: &Path,
        mcp: Option<McpEndpoint<'_>>,
        events: mpsc::UnboundedSender<SessionEvent>,
    ) -> Result<AcpClientHandle> {
        let api_key = store::get_api_key(&self.store, &cfg.profile_id)?;
        let launch = policy::prepare_launch(
            &self.squire_home,
            &cfg.profile_id,
            runtime,
            api_key.as_deref(),
            cwd,
            mcp,
        )?;
        AcpClientHandle::spawn(launch, events).await
    }

    /// A verified client for one-off account requests: no MCP route and
    /// nothing listening to its updates.
    async fn account_client(
        &self,
        state: &AppState,
        profile_id: &str,
    ) -> Result<(AcpClientHandle, AdapterInfo)> {
        let cfg = store::get_config(&self.store, profile_id)?;
        let runtime = policy::resolve_runtime(&cfg)?.context(NO_RUNTIME)?;
        let cwd = policy::resolve_working_dir(state, cfg.default_cwd.as_deref())?;
        let client = self
            .launch(&cfg, &runtime, &cwd, None, mpsc::unbounded_channel().0)
            .await?;
        let adapter = initialize(&client).await?;
        policy::verify_adapter(&adapter).map_err(|reason| anyhow!(reason))?;
        Ok((client, adapter))
    }

    pub async fn update_config(
        &self,
        state: &AppState,
        profile_id: &str,
        input: UpdateAcpConfigInput,
    ) -> Result<AcpStatusView> {
        if store::update_config(&self.store, profile_id, input)? {
            self.close_profile_sessions(profile_id);
            spawn_probe(state, profile_id);
        } else {
            emit(state, "acp.changed", profile_id);
        }
        self.status_view(profile_id)
    }

    /// Installs or updates the Antigravity CLI with Google's installer, then
    /// checks it.
    pub async fn install(&self, state: &AppState, profile_id: &str) -> Result<AcpStatusView> {
        self.close_profile_sessions(profile_id);
        self.installer
            .install(|| emit(state, "acp.changed", profile_id))
            .await?;
        self.probe(state, profile_id).await;
        self.status_view(profile_id)
    }

    pub async fn authenticate(
        &self,
        state: &AppState,
        profile_id: &str,
        method_id: &str,
        api_key: Option<String>,
    ) -> Result<AcpStatusView> {
        if let Some(key) = api_key {
            ensure!(!key.trim().is_empty(), "Enter an API key.");
            store::update_config(
                &self.store,
                profile_id,
                UpdateAcpConfigInput {
                    api_key: Some(key),
                    ..UpdateAcpConfigInput::default()
                },
            )?;
        }
        self.close_profile_sessions(profile_id);
        let (client, adapter) = self.account_client(state, profile_id).await?;
        let method = adapter
            .auth_methods
            .iter()
            .find(|method| method.id == method_id)
            .with_context(|| format!("Antigravity offers no sign-in method `{method_id}`."))?;
        ensure!(
            !method.terminal,
            "{} signs in from a terminal, not from Squire.",
            method.name
        );
        tokio::time::timeout(AUTH_TIMEOUT, client.authenticate(method_id))
            .await
            .context("Sign-in timed out")??;
        drop(client);
        store::set_preferred_auth(&self.store, profile_id, Some(method_id))?;
        self.probe(state, profile_id).await;
        self.status_view(profile_id)
    }

    pub async fn logout(&self, state: &AppState, profile_id: &str) -> Result<AcpStatusView> {
        self.close_profile_sessions(profile_id);
        let (client, adapter) = self.account_client(state, profile_id).await?;
        ensure!(
            adapter.capabilities.logout,
            "This Antigravity runtime cannot sign out from Squire."
        );
        tokio::time::timeout(PROBE_TIMEOUT, client.logout())
            .await
            .context("Signing out timed out")??;
        drop(client);
        store::set_preferred_auth(&self.store, profile_id, None)?;
        self.probe(state, profile_id).await;
        self.status_view(profile_id)
    }

    /// Ends a session and its process. A turn still running on it fails.
    fn retire(&self, session: &LiveAcpSession) {
        self.mcp_bridge.unregister(&session.route.id);
        session.handle.shutdown();
    }

    fn retire_where(&self, pred: impl Fn(&LiveAcpSession) -> bool) {
        let mut retired = Vec::new();
        self.sessions.lock().unwrap().retain(|_, session| {
            let drop_it = pred(session);
            if drop_it {
                retired.push(session.clone());
            }
            !drop_it
        });
        for session in retired {
            self.retire(&session);
        }
    }

    /// Ends every session of a profile, so the next turn starts with its
    /// current runtime, settings and sign-in.
    fn close_profile_sessions(&self, profile_id: &str) {
        self.retire_where(|session| session.profile_id == profile_id);
    }

    pub fn close_conversation(&self, conversation_id: &str) {
        if let Some(session) = self.sessions.lock().unwrap().remove(conversation_id) {
            self.retire(&session);
        }
    }

    pub fn shutdown(&self) {
        self.retire_where(|_| true);
    }

    /// Periodically retires idle ACP child processes so unused sessions do not
    /// stay resident indefinitely (especially on 4 GB RAM hosts).
    pub fn spawn_idle_eviction(self: Arc<Self>) {
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(ACP_IDLE_SWEEP_INTERVAL);
            loop {
                interval.tick().await;
                self.evict_idle();
            }
        });
    }

    fn evict_idle(&self) {
        let timeout = acp_idle_timeout();
        self.retire_where(|session| {
            session.is_idle() && session.last_used_at().elapsed() >= timeout
        });
    }

    /// Drops a session whose process ended, unless a newer one replaced it.
    fn forget(&self, session: &Arc<LiveAcpSession>) {
        let mut sessions = self.sessions.lock().unwrap();
        if sessions
            .get(&session.conversation_id)
            .is_some_and(|live| Arc::ptr_eq(live, session))
        {
            sessions.remove(&session.conversation_id);
        }
        drop(sessions);
        self.mcp_bridge.unregister(&session.route.id);
    }

    async fn ensure_session(
        &self,
        state: &AppState,
        conversation_id: &str,
        model: &ModelRef,
    ) -> Result<Arc<LiveAcpSession>> {
        if let Some(live) = self.sessions.lock().unwrap().get(conversation_id).cloned() {
            live.touch();
            return Ok(live);
        }
        let route = self.mcp_bridge.register(conversation_id)?;
        let (session, updates) = match self
            .open_session(state, conversation_id, model, route.clone())
            .await
        {
            Ok(opened) => opened,
            Err(error) => {
                self.mcp_bridge.unregister(&route.id);
                return Err(error);
            }
        };
        let evicted = {
            let mut sessions = self.sessions.lock().unwrap();
            let cap = acp_max_live_sessions();
            let mut evicted = Vec::new();
            while sessions.len() >= cap {
                let oldest = sessions
                    .iter()
                    .filter(|(id, s)| id.as_str() != conversation_id && s.is_idle())
                    .min_by_key(|(_, s)| s.last_used_at())
                    .map(|(id, _)| id.clone());
                let Some(oldest_id) = oldest else { break };
                if let Some(old) = sessions.remove(&oldest_id) {
                    evicted.push(old);
                }
            }
            sessions.insert(conversation_id.to_string(), session.clone());
            evicted
        };
        for old in evicted {
            self.retire(&old);
        }
        spawn_event_pump(state.clone(), &session, updates);
        events::conversation_updated(state, conversation_id);
        Ok(session)
    }

    async fn open_session(
        &self,
        state: &AppState,
        conversation_id: &str,
        model: &ModelRef,
        route: Arc<McpRoute>,
    ) -> Result<(Arc<LiveAcpSession>, mpsc::UnboundedReceiver<SessionEvent>)> {
        let cfg = store::get_config(&self.store, &model.profile_id)?;
        let runtime = policy::resolve_runtime(&cfg)?.context(NO_RUNTIME)?;
        let stored = store::get_session(&self.store, conversation_id)?;
        let cwd = match &stored {
            Some(stored) => PathBuf::from(&stored.cwd),
            None => policy::resolve_working_dir(state, cfg.default_cwd.as_deref())?,
        };
        let (events, updates) = mpsc::unbounded_channel();
        let url = route.url(state.config.web_port);
        let mcp = McpEndpoint {
            url: &url,
            token: route.token(),
        };
        let handle = self
            .launch(&cfg, &runtime, &cwd, Some(mcp), events.clone())
            .await?;
        let adapter = initialize(&handle).await?;
        policy::verify_adapter(&adapter)
            .map_err(|reason| anyhow!("Refusing to start the session: {reason}"))?;
        let caps = adapter.capabilities;
        let how = match &stored {
            Some(stored) if caps.resume_session => SessionOpen::Resume(&stored.agent_session_id),
            Some(stored) if caps.load_session => SessionOpen::Load(&stored.agent_session_id),
            Some(_) => return Err(AgentError::AcpSessionEnded.into()),
            None => SessionOpen::New,
        };
        let opened = with_preferred_auth(&handle, &cfg, how, &cwd).await?;
        store::upsert_session(
            &self.store,
            conversation_id,
            &StoredAcpSession {
                cwd: cwd.to_string_lossy().into_owned(),
                agent_session_id: opened.session_id.clone(),
                can_resume: caps.resume_session,
                can_load: caps.load_session,
            },
        )?;
        let session = Arc::new(LiveAcpSession {
            conversation_id: conversation_id.to_string(),
            profile_id: model.profile_id.clone(),
            agent_session_id: opened.session_id,
            image_prompt: caps.image_prompt,
            route,
            handle,
            events,
            options: Mutex::new(opened.options),
            last_used: Mutex::new(Instant::now()),
            in_turn: AtomicBool::new(false),
        });
        Ok((session, updates))
    }
}

/// Starts the ACP conversation. When Antigravity dies first, the error
/// carries what it last printed rather than the transport's bare complaint.
async fn initialize(client: &AcpClientHandle) -> Result<AdapterInfo> {
    let Ok(result) = tokio::time::timeout(PROBE_TIMEOUT, client.initialize()).await else {
        bail!(
            "Antigravity didn't respond within {} seconds of starting.",
            PROBE_TIMEOUT.as_secs()
        );
    };
    let Err(error) = result else {
        return result;
    };
    let said = client.stderr_tail().await;
    if said.is_empty() {
        return Err(error.context("Antigravity stopped before it finished starting"));
    }
    bail!("Antigravity stopped before it finished starting. Its last output:\n{said}")
}

/// Opens a session; if the agent wants a sign-in first and the user chose a
/// method before (an API key, say), signs in with it and opens it again.
async fn with_preferred_auth(
    client: &AcpClientHandle,
    cfg: &AcpRuntimeConfig,
    how: SessionOpen<'_>,
    cwd: &Path,
) -> Result<SessionOpened> {
    let error = match client.open_session(how, cwd).await {
        Err(error) if is_auth_required(&error) => error,
        other => return other,
    };
    let Some(method) = cfg.preferred_auth.as_deref() else {
        return Err(error);
    };
    if let Err(auth_error) = client.authenticate(method).await {
        tracing::warn!("Signing in to Antigravity with `{method}` failed: {auth_error:#}");
        return Err(error);
    }
    client.open_session(how, cwd).await
}

pub fn spawn_probe(state: &AppState, profile_id: &str) {
    let state = state.clone();
    let profile_id = profile_id.to_string();
    tokio::spawn(async move { state.acp.probe(&state, &profile_id).await });
}

/// Checks the provider at startup when this computer has used it before, so
/// its chats are ready without launching a runtime for everyone else.
pub fn check_on_startup(state: &AppState) {
    match store::has_history(&state.store, ANTIGRAVITY) {
        Ok(true) => spawn_probe(state, ANTIGRAVITY),
        Ok(false) => {}
        Err(error) => tracing::warn!("Could not read Antigravity's setup history: {error:#}"),
    }
}

/// Runs an ACP Conversation's turns; `agent::spawn_execution` starts it.
pub(crate) async fn run_execution(
    state: AppState,
    conversation_id: String,
    model: ModelRef,
    native_options: Value,
    handle: ExecutionHandle,
    run: Option<crate::routines::types::RunContext>,
) {
    let id = conversation_id.as_str();
    let mut native_options = native_options;
    let mut last_error: Option<String>;
    let mut stopped: bool;
    loop {
        let outcome = run_turn(
            &state,
            id,
            &model,
            &native_options,
            handle.cancel_token(),
            run.clone(),
        )
        .await;
        stopped = matches!(
            &outcome,
            Err(error) if error.downcast_ref::<Interrupt>() == Some(&Interrupt::Stopped)
        );
        last_error = match &outcome {
            Err(error) if !stopped => Some(format!("{error:#}")),
            _ => None,
        };
        let Some(consumed) = settle_turn(&state, id, &model, outcome, run.as_ref()) else {
            break;
        };
        native_options = consumed.native_options;
    }
    crate::routines::dispatch::settle_execution(&state, id, run, stopped, last_error);
}

async fn run_turn(
    state: &AppState,
    conversation_id: &str,
    model: &ModelRef,
    native_options: &Value,
    cancel: &CancellationToken,
    run: Option<crate::routines::types::RunContext>,
) -> Result<(String, Option<Usage>)> {
    let (text, attachments) = pending_prompt(state, conversation_id)?;
    let session = state
        .acp
        .ensure_session(state, conversation_id, model)
        .await?;
    let _turn_guard = TurnGuard::enter(&session);
    session.select(model, native_options).await?;
    let blocks = prompt_blocks(&text, &attachments, session.image_prompt);

    let started_ms = chrono::Utc::now().timestamp_millis();
    let started = Instant::now();
    // One model call per turn: its tool steps and reply all record against it.
    let model_call = conversations::record_model_call(
        state,
        conversation_id,
        model,
        "chat",
        "completed",
        None,
        None,
        started_ms,
    )?;
    let _ = session.events.send(SessionEvent::TurnStarted);
    session.route.begin_turn(ActiveTurn {
        model: model.clone(),
        cancel: cancel.clone(),
        model_call,
        events: session.events.clone(),
        run,
    });
    events::model_started(state, conversation_id, model);
    let result = session.prompt(blocks, cancel).await;
    session.route.end_turn();
    let output = session.collect(SessionEvent::TurnFinished).await?;

    let stopped = cancel.is_cancelled() || result.as_ref().is_ok_and(PromptResult::cancelled);
    let (status, usage, error) = match &result {
        _ if stopped => ("cancelled", None, None),
        Ok(prompt) => ("completed", prompt.usage, None),
        Err(error) => ("error", None, Some(format!("{error:#}"))),
    };
    conversations::finish_model_call(
        state,
        conversation_id,
        model_call,
        model,
        status,
        usage,
        error.as_deref(),
    )?;
    let parts = mcp_bridge::output_parts(output);
    // A reply, even a partial or empty one, closes the user's turn; without it
    // the next turn would send the same prompt again. A failure before the
    // agent said anything leaves the prompt pending, so a retry sends it.
    if status != "error" || !parts.is_empty() {
        let message = conversations::append_assistant(
            state,
            conversation_id,
            model,
            &parts,
            usage,
            &[],
            model_call,
        )?;
        events::message_appended(state, conversation_id, &message.id, "assistant");
    }
    events::model_finished(
        state,
        conversation_id,
        status,
        usage,
        (status == "completed").then(|| started.elapsed().as_millis() as u64),
        None,
    );
    match result {
        _ if stopped => Err(Interrupt::Stopped.into()),
        Ok(prompt) => Ok((prompt.stop_reason.to_string(), usage)),
        Err(error) => Err(error),
    }
}

/// The trailing user Messages (queued ones included) and their attachments.
fn pending_prompt(state: &AppState, conversation_id: &str) -> Result<(String, Vec<NewAttachment>)> {
    let mut texts = Vec::new();
    let mut attachments = Vec::new();
    for message in conversations::latest_user_turn(state, conversation_id)? {
        for part in message.parts {
            if let ContentPart::Text { text } = part {
                if !text.trim().is_empty() {
                    texts.push(text);
                }
            }
        }
        for attachment in message.attachments {
            let path = state.store.blobs.path(&attachment.hash)?;
            let data = std::fs::read(&path)
                .with_context(|| format!("Could not read the attachment {}", attachment.name))?;
            attachments.push(NewAttachment {
                name: attachment.name,
                mime_type: attachment.mime_type,
                data,
                width: attachment.width,
                height: attachment.height,
            });
        }
    }
    Ok((texts.join("\n\n"), attachments))
}

/// An attachment the agent cannot read is named in the prompt instead of
/// being dropped, so the agent can tell the user it did not see it.
fn prompt_blocks(
    text: &str,
    attachments: &[NewAttachment],
    supports_images: bool,
) -> Vec<schema::ContentBlock> {
    let mut blocks = Vec::new();
    if !text.is_empty() {
        blocks.push(schema::ContentBlock::Text(schema::TextContent::new(text)));
    }
    for attachment in attachments {
        let readable_text = conversations::is_text_like(&attachment.mime_type)
            .then(|| std::str::from_utf8(&attachment.data).ok())
            .flatten();
        let block = if supports_images && conversations::is_inline_image(&attachment.mime_type) {
            schema::ContentBlock::Image(schema::ImageContent::new(
                base64::engine::general_purpose::STANDARD.encode(&attachment.data),
                attachment.mime_type.clone(),
            ))
        } else if let Some(content) = readable_text {
            schema::ContentBlock::Text(schema::TextContent::new(format!(
                "\n[Attached file: {}]\n{content}",
                attachment.name
            )))
        } else {
            schema::ContentBlock::Text(schema::TextContent::new(format!(
                "[The user attached {} ({}), which this agent cannot read, so it was not sent.]",
                attachment.name, attachment.mime_type
            )))
        };
        blocks.push(block);
    }
    blocks
}

/// Applies agent updates to the session and accumulates each turn's output.
/// It ends once every sender is gone: the process, the session and its turn.
fn spawn_event_pump(
    state: AppState,
    session: &Arc<LiveAcpSession>,
    mut updates: mpsc::UnboundedReceiver<SessionEvent>,
) {
    let session = Arc::downgrade(session);
    tokio::spawn(async move {
        let mut output = TurnOutput::default();
        let mut in_turn = false;
        while let Some(update) = updates.recv().await {
            let Some(live) = session.upgrade() else {
                continue;
            };
            let conversation_id = live.conversation_id.as_str();
            match update {
                SessionEvent::TurnStarted => {
                    output = TurnOutput::default();
                    in_turn = true;
                }
                SessionEvent::Flush(reply) => {
                    let _ = reply.send(std::mem::take(&mut output));
                }
                SessionEvent::TurnFinished(reply) => {
                    in_turn = false;
                    let _ = reply.send(std::mem::take(&mut output));
                }
                SessionEvent::TextDelta(delta) => {
                    if in_turn {
                        output.text.push_str(&delta);
                    }
                }
                SessionEvent::ThoughtDelta(delta) => {
                    if in_turn {
                        events::reasoning_delta(&state, conversation_id, &delta);
                        output.reasoning.push_str(&delta);
                    }
                }
                SessionEvent::OptionsUpdated(options) => {
                    *live.options.lock().unwrap() = options;
                }
                SessionEvent::TitleUpdated(title) => {
                    if let Err(error) =
                        conversations::set_title_if_untitled(&state, conversation_id, &title)
                    {
                        tracing::warn!(conversation = %conversation_id, "Could not save the agent's title: {error:#}");
                    }
                    events::conversation_updated(&state, conversation_id);
                }
                SessionEvent::Disconnected(reason) => {
                    state.acp.forget(&live);
                    tracing::info!(conversation = %conversation_id, "Antigravity session ended: {reason}");
                    events::conversation_updated(&state, conversation_id);
                }
            }
        }
    });
}

fn emit(state: &AppState, kind: &str, profile_id: &str) {
    let payload = json!({ "type": kind, "profileId": profile_id }).to_string();
    let _ = state.desktop_events.send(Arc::from(payload));
}

#[cfg(test)]
mod tests {
    use super::*;
    use types::{AcpCapabilities, DiscoveredAcpModel, RuntimeKind};

    fn ready_probe(options: DiscoveredOptions) -> AcpProbeState {
        AcpProbeState {
            runtime: Some(ResolvedRuntime {
                kind: RuntimeKind::Detected,
                command: "/usr/local/bin/agy".into(),
                args: vec!["acp".into()],
            }),
            adapter: Some(AdapterInfo {
                name: Some("Antigravity".into()),
                version: Some("1.6.0".into()),
                capabilities: AcpCapabilities::default(),
                auth_methods: Vec::new(),
            }),
            adapter_verified: true,
            detail: String::new(),
            auth_state: AcpAuthState::Authenticated,
            options,
            error: None,
        }
    }

    #[test]
    fn a_ready_agent_without_a_model_selector_offers_its_default() {
        assert_eq!(
            model_ids(&ready_probe(DiscoveredOptions::default())).unwrap(),
            [DEFAULT_MODEL]
        );
    }

    #[test]
    fn a_ready_agent_offers_the_models_of_its_selector() {
        let options = DiscoveredOptions {
            model_option_id: Some("model".into()),
            models: vec![
                DiscoveredAcpModel {
                    id: "pro".into(),
                    name: "Pro".into(),
                },
                DiscoveredAcpModel {
                    id: "flash".into(),
                    name: "Flash".into(),
                },
            ],
            current_model_id: Some("pro".into()),
            ..DiscoveredOptions::default()
        };
        assert_eq!(model_ids(&ready_probe(options)).unwrap(), ["pro", "flash"]);
    }

    #[test]
    fn an_agent_awaiting_sign_in_lists_no_models_and_says_why() {
        let mut probe = ready_probe(DiscoveredOptions::default());
        probe.auth_state = AcpAuthState::AuthRequired;
        assert_eq!(probe.status(), AcpStatus::AuthRequired);
        let error = model_ids(&probe).unwrap_err().to_string();
        assert!(error.contains("Sign in"), "{error}");
    }

    #[test]
    fn status_reports_the_first_reason_a_probe_cannot_run_a_chat() {
        let missing = AcpProbeState::unverified(None, None, NO_RUNTIME.into(), None);
        assert_eq!(missing.status(), AcpStatus::Missing);
        assert_eq!(missing.problem().as_deref(), Some(NO_RUNTIME));

        let failed = AcpProbeState::unverified(None, None, String::new(), Some("boom".into()));
        assert_eq!(failed.status(), AcpStatus::Error);
        assert_eq!(failed.problem().as_deref(), Some("boom"));

        let mut impostor = ready_probe(DiscoveredOptions::default());
        impostor.adapter_verified = false;
        impostor.detail = "not Antigravity".into();
        assert_eq!(impostor.status(), AcpStatus::Incompatible);
        assert_eq!(impostor.problem().as_deref(), Some("not Antigravity"));
    }

    #[test]
    fn unreadable_attachments_are_named_instead_of_dropped() {
        let pdf = NewAttachment {
            name: "report.pdf".into(),
            mime_type: "application/pdf".into(),
            data: vec![0x25, 0x50, 0x44, 0x46],
            width: None,
            height: None,
        };
        let png = NewAttachment {
            name: "shot.png".into(),
            mime_type: "image/png".into(),
            data: vec![1, 2, 3],
            width: Some(1),
            height: Some(1),
        };
        let blocks = prompt_blocks("hi", &[pdf, png], false);
        let texts: Vec<String> = blocks
            .iter()
            .map(|block| match block {
                schema::ContentBlock::Text(text) => text.text.clone(),
                _ => panic!("no image block without image support"),
            })
            .collect();
        assert_eq!(texts.len(), 3);
        assert!(texts[1].contains("report.pdf") && texts[1].contains("was not sent"));
        assert!(texts[2].contains("shot.png") && texts[2].contains("was not sent"));
    }
}
