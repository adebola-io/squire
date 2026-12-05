//! ACP providers: Google Antigravity, and Claude Code through the user's own
//! adapter. Each ACP Conversation owns one agent process, which reaches
//! Squire's tools only through that Conversation's MCP route; `policy`
//! describes the isolation and `types::AcpDriver` what differs per agent.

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
    is_auth_required, AcpClientHandle, AcpSessionSetup, PromptResult, SessionEvent, SessionOpen,
    SessionOpened, TurnOutput,
};
use installer::CliInstaller;
use mcp_bridge::{ActiveTurn, McpBridge, McpRoute};
use policy::{LaunchContext, McpEndpoint};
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
    AcpAuthState, AcpCapabilities, AcpDriver, AcpProbeState, AcpRuntimeConfig, AcpStatus,
    AcpStatusView, AdapterInfo, DiscoveredOptions, ResolvedRuntime, UpdateAcpConfigInput,
    ANTIGRAVITY, CLAUDE_AGENT, DEFAULT_MODEL,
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

/// How many live sessions of one driver this host keeps. A Claude Code
/// session is two processes (the adapter and the Claude CLI), so it takes a
/// smaller share than an Antigravity session.
fn acp_max_live_sessions(driver: AcpDriver) -> usize {
    if crate::util::low_ram_host() {
        2
    } else {
        match driver {
            AcpDriver::Antigravity => 4,
            AcpDriver::ClaudeAgent => 2,
        }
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
    let Some(_) = options.model_option_id else {
        return Ok(vec![DEFAULT_MODEL.into()]);
    };
    let mut ids: Vec<String> = options
        .models
        .iter()
        .map(|model| model.id.clone())
        .collect();
    // An adapter that offers its own default as a choice is offering "whatever
    // the CLI would pick", not a model beside the named ones. It stays out of
    // the picker while named models exist, so every row names a real model.
    if ids.len() > 1 {
        ids.retain(|id| id != DEFAULT_MODEL);
    }
    Ok(ids)
}

/// A Conversation's agent process and the agent session its turns run in.
struct LiveAcpSession {
    conversation_id: String,
    profile_id: String,
    driver: AcpDriver,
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
                .with_context(|| format!("{} refused {kind} `{value}`", self.driver.product()))?;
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

    /// Runs one prompt, stopping it on Stop or `Send now`. After a stop, ACP
    /// expects the client to wait for the agent to end the turn, so the next
    /// prompt never overlaps this one.
    async fn prompt(
        &self,
        blocks: Vec<schema::ContentBlock>,
        cancel: &CancellationToken,
        send_now: &CancellationToken,
    ) -> Result<PromptResult> {
        let prompt = self.handle.prompt(&self.agent_session_id, blocks);
        tokio::pin!(prompt);
        tokio::select! {
            result = &mut prompt => return result,
            () = cancel.cancelled() => {}
            () = send_now.cancelled() => {}
        }
        self.handle.cancel(&self.agent_session_id);
        match tokio::time::timeout(CANCEL_GRACE, prompt).await {
            Ok(result) => result,
            Err(_) => {
                self.handle.shutdown();
                bail!(
                    "{} did not stop within {} seconds, so its process was ended.",
                    self.driver.product(),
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
    /// One probe gate per profile, so a slow Claude probe never holds up
    /// Antigravity's. A later probe of one profile always reflects later
    /// changes to it.
    probe_gates: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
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
            probe_gates: Mutex::new(HashMap::new()),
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
                Err(AgentError::AcpNotReady(not_checked(profile_id)).into())
            }
        }
    }

    pub fn model_ids(&self, profile_id: &str) -> Result<Vec<String>> {
        let probes = self.probes.lock().unwrap();
        let probe = probes
            .get(profile_id)
            .with_context(|| not_checked(profile_id))?;
        model_ids(probe)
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
        let driver = driver_of(profile_id)?;
        let cfg = store::get_config(&self.store, profile_id)?;
        let probe = self.probes.lock().unwrap().get(profile_id).cloned();
        let status = if driver.can_install() && self.installer.installing() {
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
            driver,
            command: cfg.command,
            args: cfg.args,
            // Squire keeps no key for an agent the user signed in themselves.
            has_api_key: driver.signs_in_here()
                && store::get_api_key(&self.store, profile_id)?.is_some(),
            can_install: driver.can_install() && installer::can_install(),
            sign_in_commands: match (driver, probe.as_ref().and_then(|p| p.runtime.as_ref())) {
                (AcpDriver::ClaudeAgent, Some(runtime)) => policy::claude_sign_in_commands(runtime),
                _ => Vec::new(),
            },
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
        let gate = self
            .probe_gates
            .lock()
            .unwrap()
            .entry(profile_id.to_string())
            .or_default()
            .clone();
        let _gate = gate.lock().await;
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
        let driver = match driver_of(profile_id) {
            Ok(driver) => driver,
            Err(error) => {
                return AcpProbeState::unverified(
                    AcpDriver::default(),
                    None,
                    None,
                    String::new(),
                    Some(format!("{error:#}")),
                )
            }
        };
        let resolved = store::get_config(&self.store, profile_id).and_then(|cfg| {
            Ok((
                policy::resolve_runtime(driver, &cfg, &state.config.command_path)?,
                cfg,
            ))
        });
        let (runtime, cfg) = match resolved {
            Ok((Some(runtime), cfg)) => (runtime, cfg),
            Ok((None, _)) => {
                return AcpProbeState::unverified(driver, None, None, missing_runtime(driver), None)
            }
            Err(error) => {
                return AcpProbeState::unverified(
                    driver,
                    None,
                    None,
                    String::new(),
                    Some(format!("{error:#}")),
                )
            }
        };
        match self.probe_runtime(state, driver, &cfg, &runtime).await {
            Ok(probe) => probe,
            Err(error) => AcpProbeState::unverified(
                driver,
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
        driver: AcpDriver,
        cfg: &AcpRuntimeConfig,
        runtime: &ResolvedRuntime,
    ) -> Result<AcpProbeState> {
        let cwd = self.working_dir(state, driver, cfg)?;
        let client = self
            .launch(state, cfg, runtime, &cwd, None, mpsc::unbounded_channel().0)
            .await?;
        let adapter = initialize(driver, &client).await?;
        let detail = match policy::verify_adapter(driver, &adapter) {
            Ok(detail) => detail,
            Err(reason) => {
                return Ok(AcpProbeState::unverified(
                    driver,
                    Some(runtime.clone()),
                    Some(adapter),
                    reason,
                    None,
                ))
            }
        };
        let setup = probe_setup(driver);
        let opened = tokio::time::timeout(
            PROBE_TIMEOUT,
            with_preferred_auth(&client, cfg, SessionOpen::New, &cwd, &setup),
        )
        .await;
        let (auth_state, options, error) = match opened {
            Ok(Ok(opened)) if driver == AcpDriver::ClaudeAgent => {
                match self.claude_signed_in(state, cfg, runtime, &cwd).await {
                    Ok(true) => (AcpAuthState::Authenticated, opened.options, None),
                    Ok(false) => (
                        AcpAuthState::AuthRequired,
                        DiscoveredOptions::default(),
                        None,
                    ),
                    // The session opened, so chats can still try; a refused
                    // prompt says how to sign in and checks again.
                    Err(error) => {
                        tracing::warn!("Could not read Claude Code's sign-in status: {error:#}");
                        (AcpAuthState::Authenticated, opened.options, None)
                    }
                }
            }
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
                Some(format!(
                    "Timed out opening {}'s discovery session.",
                    driver.product()
                )),
            ),
        };
        Ok(AcpProbeState {
            driver,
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
        state: &AppState,
        cfg: &AcpRuntimeConfig,
        runtime: &ResolvedRuntime,
        cwd: &Path,
        mcp: Option<McpEndpoint<'_>>,
        events: mpsc::UnboundedSender<SessionEvent>,
    ) -> Result<AcpClientHandle> {
        let launch = self.prepare(state, cfg, runtime, cwd, mcp).await?;
        AcpClientHandle::spawn(launch, events).await
    }

    /// Lays out how `runtime` is started for `cfg`'s driver, without starting it.
    async fn prepare(
        &self,
        state: &AppState,
        cfg: &AcpRuntimeConfig,
        runtime: &ResolvedRuntime,
        cwd: &Path,
        mcp: Option<McpEndpoint<'_>>,
    ) -> Result<policy::PreparedLaunch> {
        let driver = driver_of(&cfg.profile_id)?;
        let api_key = store::get_api_key(&self.store, &cfg.profile_id)?;
        // Only an npm install of the Claude Code adapter runs on Node.js; the
        // embedded one is unpacked off the async workers, on first need.
        let node_dir = if driver == AcpDriver::ClaudeAgent
            && policy::needs_node(Path::new(&runtime.command))
        {
            let home = self.squire_home.clone();
            tokio::task::spawn_blocking(move || crate::node_runtime::ensure(&home))
                .await
                .ok()
                .and_then(Result::ok)
                .and_then(|node| node.parent().map(Path::to_path_buf))
        } else {
            None
        };
        policy::prepare_launch(&LaunchContext {
            driver,
            squire_home: &self.squire_home,
            profile_id: &cfg.profile_id,
            runtime,
            api_key: api_key.as_deref(),
            cwd,
            mcp,
            command_path: &state.config.command_path,
            node_dir: node_dir.as_deref(),
        })
    }

    /// Whether Claude Code is signed in, from its CLI's own `auth status`, run
    /// through the adapter (`--cli`) with the environment a session gets. The
    /// adapter opens a session signed out and refuses only its first prompt,
    /// so `session/new` cannot tell the probe this.
    async fn claude_signed_in(
        &self,
        state: &AppState,
        cfg: &AcpRuntimeConfig,
        runtime: &ResolvedRuntime,
        cwd: &Path,
    ) -> Result<bool> {
        let launch = self.prepare(state, cfg, runtime, cwd, None).await?;
        let mut command = tokio::process::Command::new(&launch.command);
        command
            .args(&launch.args)
            .args(["--cli", "auth", "status"])
            .envs(&launch.env)
            .current_dir(&launch.cwd)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        for name in &launch.env_remove {
            command.env_remove(name);
        }
        let output = tokio::time::timeout(PROBE_TIMEOUT, command.output())
            .await
            .context("Claude Code didn't report its sign-in status in time")??;
        let status: Value = serde_json::from_slice(&output.stdout)
            .context("Claude Code's sign-in status wasn't readable")?;
        Ok(status.get("loggedIn").and_then(Value::as_bool) == Some(true))
    }

    /// A verified client for one-off account requests: no MCP route and
    /// nothing listening to its updates.
    async fn account_client(
        &self,
        state: &AppState,
        profile_id: &str,
    ) -> Result<(AcpClientHandle, AdapterInfo)> {
        let driver = driver_of(profile_id)?;
        let cfg = store::get_config(&self.store, profile_id)?;
        let runtime = policy::resolve_runtime(driver, &cfg, &state.config.command_path)?
            .with_context(|| missing_runtime(driver))?;
        let cwd = self.working_dir(state, driver, &cfg)?;
        let client = self
            .launch(
                state,
                &cfg,
                &runtime,
                &cwd,
                None,
                mpsc::unbounded_channel().0,
            )
            .await?;
        let adapter = initialize(driver, &client).await?;
        policy::verify_adapter(driver, &adapter).map_err(|reason| anyhow!(reason))?;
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
    /// checks it. Only Antigravity has one: Claude Code's adapter is the
    /// user's own install.
    pub async fn install(&self, state: &AppState, profile_id: &str) -> Result<AcpStatusView> {
        ensure!(
            driver_of(profile_id)?.can_install(),
            "Squire installs Antigravity itself. Install the Claude Code adapter as described in Settings."
        );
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
        ensure!(
            driver_of(profile_id)?.signs_in_here(),
            "Sign in to Claude Code in a terminal. Squire does not sign in for you."
        );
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

    /// Signs Antigravity out. Claude Code's login is shared with the user's
    /// own terminal, so signing out here would sign them out there too.
    pub async fn logout(&self, state: &AppState, profile_id: &str) -> Result<AcpStatusView> {
        ensure!(
            driver_of(profile_id)?.signs_in_here(),
            "Sign out from Claude Code in a terminal."
        );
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

    /// Deletes the agent's own stored copy of a Conversation's session. Claude
    /// Code keeps each session as a transcript under its configuration
    /// directory, and `claude --resume` lists it. What to delete is read now,
    /// before the Conversation's rows go; the agent is asked in the background,
    /// so deleting a chat never waits on it. A failure is logged.
    pub fn forget_agent_session(&self, state: &AppState, conversation_id: &str) {
        let target = match self.stored_claude_session(conversation_id) {
            Ok(Some(target)) => target,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(
                    conversation = %conversation_id,
                    "Could not read the agent's stored session: {error:#}"
                );
                return;
            }
        };
        let (profile_id, agent_session_id) = target;
        let state = state.clone();
        let conversation_id = conversation_id.to_string();
        tokio::spawn(async move {
            if let Err(error) = state
                .acp
                .delete_agent_session(&state, &profile_id, &agent_session_id)
                .await
            {
                tracing::warn!(
                    conversation = %conversation_id,
                    "Could not delete the agent's stored session: {error:#}"
                );
            }
        });
    }

    /// The profile and agent session id of a Claude Code Conversation, if it
    /// opened one.
    fn stored_claude_session(&self, conversation_id: &str) -> Result<Option<(String, String)>> {
        let Some(profile_id) = store::conversation_profile(&self.store, conversation_id)? else {
            return Ok(None);
        };
        if AcpDriver::for_profile(&profile_id) != Some(AcpDriver::ClaudeAgent) {
            return Ok(None);
        }
        Ok(store::get_session(&self.store, conversation_id)?
            .map(|stored| (profile_id, stored.agent_session_id)))
    }

    async fn delete_agent_session(
        &self,
        state: &AppState,
        profile_id: &str,
        agent_session_id: &str,
    ) -> Result<()> {
        let (client, adapter) = self.account_client(state, profile_id).await?;
        if !adapter.capabilities.delete_session {
            return Ok(());
        }
        tokio::time::timeout(PROBE_TIMEOUT, client.delete_session(agent_session_id))
            .await
            .context("Deleting the agent's stored session timed out")??;
        Ok(())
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

    /// The folder an agent process starts in and its sessions open with.
    /// Antigravity reads files there without asking, whatever its settings
    /// deny, so it gets an empty folder of its own; it reaches the user's
    /// files only through Squire's tools. Claude Code, whose own tools are
    /// off, gets the first workspace root as its project.
    fn working_dir(
        &self,
        state: &AppState,
        driver: AcpDriver,
        cfg: &AcpRuntimeConfig,
    ) -> Result<PathBuf> {
        match driver {
            AcpDriver::Antigravity => {
                policy::antigravity_workdir(&self.squire_home, &cfg.profile_id)
            }
            AcpDriver::ClaudeAgent => policy::resolve_working_dir(state),
        }
    }

    async fn ensure_session(
        &self,
        state: &AppState,
        conversation_id: &str,
        model: &ModelRef,
    ) -> Result<Arc<LiveAcpSession>> {
        self.ensure_session_from(state, conversation_id, model, None)
            .await
    }

    /// Like `ensure_session`; a Conversation with no agent session yet opens
    /// one as a fork of `fork`, when given.
    async fn ensure_session_from(
        &self,
        state: &AppState,
        conversation_id: &str,
        model: &ModelRef,
        fork: Option<&StoredAcpSession>,
    ) -> Result<Arc<LiveAcpSession>> {
        if let Some(live) = self.sessions.lock().unwrap().get(conversation_id).cloned() {
            live.touch();
            return Ok(live);
        }
        let route = self.mcp_bridge.register(conversation_id)?;
        let (session, updates) = match self
            .open_session(state, conversation_id, model, route.clone(), fork)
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
            let cap = acp_max_live_sessions(session.driver);
            let mut evicted = Vec::new();
            let driver = session.driver;
            while sessions
                .values()
                .filter(|live| live.driver == driver)
                .count()
                >= cap
            {
                let oldest = sessions
                    .iter()
                    .filter(|(id, live)| {
                        id.as_str() != conversation_id && live.driver == driver && live.is_idle()
                    })
                    .min_by_key(|(_, live)| live.last_used_at())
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
        fork: Option<&StoredAcpSession>,
    ) -> Result<(Arc<LiveAcpSession>, mpsc::UnboundedReceiver<SessionEvent>)> {
        let driver = driver_of(&model.profile_id)?;
        let cfg = store::get_config(&self.store, &model.profile_id)?;
        let runtime = policy::resolve_runtime(driver, &cfg, &state.config.command_path)?
            .with_context(|| missing_runtime(driver))?;
        let stored = store::get_session(&self.store, conversation_id)?;
        let cwd = match (&stored, fork) {
            // Antigravity always starts in its empty folder, whatever an
            // older session stored (see `working_dir`).
            _ if driver == AcpDriver::Antigravity => self.working_dir(state, driver, &cfg)?,
            (Some(stored), _) => PathBuf::from(&stored.cwd),
            // A fork works in the folder of the session it copies.
            (None, Some(source)) => PathBuf::from(&source.cwd),
            (None, None) => self.working_dir(state, driver, &cfg)?,
        };
        let (events, updates) = mpsc::unbounded_channel();
        let url = route.url(state.config.web_port);
        let mcp = McpEndpoint {
            url: &url,
            token: route.token(),
        };
        let handle = self
            .launch(state, &cfg, &runtime, &cwd, Some(mcp), events.clone())
            .await?;
        let adapter = initialize(driver, &handle).await?;
        policy::verify_adapter(driver, &adapter)
            .map_err(|reason| anyhow!("Refusing to start the session: {reason}"))?;
        let caps = adapter.capabilities;
        let how = match &stored {
            Some(stored) if caps.resume_session => SessionOpen::Resume(&stored.agent_session_id),
            Some(stored) if caps.load_session => SessionOpen::Load(&stored.agent_session_id),
            Some(_) => return Err(AgentError::AcpSessionEnded.into()),
            None => match fork {
                Some(source) if caps.fork_session => SessionOpen::Fork(&source.agent_session_id),
                Some(_) => return Err(AgentError::AcpCannotBranch.into()),
                None => SessionOpen::New,
            },
        };
        let setup = chat_setup(state, driver, caps, &cwd, &url, route.token())?;
        let opened = with_preferred_auth(&handle, &cfg, how, &cwd, &setup).await?;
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
            driver,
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

/// Starts the ACP conversation. When the agent dies first, the error carries
/// what it last printed rather than the transport's bare complaint.
async fn initialize(driver: AcpDriver, client: &AcpClientHandle) -> Result<AdapterInfo> {
    let Ok(result) = tokio::time::timeout(PROBE_TIMEOUT, client.initialize()).await else {
        bail!(
            "{} didn't respond within {} seconds of starting.",
            driver.product(),
            PROBE_TIMEOUT.as_secs()
        );
    };
    let Err(error) = result else {
        return result;
    };
    let said = client.stderr_tail().await;
    if said.is_empty() {
        return Err(error.context("The agent stopped before it finished starting".to_string()));
    }
    bail!(
        "{} stopped before it finished starting. Its last output:\n{said}",
        driver.product()
    )
}

/// Opens a session; if the agent wants a sign-in first and the user chose a
/// method before (an API key, say), signs in with it and opens it again.
async fn with_preferred_auth(
    client: &AcpClientHandle,
    cfg: &AcpRuntimeConfig,
    how: SessionOpen<'_>,
    cwd: &Path,
    setup: &AcpSessionSetup<'_>,
) -> Result<SessionOpened> {
    let error = match client.open_session(how, cwd, setup).await {
        Err(error) if is_auth_required(&error) => error,
        other => return other,
    };
    let Some(method) = cfg.preferred_auth.as_deref() else {
        return Err(error);
    };
    if let Err(auth_error) = client.authenticate(method).await {
        tracing::warn!("Signing in with `{method}` failed: {auth_error:#}");
        return Err(error);
    }
    client.open_session(how, cwd, setup).await
}

fn driver_of(profile_id: &str) -> Result<AcpDriver> {
    AcpDriver::for_profile(profile_id)
        .with_context(|| format!("`{profile_id}` is not an ACP provider Squire can run."))
}

fn not_checked(profile_id: &str) -> String {
    AcpDriver::for_profile(profile_id).map_or_else(
        || "Squire is checking this provider. Try again in a moment.".to_string(),
        |driver| driver.not_checked().to_string(),
    )
}

/// Why no runtime was found, with what to install for the drivers Squire
/// cannot install itself.
fn missing_runtime(driver: AcpDriver) -> String {
    match driver {
        AcpDriver::Antigravity => driver.not_installed().to_string(),
        AcpDriver::ClaudeAgent => {
            format!("{} {}", driver.not_installed(), policy::install_hint())
        }
    }
}

/// A probe opens a session with no tools, no roots and no system prompt: it
/// only learns what the adapter offers and whether it is signed in.
fn probe_setup(driver: AcpDriver) -> AcpSessionSetup<'static> {
    AcpSessionSetup {
        driver,
        capabilities: AcpCapabilities::default(),
        mcp: None,
        additional_directories: Vec::new(),
        system_prompt: None,
    }
}

/// What a chat session opens with. Antigravity's launch files already carry
/// its MCP server, so it takes nothing here; Claude Code is configured by the
/// request, and reaches Squire only through this session's route.
fn chat_setup<'a>(
    state: &AppState,
    driver: AcpDriver,
    capabilities: AcpCapabilities,
    cwd: &Path,
    url: &'a str,
    token: &'a str,
) -> Result<AcpSessionSetup<'a>> {
    if driver != AcpDriver::ClaudeAgent {
        return Ok(probe_setup(driver));
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for root in crate::roots::list(state)? {
        let root = PathBuf::from(root.path);
        if root != cwd && !roots.contains(&root) {
            roots.push(root);
        }
    }
    Ok(AcpSessionSetup {
        driver,
        capabilities,
        mcp: Some(McpEndpoint { url, token }),
        additional_directories: roots,
        system_prompt: Some(policy::agent_prompt()),
    })
}

pub fn spawn_probe(state: &AppState, profile_id: &str) {
    let state = state.clone();
    let profile_id = profile_id.to_string();
    tokio::spawn(async move { state.acp.probe(&state, &profile_id).await });
}

/// Checks a provider at startup when this computer has used it before, so
/// its chats are ready without launching a runtime for everyone else. Claude
/// Code is also checked when its adapter is installed here: the model picker
/// lists a provider only once a check found it ready, and the user installs
/// this adapter themselves, so finding it is the sign they mean to use it.
pub fn check_on_startup(state: &AppState) {
    for profile_id in [ANTIGRAVITY, CLAUDE_AGENT] {
        match store::has_history(&state.store, profile_id) {
            Ok(true) => spawn_probe(state, profile_id),
            Ok(false) if profile_id == CLAUDE_AGENT && claude_adapter_present(state) => {
                spawn_probe(state, profile_id)
            }
            Ok(false) => {}
            Err(error) => tracing::warn!(
                "Could not read this computer's {profile_id} setup history: {error:#}"
            ),
        }
    }
}

/// Whether a Claude Code adapter is installed or configured on this computer:
/// a lookup on disk, launching nothing.
fn claude_adapter_present(state: &AppState) -> bool {
    store::get_config(&state.store, CLAUDE_AGENT)
        .and_then(|cfg| {
            policy::resolve_runtime(AcpDriver::ClaudeAgent, &cfg, &state.config.command_path)
        })
        .map_or(true, |runtime| runtime.is_some())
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
        let outcome = run_turn(&state, id, &model, &native_options, &handle, run.clone()).await;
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

/// Branches an agent chat from its latest message. The agent keeps the chat's
/// history, so the branch gets a copy of the agent's session
/// (`session/fork`), opened in the branch's own process with its own tool
/// route. Agents copy whole sessions, not a session up to a given message, so
/// only the latest message can be branched from.
pub(crate) async fn branch(
    state: &AppState,
    id: &str,
    mid: &str,
) -> Result<conversations::Conversation> {
    let parent = conversations::get(state, id)?.ok_or(conversations::StoreError::NotFound)?;
    let model = parent
        .current_model
        .clone()
        .ok_or(AgentError::NoModelConfigured)?;
    let latest = {
        let id = id.to_string();
        state.store.read_blocking(move |db| {
            use rusqlite::OptionalExtension;
            Ok(db
                .query_row(
                    "SELECT id FROM messages WHERE conversation_id = ?1 ORDER BY seq DESC LIMIT 1",
                    [&id],
                    |r| r.get::<_, i64>(0),
                )
                .optional()?)
        })?
    };
    if latest.map(|latest| latest.to_string()).as_deref() != Some(mid) {
        return Err(AgentError::AcpBranchLatestOnly.into());
    }
    // Nothing to copy until the agent has run a turn.
    let source = store::get_session(&state.store, id)?.ok_or(AgentError::AcpBranchLatestOnly)?;
    // No turn may start in the parent while its session is copied.
    let _hold = state.agent.hold(id)?;
    let branch = conversations::remember::branch(state, id, mid)?;
    if let Err(error) = state
        .acp
        .ensure_session_from(state, &branch.id, &model, Some(&source))
        .await
    {
        if let Err(cleanup) = conversations::delete(state, &branch.id) {
            tracing::error!(
                "Failed to remove branch {} after its fork failed ({error:#}): {cleanup:#}",
                branch.id
            );
        }
        return Err(error);
    }
    events::conversation_updated(state, &branch.id);
    conversations::get(state, &branch.id)?.ok_or_else(|| conversations::StoreError::NotFound.into())
}

async fn run_turn(
    state: &AppState,
    conversation_id: &str,
    model: &ModelRef,
    native_options: &Value,
    handle: &ExecutionHandle,
    run: Option<crate::routines::types::RunContext>,
) -> Result<(String, Option<Usage>)> {
    let cancel = handle.cancel_token();
    // `Send now` presses before this point are answered by this turn, which
    // already carries every queued Message consumed so far.
    handle.reset_send_now();
    let send_now = handle.send_now_token();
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
    let result = session.prompt(blocks, cancel, &send_now).await;
    session.route.end_turn();
    let output = session.collect(SessionEvent::TurnFinished).await?;

    // `Send now` stops the agent's turn like Stop does, but the execution
    // goes on: the queue drains into the next turn.
    let preempted = !cancel.is_cancelled() && send_now.is_cancelled();
    let cut_short = cancel.is_cancelled() || result.as_ref().is_ok_and(PromptResult::cancelled);
    let stopped = cut_short && !preempted;
    let (status, usage, error) = match &result {
        _ if cut_short => ("cancelled", None, None),
        Ok(prompt) => ("completed", prompt.usage, None),
        Err(error) => ("error", None, Some(describe_error(state, model, error))),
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
        Ok(_) if preempted && cut_short => Ok(("cancelled".to_string(), usage)),
        Ok(prompt) => Ok((prompt.stop_reason.to_string(), usage)),
        Err(error) => Err(error),
    }
}

/// How a failed turn is reported: how to sign in when Claude Code is signed
/// out, otherwise the agent's own message. The shape of
/// Claude Code's usage-limit error has not been seen yet (plan 048, D12), so
/// the agent's error `data` is logged for the record instead of guessed at.
fn describe_error(state: &AppState, model: &ModelRef, error: &anyhow::Error) -> String {
    if AcpDriver::for_profile(&model.profile_id) == Some(AcpDriver::ClaudeAgent) {
        // Claude Code opens a session signed out and refuses the prompt
        // instead: say how to sign in, and check again so Settings agrees.
        if is_auth_required(error) {
            spawn_probe(state, &model.profile_id);
            return AcpDriver::ClaudeAgent.sign_in_required().to_string();
        }
        if let Some(data) = client::error_data(error) {
            tracing::info!(target: "squire_acp", "Claude Code turn failed; error data: {data}");
        }
    }
    format!("{error:#}")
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
                    tracing::info!(conversation = %conversation_id, "{} session ended: {reason}", live.driver.product());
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
            driver: AcpDriver::Antigravity,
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
        let no_runtime = AcpDriver::Antigravity.not_installed();
        let missing =
            AcpProbeState::unverified(AcpDriver::Antigravity, None, None, no_runtime.into(), None);
        assert_eq!(missing.status(), AcpStatus::Missing);
        assert_eq!(missing.problem().as_deref(), Some(no_runtime));

        let failed = AcpProbeState::unverified(
            AcpDriver::Antigravity,
            None,
            None,
            String::new(),
            Some("boom".into()),
        );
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
