use crate::{
    account, acp, agent, config::Config, conversations, marketplace, marketplace_operations,
    mcp_polling, mcp_runtime, mcp_transform, plugin_connections, plugins,
    providers::ProviderRegistry, remote, roots, wasm,
};
use anyhow::Result;
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, RwLock},
};
use tokio::sync::broadcast;

type Shared<T> = Arc<Mutex<T>>;

fn shared<T>(value: T) -> Shared<T> {
    Arc::new(Mutex::new(value))
}

const DESKTOP_EVENT_CAPACITY: usize = 256;

static ACTIVITY_EVENT: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from(r#"{"type":"activity"}"#));
static RESYNC_EVENT: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from(r#"{"type":"resync"}"#));
static PLUGINS_CHANGED_EVENT: LazyLock<Arc<str>> =
    LazyLock::new(|| Arc::from(r#"{"type":"plugins.changed"}"#));

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub settings_write_lock: Shared<()>,
    pub desktop_events: broadcast::Sender<Arc<str>>,
    /// Serializes Plugin index mutations.
    pub plugins: Shared<()>,
    pub plugin_catalog: Arc<RwLock<Option<Arc<plugins::PluginCatalog>>>>,
    pub plugin_credentials: Arc<plugins::PluginCredentials>,
    pub plugin_connections: Arc<plugin_connections::PluginConnectionManager>,
    pub roots: Arc<RwLock<Option<Arc<roots::RootSet>>>>,
    pub store: Arc<crate::store::Store>,
    /// Identity of this server process; stale persisted work belongs to a prior boot.
    pub boot_id: Arc<str>,
    pub account: Arc<account::AccountManager>,
    pub remote: Arc<remote::Manager>,
    pub pairing: Arc<remote::pairing::Pairing>,
    /// Controller side of paired control: one pinned tunnel per target.
    pub proxy: Arc<remote::proxy::Proxy>,
    /// The controller's own copy of every paired computer's summaries.
    pub remote_index: Arc<remote::index::RemoteIndex>,
    /// How many local windows are visible, which is what keeps the index and
    /// its long-polls running (plan 041, section 3).
    pub local_viewers: tokio::sync::watch::Sender<usize>,
    /// What a local `squire remote ssh-proxy` shows to use [`Self::proxy`] for SSH.
    pub ssh_token: Arc<remote::SshToken>,
    #[cfg(unix)]
    pub ssh: Arc<remote::ssh::SshManager>,
    /// Revisions and live activity behind Conversation events.
    pub conversation_live: Arc<conversations::events::LiveState>,
    pub agent: Arc<agent::AgentRuntime>,
    pub acp: Arc<acp::AcpRuntime>,
    pub jobs: Arc<crate::jobs::JobManager>,
    pub shell: Arc<crate::shell::ShellRuntime>,
    pub marketplace_operations: Arc<marketplace_operations::Operations>,
    pub marketplace_catalog: Arc<RwLock<marketplace::CatalogState>>,
    pub marketplace_client: reqwest::Client,
    /// Public-web egress for native tools such as page fetching.
    pub web_client: crate::wasm_network::NetworkClient,
    pub browser: Arc<crate::browser::BrowserService>,
    pub(crate) mcp_candidates: Arc<Mutex<HashMap<String, plugins::McpCandidate>>>,
    pub mcp_runtime: Arc<mcp_runtime::McpRuntime>,
    pub mcp_transform: Arc<mcp_transform::McpTransformRuntime>,
    pub mcp_polling: Arc<mcp_polling::McpPollingRuntime>,
    pub wasm: Arc<wasm::WasmRuntime>,
    pub title_jobs: Arc<crate::auto_title::TitleJobs>,
    pub routines: Arc<crate::routines::RoutinesRuntime>,
    pub update: Arc<crate::update::UpdateManager>,
    /// Cancelled when server shutdown begins so long-polls return immediately.
    pub shutdown: tokio_util::sync::CancellationToken,
}

impl AppState {
    /// Tells desktop clients that activity in `thread_id` changed.
    pub fn emit_thread_activity(&self, thread_id: &str) {
        if self.desktop_events.receiver_count() > 0 {
            let event = json!({ "type": "activity", "threadId": thread_id }).to_string();
            let _ = self.desktop_events.send(Arc::from(event));
        }
    }

    /// An installed plugin was added or replaced; desktop views reload the local index.
    pub fn emit_plugins_changed(&self) {
        if self.desktop_events.receiver_count() > 0 {
            let _ = self.desktop_events.send(PLUGINS_CHANGED_EVENT.clone());
        }
    }

    /// Events a lagging desktop client needs to fully resynchronize.
    pub fn resync_events() -> [Arc<str>; 6] {
        [
            ACTIVITY_EVENT.clone(),
            RESYNC_EVENT.clone(),
            account::ACCOUNT_EVENT.clone(),
            PLUGINS_CHANGED_EVENT.clone(),
            remote::manager::REMOTE_EVENT.clone(),
            Arc::from(r#"{"type":"browser.tabs.changed"}"#),
        ]
    }

    pub fn new() -> Result<Self> {
        Self::from_config(Config::load()?)
    }

    pub fn from_config(config: Config) -> Result<Self> {
        let (desktop_events, _) = broadcast::channel(DESKTOP_EVENT_CAPACITY);
        crate::logging::init(&config.storage.squire_home);
        let store = Arc::new(crate::store::Store::open(&config.storage)?);
        let pairing = remote::pairing::Pairing::new(store.clone(), desktop_events.clone())?;
        let boot_id = uuid::Uuid::new_v4().to_string();
        let shell = Arc::new(crate::shell::ShellRuntime::new(
            &boot_id,
            &config.storage.squire_home,
        )?);
        let boot = boot_id.clone();
        store.write_blocking(move |db| {
            db.execute(
                "INSERT INTO meta(key,value) VALUES ('current_boot',?1) \
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [boot],
            )?;
            Ok(())
        })?;
        let acp = Arc::new(acp::AcpRuntime::new(
            store.clone(),
            config.storage.squire_home.clone(),
        )?);
        let providers = ProviderRegistry::from_store(store.clone(), acp.clone())?;
        let account = Arc::new(account::AccountManager::new(
            store.clone(),
            config.service_url.clone(),
            desktop_events.clone(),
        )?);
        let remote = Arc::new(remote::Manager::new(
            store.clone(),
            account.clone(),
            desktop_events.clone(),
        )?);
        let proxy = remote::proxy::Proxy::new(store.clone(), account.clone())?;
        // A local events socket is visible until its window says otherwise, so
        // the index starts working as soon as a window opens.
        let (local_viewers, local_window_count) = tokio::sync::watch::channel(0usize);
        let remote_index = remote::index::RemoteIndex::new(
            store.clone(),
            proxy.clone(),
            desktop_events.clone(),
            local_window_count,
        );
        let ssh_token = Arc::new(remote::SshToken::issue(&config.storage.squire_home)?);
        #[cfg(unix)]
        let ssh = remote::ssh::SshManager::new(
            store.clone(),
            config.command_path.clone(),
            desktop_events.clone(),
        )?;
        let component_cache = config.storage.squire_home.join("cache").join("components");
        let transform_cache = config
            .storage
            .squire_home
            .join("cache")
            .join("mcp-transforms");
        let wasm = Arc::new(wasm::WasmRuntime::new(component_cache)?);
        let mcp_transform = Arc::new(mcp_transform::McpTransformRuntime::new(
            wasm.engine().clone(),
            wasm.epoch(),
            transform_cache,
        )?);
        let mcp_polling = Arc::new(mcp_polling::McpPollingRuntime::new(
            wasm.engine().clone(),
            wasm.epoch(),
            config.storage.squire_home.join("cache").join("mcp-pollers"),
        )?);
        let browser = Arc::new(crate::browser::BrowserService::new(
            config.storage.squire_home.clone(),
            config.command_path.clone(),
            store.clone(),
            desktop_events.clone(),
        ));
        let update = Arc::new(crate::update::UpdateManager::new(
            &config.service_url,
            desktop_events.clone(),
        )?);
        let marketplace_cached = marketplace::load_cached(&config.storage.squire_home);
        let state = Self {
            config: Arc::new(config),
            settings_write_lock: shared(()),
            marketplace_operations: Arc::new(marketplace_operations::Operations::new(
                desktop_events.clone(),
            )),
            marketplace_catalog: Arc::new(RwLock::new(marketplace::CatalogState {
                catalog: marketplace_cached.map(Arc::new),
                etag: None,
                error: false,
            })),
            marketplace_client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            web_client: crate::wasm_network::NetworkClient::new(
                crate::wasm_network::NetworkPolicy::PublicWeb,
                crate::wasm::EGRESS_PROFILE,
            )?,
            desktop_events,
            plugins: shared(()),
            plugin_catalog: Arc::new(RwLock::new(None)),
            plugin_credentials: Arc::new(plugins::PluginCredentials::default()),
            plugin_connections: Arc::new(plugin_connections::PluginConnectionManager::default()),
            roots: Arc::new(RwLock::new(None)),
            store,
            boot_id: Arc::from(boot_id),
            account,
            remote: remote.clone(),
            pairing,
            proxy,
            remote_index,
            local_viewers,
            ssh_token,
            #[cfg(unix)]
            ssh,
            conversation_live: Arc::new(conversations::events::LiveState::default()),
            agent: Arc::new(agent::AgentRuntime::new(providers)),
            acp,
            jobs: Arc::new(crate::jobs::JobManager::default()),
            shell,
            browser,
            mcp_candidates: Arc::new(Mutex::new(HashMap::new())),
            mcp_runtime: Arc::new(mcp_runtime::McpRuntime::default()),
            mcp_transform,
            mcp_polling,
            wasm,
            title_jobs: Arc::default(),
            routines: Arc::default(),
            update,
            shutdown: tokio_util::sync::CancellationToken::new(),
        };
        remote.attach(state.clone());
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let store = Arc::downgrade(&state.store);
            let retention = state
                .config
                .settings
                .limits
                .connection_payload_retention_days
                .get();
            runtime.spawn(async move {
                let period = std::time::Duration::from_secs(3600);
                // Delay the first maintenance sweep so startup is not contending
                // with full blob/attachment directory scans on disk.
                let start = tokio::time::Instant::now() + std::time::Duration::from_secs(300);
                let mut interval = tokio::time::interval_at(start, period);
                loop {
                    interval.tick().await;
                    let Some(store) = store.upgrade() else { break };
                    if let Err(error) = store.maintain(retention).await {
                        tracing::error!("Store maintenance failed: {error:#}");
                    }
                }
            });
        }
        Ok(state)
    }
}

#[cfg(test)]
pub(crate) fn test_state() -> (tempfile::TempDir, AppState) {
    let dir = tempfile::TempDir::new().unwrap();
    let mut config = Config::load_from_storage(crate::storage::StoragePaths::from_home(
        dir.path().to_path_buf(),
    ))
    .unwrap();
    config.web_port = 0;
    let state = AppState::from_config(config).unwrap();
    // A visible window: notifications stay in the app instead of reaching the OS.
    state.local_viewers.send_replace(1);
    (dir, state)
}
