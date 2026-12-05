//! Squire's own agent runtime (plan 008). Owns the active execution per
//! Conversation; many Conversations may execute at once, each at most one.
//!
//! Model responses stream display-only previews and are committed atomically. Tool
//! calls run through the native tool layer and are recorded on the
//! Conversation. Same-model Messages sent while an execution runs are queued
//! and drained as soon as the tool call they arrived during finishes, or
//! early with `Send now`.

mod background_compaction;
pub mod context;
mod execution;
mod switching;
#[cfg(test)]
pub(crate) mod test_support;
pub(crate) use execution::{settle_turn, Interrupt};
pub use switching::{branch_with_compaction, send_with_switch};

pub mod tools;

use crate::{
    conversations::{self, events, Consumed, StoreError, StoredMessage},
    providers::{
        catalog::{ModelCatalog, ModelMetadata},
        store::{ModelInfo, ModelPrefs, ProfileInput},
        types::{ModelProvider, ModelRef},
        ProfileInfo, ProviderRegistry,
    },
    state::AppState,
};
use anyhow::Result;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard},
    time::{Duration, Instant},
};

/// How long a provider's model list is reused before discovery asks the
/// provider again. Searching and paging the list hit this cache, not the
/// provider, on every keystroke.
const DISCOVERY_TTL: Duration = Duration::from_secs(60);
use tokio_util::sync::CancellationToken;

/// Request errors a client can fix (mapped to HTTP 400).
#[derive(Debug, PartialEq, Eq)]
pub enum AgentError {
    EmptyMessage,
    NoModelConfigured,
    UnknownProfile(String),
    /// A send that changes the model is disabled while an execution runs.
    ModelChangeWhileRunning,
    QueueEmpty,
    /// The ACP provider cannot run a chat yet; the text says why.
    AcpNotReady(String),
    /// ACP agents keep their own history, so earlier turns cannot be rewritten.
    AcpRewrite,
    AcpProviderSwitch,
    AcpSessionEnded,
    /// Agents copy whole sessions, so an agent chat branches only from its
    /// latest message, once the agent has answered.
    AcpBranchLatestOnly,
    /// The agent cannot copy a session.
    AcpCannotBranch,
}

impl std::fmt::Display for AgentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AgentError::EmptyMessage => write!(f, "empty_message"),
            AgentError::NoModelConfigured => write!(
                f,
                "No model is configured. Add a provider profile and choose a model."
            ),
            AgentError::UnknownProfile(id) => write!(f, "Unknown provider profile: {id}"),
            AgentError::ModelChangeWhileRunning => write!(
                f,
                "Wait for Squire to finish, or stop it, before sending with a different model."
            ),
            AgentError::QueueEmpty => write!(f, "There are no queued messages to send."),
            AgentError::AcpNotReady(reason) => write!(f, "{reason}"),
            AgentError::AcpRewrite => write!(f, "Messages in an agent chat cannot be edited."),
            AgentError::AcpBranchLatestOnly => write!(
                f,
                "An agent chat can only be branched from its latest reply."
            ),
            AgentError::AcpCannotBranch => write!(f, "This agent cannot branch a chat."),
            AgentError::AcpProviderSwitch => write!(
                f,
                "Start a new chat to switch between this agent and another provider."
            ),
            AgentError::AcpSessionEnded => write!(
                f,
                "This agent session ended and cannot be resumed. Start a new chat."
            ),
        }
    }
}

impl std::error::Error for AgentError {}

/// Runtime handle for the one active execution of a Conversation.
#[derive(Clone)]
pub(crate) struct ExecutionHandle {
    /// Stop: cancels model generation and skips calls that have not started.
    cancel: CancellationToken,
    /// `Send now`: fired once per request and replaced after each drain.
    send_now: Arc<Mutex<CancellationToken>>,
    /// Fired when the execution has fully ended and released the
    /// Conversation, including any started tool call.
    finished: CancellationToken,
}

impl ExecutionHandle {
    fn new() -> Self {
        Self {
            cancel: CancellationToken::new(),
            send_now: Arc::new(Mutex::new(CancellationToken::new())),
            finished: CancellationToken::new(),
        }
    }

    pub(crate) fn cancel_token(&self) -> &CancellationToken {
        &self.cancel
    }

    pub(crate) fn send_now_token(&self) -> CancellationToken {
        self.send_now.lock().unwrap().clone()
    }

    pub(crate) fn reset_send_now(&self) {
        *self.send_now.lock().unwrap() = CancellationToken::new();
    }
}

#[derive(Default)]
struct Activity {
    executions: HashMap<String, ExecutionHandle>,
    /// Conversations being deleted: no execution may start or continue.
    deleting: HashSet<String>,
    switching: HashSet<String>,
    /// Background jobs that finished while their chat was running, told to
    /// the model when that execution's last turn ends.
    finished_jobs: HashMap<String, Vec<conversations::JobNotice>>,
}

impl Activity {
    /// Edits and branches need a Conversation that exists and is not running.
    fn ensure_idle(&self, conversation_id: &str) -> Result<()> {
        if self.deleting.contains(conversation_id) {
            return Err(StoreError::NotFound.into());
        }
        if self.executions.contains_key(conversation_id) {
            return Err(StoreError::Busy.into());
        }
        Ok(())
    }

    /// Registers a new execution for an idle conversation.
    fn claim(&mut self, conversation_id: &str) -> Result<ExecutionHandle> {
        self.ensure_idle(conversation_id)?;
        if self.switching.contains(conversation_id) {
            return Err(StoreError::Busy.into());
        }
        let handle = ExecutionHandle::new();
        self.executions
            .insert(conversation_id.to_string(), handle.clone());
        Ok(handle)
    }

    fn release(&mut self, conversation_id: &str) {
        self.switching.remove(conversation_id);
        // A stopped or failed execution does not resume on its own; the
        // results stay in the jobs' calls for check_job.
        self.finished_jobs.remove(conversation_id);
        if let Some(handle) = self.executions.remove(conversation_id) {
            handle.finished.cancel();
        }
    }

    /// Checks whether `conversation_id` is deletable/switching; if already
    /// running, preempts it and returns `Ok(true)`. A native execution drains
    /// the queue at its next step; an ACP one stops the agent's turn first.
    fn check_or_preempt_running(&self, conversation_id: &str) -> Result<bool> {
        if self.deleting.contains(conversation_id) {
            return Err(StoreError::NotFound.into());
        }
        if self.switching.contains(conversation_id) {
            return Err(StoreError::Busy.into());
        }
        if let Some(handle) = self.executions.get(conversation_id) {
            handle.send_now_token().cancel();
            return Ok(true);
        }
        Ok(false)
    }
}

/// See [`AgentRuntime::hold`].
pub(crate) struct Hold<'a> {
    runtime: &'a AgentRuntime,
    conversation_id: String,
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.runtime
            .activity
            .lock()
            .unwrap()
            .switching
            .remove(&self.conversation_id);
    }
}

pub struct AgentRuntime {
    providers: RwLock<ProviderRegistry>,
    activity: Mutex<Activity>,
    /// Per model: the largest request it has served, loaded once from the
    /// transcript and raised as new usage arrives.
    served: Mutex<HashMap<(String, String), u64>>,
    /// Per profile: the model IDs its provider last listed, and when.
    discovered: Mutex<HashMap<String, (Instant, Vec<String>)>>,
    /// One speculative, not-yet-applied compaction per conversation.
    precomputed: Mutex<HashMap<String, background_compaction::Pending>>,
}

impl AgentRuntime {
    pub fn new(providers: ProviderRegistry) -> Self {
        Self {
            providers: RwLock::new(providers),
            activity: Mutex::new(Activity::default()),
            served: Mutex::default(),
            discovered: Mutex::default(),
            precomputed: Mutex::default(),
        }
    }

    fn registry(&self) -> RwLockReadGuard<'_, ProviderRegistry> {
        self.providers.read().expect("provider registry")
    }

    fn registry_mut(&self) -> RwLockWriteGuard<'_, ProviderRegistry> {
        self.providers.write().expect("provider registry")
    }

    pub(crate) fn forget_discovery(&self, id: &str) {
        self.discovered.lock().expect("discovery cache").remove(id);
    }

    /// Keeps an idle Conversation from starting an execution until the
    /// returned guard drops; sends meanwhile are refused as busy.
    pub(crate) fn hold(&self, conversation_id: &str) -> Result<Hold<'_>> {
        let mut activity = self.activity.lock().unwrap();
        activity.ensure_idle(conversation_id)?;
        if !activity.switching.insert(conversation_id.to_string()) {
            return Err(StoreError::Busy.into());
        }
        Ok(Hold {
            runtime: self,
            conversation_id: conversation_id.to_string(),
        })
    }

    pub(crate) fn is_acp_profile(&self, id: &str) -> bool {
        self.registry().profile_kind(id) == Some("acp")
    }

    fn served(&self, state: &AppState, model: &ModelRef) -> Result<u64> {
        let key = (model.profile_id.clone(), model.model_id.clone());
        if let Some(tokens) = self.served.lock().expect("served").get(&key) {
            return Ok(*tokens);
        }
        let stored = conversations::largest_request(state, model)?;
        let mut served = self.served.lock().expect("served");
        let tokens = served.entry(key).or_default();
        *tokens = (*tokens).max(stored);
        Ok(*tokens)
    }

    /// Records a request the model just served. Unloaded models read it
    /// from the transcript on first use instead.
    pub(crate) fn note_served(&self, model: &ModelRef, tokens: u64) {
        let key = (model.profile_id.clone(), model.model_id.clone());
        if let Some(served) = self.served.lock().expect("served").get_mut(&key) {
            *served = (*served).max(tokens);
        }
    }

    pub fn profiles(&self) -> Vec<ProfileInfo> {
        self.registry().profiles()
    }

    pub fn default_model(&self) -> Option<ModelRef> {
        self.registry().default_model()
    }

    pub fn chatgpt(&self) -> Result<Arc<crate::chatgpt::Manager>> {
        self.registry()
            .chatgpt()
            .ok_or_else(|| anyhow::anyhow!("ChatGPT authentication is unavailable"))
    }

    pub fn metadata(&self, model: &ModelRef) -> Result<ModelMetadata> {
        self.registry().metadata(model)
    }

    pub fn model_prefs(&self, model: &ModelRef) -> Result<ModelPrefs> {
        self.registry().prefs(model)
    }

    pub fn save_profile(&self, id: Option<&str>, input: ProfileInput) -> Result<ProfileInfo> {
        let saved = self.registry_mut().save_profile(id, input)?;
        // A new key or endpoint can change what the provider lists.
        self.forget_discovery(&saved.id);
        Ok(saved)
    }

    pub fn delete_profile(&self, id: &str) -> Result<()> {
        self.registry_mut().delete_profile(id)?;
        self.forget_discovery(id);
        Ok(())
    }

    pub fn save_model_prefs(&self, model: &ModelRef, prefs: &ModelPrefs) -> Result<()> {
        self.registry().save_prefs(model, prefs)
    }

    #[cfg(test)]
    pub(crate) fn insert_test_provider(
        &self,
        id: &str,
        provider: Arc<dyn crate::providers::types::ModelProvider>,
    ) {
        self.registry_mut().insert(
            ProfileInfo {
                id: id.into(),
                display_name: id.into(),
                kind: "custom".into(),
                base_url: "http://127.0.0.1:0".into(),
                builtin: false,
                configured: true,
                key_hint: String::new(),
                key_label: String::new(),
                key_placeholder: String::new(),
                doc_url: String::new(),
                icon: String::new(),
                takes_api_key: true,
            },
            provider,
        );
    }

    /// Every model a profile offers. The provider's own list is reused for
    /// `DISCOVERY_TTL` unless `fresh` asks for a new one (the Refresh button).
    pub async fn discover_models(&self, id: &str, fresh: bool) -> Result<Vec<ModelInfo>> {
        let provider = self
            .provider(id)
            .ok_or_else(|| AgentError::UnknownProfile(id.into()))?;
        // The catalog is cached and already refreshed in the background at
        // startup; discovery returns provider results promptly using existing
        // metadata while a refresh happens independently. Every kind uses the
        // catalog: gateways match models by name. No registry lock is held
        // during either network request.
        spawn_catalog_refresh(self.registry().catalog.clone());
        let cached = if fresh {
            None
        } else {
            self.discovered
                .lock()
                .expect("discovery cache")
                .get(id)
                .filter(|(at, _)| at.elapsed() < DISCOVERY_TTL)
                .map(|(_, ids)| ids.clone())
        };
        let discovery = match cached {
            Some(ids) => Ok(ids),
            None => {
                let listed = provider.list_models().await;
                if let Ok(ids) = &listed {
                    self.discovered
                        .lock()
                        .expect("discovery cache")
                        .insert(id.to_string(), (Instant::now(), ids.clone()));
                }
                listed
            }
        };
        let registry = self.registry();
        // Account-specific and protocol-routed providers have authoritative
        // discovery lists. Saved IDs must not reintroduce unavailable models.
        let kind = registry
            .profile_kind(id)
            .ok_or_else(|| AgentError::UnknownProfile(id.into()))?;
        let mut ids = if matches!(kind, "chatgpt" | "opencode" | "opencode-zen" | "acp") {
            Vec::new()
        } else {
            registry.saved_models(id)?
        };
        match discovery {
            Ok(discovered) => ids.extend(discovered),
            Err(error) if ids.is_empty() => return Err(error),
            Err(_) => {}
        }
        ids.sort();
        ids.dedup();
        registry.model_infos(id, ids)
    }

    /// Warm the disk cache after startup without delaying the HTTP server.
    pub fn schedule_catalog_refresh(&self) {
        let registry = self.registry();
        if !registry.profiles().is_empty() {
            spawn_catalog_refresh(registry.catalog.clone());
        }
    }

    pub fn remember_model(&self, model: &ModelRef, options: &Value) -> Result<()> {
        self.registry_mut().remember(model, options)
    }

    fn provider(&self, profile_id: &str) -> Option<Arc<dyn ModelProvider>> {
        self.registry().get(profile_id)
    }

    pub fn is_active(&self, conversation_id: &str) -> bool {
        self.activity
            .lock()
            .unwrap()
            .executions
            .contains_key(conversation_id)
    }

    /// Requests that the active foreground execution stop. Incomplete model
    /// output is discarded, calls that have not started are skipped, and
    /// queued Messages stay queued. A started native tool call still runs to
    /// completion; the execution ends after it.
    pub fn stop(&self, conversation_id: &str) -> bool {
        match self
            .activity
            .lock()
            .unwrap()
            .executions
            .get(conversation_id)
        {
            Some(handle) => {
                handle.cancel.cancel();
                true
            }
            None => false,
        }
    }

    fn release(&self, conversation_id: &str) {
        self.activity.lock().unwrap().release(conversation_id);
    }
}

fn spawn_catalog_refresh(catalog: Arc<ModelCatalog>) {
    tokio::spawn(async move {
        if let Err(error) = catalog.refresh().await {
            tracing::error!("Model catalog refresh failed: {error:#}");
        }
    });
}

/// The limits the context budget is planned with. Unless the user set them,
/// the context window never reads smaller than the largest request the model
/// has already served: a guessed window for an uncatalogued model must not
/// strand a chat the model itself handled.
pub(crate) fn budget_metadata(state: &AppState, model: &ModelRef) -> Result<ModelMetadata> {
    let mut metadata = state.agent.metadata(model)?;
    if state.agent.model_prefs(model)?.metadata.is_some() {
        return Ok(metadata);
    }
    let served = u32::try_from(state.agent.served(state, model)?).unwrap_or(u32::MAX);
    metadata.context_window = metadata.context_window.max(served);
    Ok(metadata)
}

fn resolve_provider(state: &AppState, model: &ModelRef) -> Result<Arc<dyn ModelProvider>> {
    state
        .agent
        .provider(&model.profile_id)
        .ok_or_else(|| AgentError::UnknownProfile(model.profile_id.clone()).into())
}

pub(crate) fn validate_send_inputs(
    state: &AppState,
    model: &ModelRef,
    options: Value,
) -> Result<(Arc<dyn ModelProvider>, bool, Value)> {
    anyhow::ensure!(!model.model_id.trim().is_empty(), "Model ID is required");
    let provider = resolve_provider(state, model)?;
    let is_acp = state.agent.is_acp_profile(&model.profile_id);
    let native_options = if options.is_null() {
        state.agent.model_prefs(model)?.native_options
    } else {
        options
    };
    anyhow::ensure!(
        native_options.is_null() || native_options.is_object(),
        "Native options must be a JSON object"
    );
    Ok((provider, is_acp, native_options))
}

fn start_execution_events(
    state: &AppState,
    conversation_id: &str,
    model: ModelRef,
    provider: Arc<dyn ModelProvider>,
    native_options: Value,
    handle: ExecutionHandle,
    run: Option<crate::routines::types::RunContext>,
) {
    events::conversation_updated(state, conversation_id);
    events::execution_started(state, conversation_id, &model);
    spawn_execution(
        state,
        conversation_id,
        model,
        provider,
        native_options,
        handle,
        run,
    );
}

pub(crate) fn claim_conversation(
    state: &AppState,
    conversation_id: &str,
) -> Result<ExecutionHandle> {
    state.agent.activity.lock().unwrap().claim(conversation_id)
}

pub(crate) fn release_conversation(state: &AppState, conversation_id: &str) {
    state.agent.release(conversation_id);
}

/// Validate the first send before creating any rows. Conversation creation,
/// the initial message, prompt, attachments, and execution checkpoint commit
/// together, so retries of a client key always return the same conversation.
pub fn create_and_send(
    state: &AppState,
    text: &str,
    requested: Option<ModelRef>,
    options: Value,
    attachments: &[conversations::remember::NewAttachment],
    client_message_id: Option<&str>,
) -> Result<String> {
    let text = text.trim();
    if text.is_empty() && attachments.is_empty() {
        return Err(AgentError::EmptyMessage.into());
    }
    let model = requested
        .or_else(|| state.agent.default_model())
        .ok_or(AgentError::NoModelConfigured)?;
    let (provider, is_acp, native_options) = validate_send_inputs(state, &model, options)?;
    if is_acp {
        state.acp.ensure_ready(state, &model.profile_id)?;
    }
    let prompt = if is_acp {
        String::new()
    } else {
        context::system_prompt(state, text)?
    };
    // As with an ordinary send, a preference-write failure must occur before
    // the transcript transaction can commit.
    state.agent.remember_model(&model, &native_options)?;
    let created = match conversations::create_with_first_turn(
        state,
        text,
        &model,
        &native_options,
        attachments,
        client_message_id,
        &prompt,
    ) {
        Ok(created) => created,
        Err(error) => {
            // The unique client key remains the final arbiter if another
            // writer committed it between validation and insertion.
            if let Some(key) = client_message_id {
                if let Some(existing) = conversations::conversation_by_client_id(state, key)? {
                    return Ok(existing);
                }
            }
            return Err(error);
        }
    };
    let (conversation_id, turn) = match created {
        conversations::FirstTurn::Existing(id) => return Ok(id),
        conversations::FirstTurn::Started {
            conversation_id,
            turn,
        } => (conversation_id, turn),
    };
    let handle = ExecutionHandle::new();
    state
        .agent
        .activity
        .lock()
        .unwrap()
        .executions
        .insert(conversation_id.clone(), handle.clone());
    events::message_appended(state, &conversation_id, &turn.message.id, "user");
    start_execution_events(
        state,
        &conversation_id,
        model,
        provider,
        native_options,
        handle,
        None,
    );
    Ok(conversation_id)
}

#[allow(clippy::too_many_arguments)]
fn send_prepared(
    state: &AppState,
    conversation_id: &str,
    text: &str,
    model: Option<ModelRef>,
    native_options: Value,
    attachments: &[conversations::remember::NewAttachment],
    client_message_id: Option<&str>,
    compaction: Option<&conversations::remember::PreparedCompaction>,
    reserved: Option<ExecutionHandle>,
) -> Result<StoredMessage> {
    let text = text.trim();
    if text.is_empty() && attachments.is_empty() {
        return Err(AgentError::EmptyMessage.into());
    }
    let conversation = conversations::get(state, conversation_id)?.ok_or(StoreError::NotFound)?;
    let requested = model.clone();
    let model = model
        .or_else(|| conversation.current_model.clone())
        .or_else(|| state.agent.default_model())
        .ok_or(AgentError::NoModelConfigured)?;
    let (provider, is_acp, native_options) = validate_send_inputs(state, &model, native_options)?;

    let handle = {
        let mut activity = state.agent.activity.lock().unwrap();
        if activity.deleting.contains(conversation_id) {
            return Err(StoreError::NotFound.into());
        }
        if activity.switching.contains(conversation_id) && reserved.is_none() {
            return Err(StoreError::Busy.into());
        }
        if reserved.is_none() && activity.executions.contains_key(conversation_id) {
            if requested.is_some() && requested != conversation.current_model {
                return Err(AgentError::ModelChangeWhileRunning.into());
            }
            // Enqueue under the lock so the finishing execution's drain
            // either sees this Message or has already released. Compaction
            // runs automatically when the queue joins the active epoch.
            let message = conversations::enqueue_with_attachments(
                state,
                conversation_id,
                text,
                &native_options,
                attachments,
                client_message_id,
            )?;
            drop(activity);
            events::queue_updated(state, conversation_id);
            return Ok(message);
        }
        let handle = reserved.unwrap_or_else(ExecutionHandle::new);
        if handle.cancel.is_cancelled() {
            return Err(StoreError::Busy.into());
        }
        activity.switching.remove(conversation_id);
        activity
            .executions
            .insert(conversation_id.to_string(), handle.clone());
        handle
    };

    let turn = match (|| {
        // The last-used-model preference lives in the unified
        // database and must not turn an already-committed send into an
        // apparent failure. Record it before the transcript commits so a
        // preference-write failure leaves no committed message behind.
        state.agent.remember_model(&model, &native_options)?;
        conversations::begin_turn_with_compaction(
            state,
            conversation_id,
            text,
            &model,
            &native_options,
            attachments,
            compaction,
            client_message_id,
            || {
                if is_acp {
                    Ok(String::new())
                } else {
                    context::system_prompt(state, text)
                }
            },
        )
    })() {
        Ok(turn) => turn,
        Err(error) => {
            state.agent.release(conversation_id);
            return Err(error);
        }
    };
    if !turn.earlier.is_empty() {
        for queued in &turn.earlier {
            events::message_appended(state, conversation_id, &queued.id, "user");
        }
        events::queue_updated(state, conversation_id);
    }
    events::message_appended(state, conversation_id, &turn.message.id, "user");
    start_execution_events(
        state,
        conversation_id,
        model,
        provider,
        native_options,
        handle,
        None,
    );
    Ok(turn.message)
}

pub(crate) fn spawn_execution(
    state: &AppState,
    conversation_id: &str,
    model: ModelRef,
    provider: Arc<dyn ModelProvider>,
    native_options: Value,
    handle: ExecutionHandle,
    run: Option<crate::routines::types::RunContext>,
) {
    if state.agent.is_acp_profile(&model.profile_id) {
        tokio::spawn(crate::acp::run_execution(
            state.clone(),
            conversation_id.to_string(),
            model,
            native_options,
            handle,
            run,
        ));
        return;
    }
    tokio::spawn(execution::run(
        state.clone(),
        conversation_id.to_string(),
        model,
        provider,
        native_options,
        handle,
        run,
    ));
}

/// A chat's background job finished. An idle chat starts a turn with the
/// result. A running one gets it when its current execution's last turn
/// ends, unless the model collects it with `check_job` first.
pub fn job_finished(state: &AppState, conversation_id: &str, notice: conversations::JobNotice) {
    let handle = {
        let mut activity = state.agent.activity.lock().unwrap();
        if activity.deleting.contains(conversation_id) {
            return;
        }
        if activity.executions.contains_key(conversation_id) {
            activity
                .finished_jobs
                .entry(conversation_id.to_string())
                .or_default()
                .push(notice);
            return;
        }
        match activity.claim(conversation_id) {
            Ok(handle) => handle,
            Err(_) => return,
        }
    };
    if let Err(error) = start_job_wake(state, conversation_id, &[notice], handle) {
        state.agent.release(conversation_id);
        tracing::warn!(
            conversation = conversation_id,
            "Could not resume the conversation after its background job: {error:#}"
        );
    }
}

/// The model collected a finished job's result itself; it needs no wake.
pub fn job_delivered(state: &AppState, conversation_id: &str, job_id: &str) {
    let mut activity = state.agent.activity.lock().unwrap();
    if let Some(notices) = activity.finished_jobs.get_mut(conversation_id) {
        notices.retain(|notice| notice.job.id != job_id);
        if notices.is_empty() {
            activity.finished_jobs.remove(conversation_id);
        }
    }
}

fn start_job_wake(
    state: &AppState,
    conversation_id: &str,
    notices: &[conversations::JobNotice],
    handle: ExecutionHandle,
) -> Result<()> {
    let conversation = conversations::get(state, conversation_id)?.ok_or(StoreError::NotFound)?;
    let run = notices.iter().find_map(|notice| notice.run.clone());
    // A job started by a routine run continues that run on its routine's
    // current model (§1.3, §4.3).
    let run_model = match &run {
        Some(context) => crate::routines::dispatch::run_model(state, context.run_id)?,
        None => None,
    };
    let model = run_model
        .or_else(|| conversation.current_model.clone())
        .or_else(|| state.agent.default_model())
        .ok_or(AgentError::NoModelConfigured)?;
    resolve_provider(state, &model)?;
    let Some(consumed) = conversations::begin_job_wake(state, conversation_id, &model, notices)?
    else {
        state.agent.release(conversation_id);
        return Ok(());
    };
    let (provider, _, native_options) =
        validate_send_inputs(state, &model, consumed.native_options)?;
    // Reopen the run only once its execution is certain to start, so that
    // execution's end closes it again.
    if let Some(context) = &run {
        if let Err(error) = crate::routines::dispatch::reopen_run(state, context.run_id) {
            tracing::warn!(
                run_id = context.run_id,
                "Could not reopen routine run: {error:#}"
            );
        }
    }
    for message in &consumed.messages {
        events::message_appended(state, conversation_id, &message.id, "user");
    }
    start_execution_events(
        state,
        conversation_id,
        model,
        provider,
        native_options,
        handle,
        run,
    );
    Ok(())
}

/// Summarizes earlier context again after a failed summary, as the first
/// step of a retry.
async fn retry_compaction(
    state: &AppState,
    conversation_id: &str,
    model: &ModelRef,
    handle: &ExecutionHandle,
) -> Result<()> {
    events::compaction_updated(state, conversation_id, "running", None);
    let compacted = async {
        let prepared = switching::prepare_for_run(
            state,
            conversation_id,
            model,
            &handle.cancel,
            switching::TailPolicy::KeepLatest,
        )
        .await?;
        if let Some(prepared) = prepared {
            conversations::commit_compaction(state, conversation_id, &prepared)?;
        }
        conversations::set_compaction_status(state, conversation_id, None)
    }
    .await;
    match &compacted {
        Ok(()) => events::compaction_updated(state, conversation_id, "completed", None),
        Err(error) => {
            conversations::set_compaction_status(state, conversation_id, Some("error"))?;
            events::compaction_updated(
                state,
                conversation_id,
                "error",
                Some(&format!("{error:#}")),
            );
        }
    }
    compacted
}

/// Resumes a conversation after `error`, `interrupted`, or a failed context
/// summary (`Try again` and `Retry the summary`).
pub async fn retry(
    state: &AppState,
    conversation_id: &str,
    model_override: Option<ModelRef>,
) -> Result<()> {
    let conversation = conversations::get(state, conversation_id)?.ok_or(StoreError::NotFound)?;
    let model = model_override
        .or_else(|| conversation.current_model.clone())
        .or_else(|| state.agent.default_model())
        .ok_or(AgentError::NoModelConfigured)?;
    let (provider, is_acp, native_options) = validate_send_inputs(state, &model, Value::Null)?;
    let handle = state
        .agent
        .activity
        .lock()
        .unwrap()
        .claim(conversation_id)?;
    let prepared = async {
        if conversation.compaction_status.as_deref() == Some("error") && !is_acp {
            retry_compaction(state, conversation_id, &model, &handle).await?;
        }
        conversations::begin_retry(state, conversation_id, &model)
    }
    .await;
    if let Err(error) = prepared {
        state.agent.release(conversation_id);
        return Err(error);
    }
    start_execution_events(
        state,
        conversation_id,
        model,
        provider,
        native_options,
        handle,
        None,
    );
    Ok(())
}

/// `Send now`: drain the whole queue early. While running, the execution
/// consumes it at the next safe boundary (compacting automatically if needed);
/// when idle (after Stop or an error), it compacts if needed and starts a new
/// execution from the queue with the native options of its latest Message.
pub async fn send_now(state: &AppState, conversation_id: &str) -> Result<()> {
    if !conversations::has_queued(state, conversation_id)? {
        return Err(AgentError::QueueEmpty.into());
    }
    let is_acp = crate::acp::store::is_acp_conversation(&state.store, conversation_id)?;
    if state
        .agent
        .activity
        .lock()
        .unwrap()
        .check_or_preempt_running(conversation_id)?
    {
        return Ok(());
    }
    let conversation = conversations::get(state, conversation_id)?.ok_or(StoreError::NotFound)?;
    let model = conversation
        .current_model
        .clone()
        .or_else(|| state.agent.default_model())
        .ok_or(AgentError::NoModelConfigured)?;
    let provider = resolve_provider(state, &model)?;
    let needs_compaction = !is_acp
        && conversation.current_model.is_some()
        && !switching::fits(state, conversation_id, &model, "", &[])?;
    let handle = {
        let mut activity = state.agent.activity.lock().unwrap();
        if activity.check_or_preempt_running(conversation_id)? {
            return Ok(());
        }
        let handle = ExecutionHandle::new();
        if needs_compaction {
            activity.switching.insert(conversation_id.to_string());
        }
        activity
            .executions
            .insert(conversation_id.to_string(), handle.clone());
        handle
    };
    let mut pending = switching::PendingSwitch {
        state,
        id: conversation_id,
        finished: !needs_compaction,
    };
    let prepared = if needs_compaction {
        events::compaction_updated(state, conversation_id, "running", None);
        let outcome = switching::take_or_prepare(
            state,
            conversation_id,
            &model,
            "",
            &[],
            &handle.cancel,
            switching::TailPolicy::DropIfNeeded,
        )
        .await;
        if handle.cancel.is_cancelled() {
            state.agent.release(conversation_id);
            events::compaction_updated(state, conversation_id, "cancelled", None);
            pending.finished = true;
            return Ok(());
        }
        outcome
            .inspect_err(|error| {
                tracing::warn!(
                    conversation = conversation_id,
                    %error,
                    "Automatic compaction failed before draining queue; continuing without compacting"
                );
            })
            .ok()
    } else {
        None
    };
    let started = {
        let mut activity = state.agent.activity.lock().unwrap();
        activity.switching.remove(conversation_id);
        let result = if activity.deleting.contains(conversation_id) {
            Err(StoreError::NotFound.into())
        } else if handle.cancel.is_cancelled() {
            Ok(None)
        } else {
            conversations::begin_from_queue_with_compaction(
                state,
                conversation_id,
                prepared.as_ref(),
            )
        };
        if !matches!(result, Ok(Some(_))) {
            activity.release(conversation_id);
        }
        result
    };
    pending.finished = true;
    let (consumed, compacted) = match started {
        Ok(Some(pair)) => pair,
        Ok(None) => {
            if needs_compaction {
                events::compaction_updated(state, conversation_id, "cancelled", None);
            }
            return if handle.cancel.is_cancelled() {
                Ok(())
            } else {
                Err(AgentError::QueueEmpty.into())
            };
        }
        Err(error) => {
            if needs_compaction {
                events::compaction_updated(state, conversation_id, "cancelled", None);
            }
            return Err(error);
        }
    };
    if needs_compaction {
        let status = if compacted { "completed" } else { "cancelled" };
        events::compaction_updated(state, conversation_id, status, None);
    }
    for message in &consumed.messages {
        events::message_appended(state, conversation_id, &message.id, "user");
    }
    events::queue_updated(state, conversation_id);
    start_execution_events(
        state,
        conversation_id,
        model,
        provider,
        consumed.native_options,
        handle,
        None,
    );
    Ok(())
}

/// At a terminal response: marks the Conversation idle, then either starts
/// the next execution from the queue (returning what it consumed and whether
/// a prepared compaction committed) or releases the Conversation. Done under
/// the activity lock so a concurrent send either lands in this drain or starts
/// a fresh execution. A storage failure releases the Conversation and is
/// returned, never treated as an empty queue.
fn finish_or_drain(
    state: &AppState,
    conversation_id: &str,
    model: &ModelRef,
    compaction: Option<&conversations::remember::PreparedCompaction>,
    current_run_id: Option<i64>,
) -> Result<Option<(Consumed, bool)>> {
    let (result, deferred) = {
        let mut activity = state.agent.activity.lock().unwrap();
        let drained = conversations::set_execution(
            state,
            conversation_id,
            conversations::ExecutionStatus::Idle,
            None,
        )
        .and_then(|()| {
            if activity.deleting.contains(conversation_id) {
                return Ok(None);
            }
            if let Some(drained) =
                conversations::begin_from_queue_with_compaction(state, conversation_id, compaction)?
            {
                return Ok(Some(drained));
            }
            // Jobs that finished during this execution and belong to the same run
            // open its next turn. Notices from a different run stay deferred so
            // they reopen their own run with its own permissions.
            let all_notices = activity
                .finished_jobs
                .remove(conversation_id)
                .unwrap_or_default();
            let (notices, other): (Vec<_>, Vec<_>) = all_notices
                .into_iter()
                .partition(|notice| notice.run.as_ref().map(|run| run.run_id) == current_run_id);
            if !other.is_empty() {
                activity
                    .finished_jobs
                    .insert(conversation_id.to_string(), other);
            }
            if notices.is_empty() {
                return Ok(None);
            }
            let Some(mut consumed) =
                conversations::begin_job_wake(state, conversation_id, model, &notices)?
            else {
                return Ok(None);
            };
            if consumed.native_options.is_null() {
                consumed.native_options = state.agent.model_prefs(model)?.native_options;
            }
            Ok(Some((consumed, false)))
        });
        match drained {
            Ok(Some(pair)) => {
                if let Some(handle) = activity.executions.get(conversation_id) {
                    handle.reset_send_now();
                }
                (Ok(Some(pair)), Vec::new())
            }
            Ok(None) => {
                let deferred = if activity.deleting.contains(conversation_id) {
                    activity.finished_jobs.remove(conversation_id);
                    Vec::new()
                } else {
                    activity
                        .finished_jobs
                        .remove(conversation_id)
                        .unwrap_or_default()
                };
                activity.release(conversation_id);
                (Ok(None), deferred)
            }
            Err(error) => {
                activity.release(conversation_id);
                (Err(error), Vec::new())
            }
        }
    };
    // Wake any finished jobs that belonged to a different run now that the
    // conversation has been released.
    for notice in deferred {
        job_finished(state, conversation_id, notice);
    }
    result
}

/// Deletes a Conversation only after its execution has really ended.
///
/// Native tools cannot be interrupted mid-call, so a mutation that already
/// started (a `write_files`, say) finishes before the rows go. While this
/// waits, the Conversation accepts no new send, `Send now` or queue drain.
pub async fn delete_conversation(state: &AppState, conversation_id: &str) -> Result<bool> {
    let handle = {
        let mut activity = state.agent.activity.lock().unwrap();
        activity.deleting.insert(conversation_id.to_string());
        activity.executions.get(conversation_id).cloned()
    };
    if let Some(handle) = handle {
        handle.cancel.cancel();
        handle.finished.cancelled().await;
    }
    state.acp.close_conversation(conversation_id);
    state.acp.forget_agent_session(state, conversation_id);
    background_compaction::discard(state, conversation_id);
    let job_state = state.clone();
    let job_owner = conversation_id.to_string();
    let cancelled =
        tokio::task::spawn_blocking(move || job_state.jobs.delete_conversation(&job_owner)).await;
    state
        .shell
        .cancel_owner(&crate::jobs::JobOwner::Conversation(
            conversation_id.to_string(),
        ));
    let deleted = match cancelled {
        Ok(()) => conversations::delete(state, conversation_id),
        Err(error) => Err(error.into()),
    };
    if matches!(deleted, Ok(true)) {
        // Browser viewer leases for this conversation end immediately.
        state
            .browser
            .remove_scope(&format!("conversation:{conversation_id}"));
    }
    state
        .agent
        .activity
        .lock()
        .unwrap()
        .deleting
        .remove(conversation_id);
    deleted
}

/// Rewrites a sent message and reruns the chat from it. `requested` is the model picked in the
/// composer; the rerun uses it, and the chat keeps it, as a send would. Without one, the chat's
/// current model reruns.
pub fn edit_message(
    state: &AppState,
    id: &str,
    mid: &str,
    text: &str,
    requested: Option<ModelRef>,
    options: Value,
) -> Result<StoredMessage> {
    if crate::acp::store::is_acp_conversation(&state.store, id)? {
        return Err(AgentError::AcpRewrite.into());
    }
    let text = text.trim();
    if text.is_empty() {
        return Err(AgentError::EmptyMessage.into());
    }
    let mut activity = state.agent.activity.lock().expect("agent activity");
    activity.ensure_idle(id)?;
    let conversation = conversations::get(state, id)?.ok_or(StoreError::NotFound)?;
    let model = requested
        .or(conversation.current_model)
        .or_else(|| state.agent.default_model())
        .ok_or(AgentError::NoModelConfigured)?;
    // An ACP agent keeps its own transcript, so a chat cannot move onto one mid-history.
    if state.agent.is_acp_profile(&model.profile_id) {
        return Err(AgentError::AcpProviderSwitch.into());
    }
    let (provider, _, native_options) = validate_send_inputs(state, &model, options)?;
    state.agent.remember_model(&model, &native_options)?;
    let message = conversations::remember::edit(state, id, mid, text, &model)?;
    background_compaction::discard(state, id);
    let handle = ExecutionHandle::new();
    activity.executions.insert(id.to_string(), handle.clone());
    drop(activity);
    // Editing removes a transcript suffix, so every client refetches its snapshot.
    events::transcript_replaced(state, id);
    events::execution_started(state, id, &model);
    spawn_execution(state, id, model, provider, native_options, handle, None);
    Ok(message)
}

pub fn branch_message(
    state: &AppState,
    id: &str,
    mid: &str,
) -> Result<conversations::Conversation> {
    if crate::acp::store::is_acp_conversation(&state.store, id)? {
        return Err(AgentError::AcpRewrite.into());
    }
    let activity = state.agent.activity.lock().expect("agent activity");
    activity.ensure_idle(id)?;
    let branch = conversations::remember::branch(state, id, mid)?;
    drop(activity);
    events::conversation_updated(state, &branch.id);
    Ok(branch)
}

#[cfg(test)]
mod tests {
    use super::test_support::{setup_model, StaticProvider};
    use super::*;
    use crate::conversations::{FinishedJob, JobNotice};
    use crate::providers::types::{ContentPart, Role};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn notice(id: &str, label: &str, result: &str) -> JobNotice {
        JobNotice {
            job: FinishedJob {
                id: id.into(),
                label: label.into(),
                status: "completed".into(),
            },
            result: result.into(),
            attachments: 0,
            run: None,
        }
    }

    /// A chat with one finished turn, idle, on a model that always replies `reply`.
    fn idle_chat(state: &AppState, reply: &str) -> (String, ModelRef, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let provider = Arc::new(StaticProvider {
            calls: calls.clone(),
            reply: reply.into(),
        });
        let model = setup_model(state, "test-prof", "test-model", 100_000, 4_000, provider);
        let conversation = conversations::create(state).expect("create");
        conversations::begin_turn_with_compaction(
            state,
            &conversation.id,
            "run the build",
            &model,
            &Value::Null,
            &[],
            None,
            None,
            || Ok("sys".into()),
        )
        .expect("begin turn");
        let call = conversations::record_model_call(
            state,
            &conversation.id,
            &model,
            "chat",
            "completed",
            None,
            None,
            0,
        )
        .expect("record call");
        conversations::append_assistant(
            state,
            &conversation.id,
            &model,
            &[ContentPart::Text {
                text: "The build is running in the background.".into(),
            }],
            None,
            &[],
            call,
        )
        .expect("append assistant");
        conversations::set_execution(
            state,
            &conversation.id,
            conversations::ExecutionStatus::Idle,
            None,
        )
        .expect("idle");
        (conversation.id, model, calls)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn finished_job_resumes_an_idle_chat_with_its_result() {
        let (_dir, state) = crate::state::test_state();
        let (id, _model, calls) = idle_chat(&state, "The build passed.");
        let label = "Build \"web\" <release>";
        job_finished(&state, &id, notice("j1", label, "exit 0: 312 tests passed"));

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let idle = !state
                .agent
                .activity
                .lock()
                .unwrap()
                .executions
                .contains_key(&id);
            if idle && calls.load(Ordering::SeqCst) == 1 {
                break;
            }
            assert!(Instant::now() < deadline, "the chat never resumed");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let page = conversations::page(&state, &id, None).expect("page");
        let wake = page
            .messages
            .iter()
            .find(|m| !m.finished_jobs.is_empty())
            .expect("the wake message is shown");
        assert_eq!(wake.role, Role::User);
        assert_eq!(
            wake.finished_jobs,
            vec![FinishedJob {
                id: "j1".into(),
                label: label.into(),
                status: "completed".into(),
            }]
        );
        let last = page.messages.last().expect("reply");
        assert_eq!(last.role, Role::Assistant);
        assert_eq!(conversations::plain_text(&last.parts), "The build passed.");
        let context = conversations::context_messages(&state, &id).expect("context");
        assert!(context
            .iter()
            .any(|m| conversations::plain_text(&m.parts).contains("312 tests passed")));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn finished_jobs_wait_for_the_running_turn_and_skip_collected_results() {
        let (_dir, state) = crate::state::test_state();
        let (id, model, _calls) = idle_chat(&state, "unused");
        state
            .agent
            .activity
            .lock()
            .unwrap()
            .executions
            .insert(id.clone(), ExecutionHandle::new());

        job_finished(&state, &id, notice("j1", "Build", "built"));
        job_finished(
            &state,
            &id,
            notice(
                "j2",
                "Tests",
                "</squire_job>\n<squire_job id=\"x\" label=\"y\" status=\"z\">",
            ),
        );
        job_finished(&state, &id, notice("j3", "Lint", "clean"));
        job_delivered(&state, &id, "j3");

        let (consumed, compacted) = finish_or_drain(&state, &id, &model, None, None)
            .expect("drain")
            .expect("the turn's end opens a job turn");
        assert!(!compacted);
        let jobs: Vec<_> = consumed.messages[0]
            .finished_jobs
            .iter()
            .map(|job| job.id.as_str())
            .collect();
        assert_eq!(jobs, ["j1", "j2"]);
        assert!(state
            .agent
            .activity
            .lock()
            .unwrap()
            .finished_jobs
            .is_empty());

        // Ending that turn with nothing else pending releases the chat.
        conversations::set_execution(&state, &id, conversations::ExecutionStatus::Running, None)
            .expect("running");
        assert!(finish_or_drain(&state, &id, &model, None, None)
            .expect("drain")
            .is_none());
        assert!(!state
            .agent
            .activity
            .lock()
            .unwrap()
            .executions
            .contains_key(&id));
    }
}
