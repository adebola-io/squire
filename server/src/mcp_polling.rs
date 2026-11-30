//! MCP `polling.wasm`: events an MCP Plugin defines itself, on top of its own
//! tools, for servers that do not push or poll them through the MCP events
//! extension. The component is sandboxed like `transform.wasm` and can do only
//! two things: call this Plugin's own enabled MCP tools and read the clock. It
//! returns the same page an MCP `events/poll` returns, so cursors, filters,
//! and firing all go through the ordinary event runtime.
use crate::{
    epoch::EpochTicker,
    mcp_component::{budgeted_store, load_component, Budgeted, ComponentBudget, ComponentCache},
    mcp_events::EventPollResponse,
    mcp_runtime::{is_authorization_required, McpCallError, McpConnectionParams, McpRuntime},
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use rmcp::model::{ContentBlock, ResourceContents};
use serde_json::Value;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tokio_util::sync::CancellationToken;
use wasmtime::{
    component::{HasSelf, Linker},
    Engine,
};

wasmtime::component::bindgen!({
    path: "../wit/squire-mcp-polling.wit",
    world: "poller",
});

pub use exports::squire::mcp_polling::polling::PollInput;

/// The most JSON one tool result may hand a poller.
const MAX_TOOL_RESULT_BYTES: usize = 4 * 1024 * 1024;

/// What a poll needs to reach the Plugin's server from inside the component.
pub struct PollingState {
    budget: ComponentBudget,
    server: PollServer,
    /// The first sign-in failure a tool call hit, kept typed so the trigger
    /// asks the user to sign in rather than retrying as a transient error.
    auth_error: Option<anyhow::Error>,
}

/// The Plugin's server, as one poll may use it.
pub struct PollServer {
    pub mcp: Arc<McpRuntime>,
    pub params: McpConnectionParams,
    /// Tools the user disabled in Squire, by the name the server knows them by.
    pub disabled_tools: HashSet<String>,
}

impl Budgeted for PollingState {
    fn budget(&mut self) -> &mut ComponentBudget {
        &mut self.budget
    }
}

impl squire::mcp_polling::host::Host for PollingState {
    fn call_tool(&mut self, name: String, arguments_json: String) -> Result<String, String> {
        if self.server.disabled_tools.contains(&name) {
            return Err(format!("MCP tool `{name}` is disabled in Squire."));
        }
        let args = match serde_json::from_str::<Value>(&arguments_json) {
            Ok(Value::Object(args)) => args,
            Ok(_) => return Err("Tool arguments must be a JSON object.".into()),
            Err(error) => return Err(format!("Tool arguments are not valid JSON: {error}")),
        };
        let call = self.server.mcp.call_tool(
            &self.server.params,
            &name,
            args,
            self.budget.deadline,
            &self.budget.cancellation,
        );
        // Polls run on a blocking thread (see `McpPollingRuntime::poll`), so
        // the tool call can be driven to completion here.
        let handle = tokio::runtime::Handle::current();
        let mut result = match handle.block_on(call) {
            Ok(result) => result,
            Err(McpCallError::Cancelled) => return Err("The poll was cancelled.".into()),
            Err(McpCallError::TimedOut) => return Err(format!("MCP tool `{name}` timed out.")),
            Err(McpCallError::Failed(error)) => {
                let message = format!("{error:#}");
                if is_authorization_required(&error) && self.auth_error.is_none() {
                    self.auth_error = Some(error);
                }
                return Err(message);
            }
        };
        if result.is_error.unwrap_or(false) {
            let text = result
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text(text) => Some(text.text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            return Err(if text.is_empty() {
                format!("MCP tool `{name}` failed")
            } else {
                text
            });
        }
        // A poller reads text and structured content; images, audio, and
        // binary resources would only cost memory.
        result.content.retain(|block| match block {
            ContentBlock::Text(_) | ContentBlock::ResourceLink(_) => true,
            ContentBlock::Resource(resource) => matches!(
                resource.resource,
                ResourceContents::TextResourceContents { .. }
            ),
            _ => false,
        });
        let json = serde_json::to_string(&result).map_err(|error| error.to_string())?;
        if json.len() > MAX_TOOL_RESULT_BYTES {
            return Err(format!(
                "MCP tool `{name}` returned more than {} MB, too much for a poller.",
                MAX_TOOL_RESULT_BYTES / (1024 * 1024)
            ));
        }
        Ok(json)
    }

    fn now_ms(&mut self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64)
    }
}

/// A compiled and linked poller, ready to instantiate.
type PollerComponent = PollerPre<PollingState>;

pub struct McpPollingRuntime {
    engine: Engine,
    linker: Linker<PollingState>,
    components: ComponentCache<PollerComponent>,
    cache_dir: PathBuf,
    epoch: Arc<EpochTicker>,
}

impl McpPollingRuntime {
    pub fn new(engine: Engine, epoch: Arc<EpochTicker>, cache_dir: PathBuf) -> Result<Self> {
        let mut linker = Linker::new(&engine);
        Poller::add_to_linker::<_, HasSelf<_>>(&mut linker, |state: &mut PollingState| state)?;
        Ok(Self {
            engine,
            linker,
            components: ComponentCache::new(),
            cache_dir,
            epoch,
        })
    }

    /// Checks a package's `polling.wasm` at import: it must compile, export
    /// the polling interface, and import nothing beyond the poller host.
    pub fn validate(&self, path: &Path) -> Result<()> {
        self.load_and_link("_adhoc", path, false).map(|_| ())
    }

    fn load_and_link(
        &self,
        plugin_id: &str,
        path: &Path,
        persist: bool,
    ) -> Result<PollerComponent> {
        let component = load_component(
            &self.engine,
            &self.cache_dir,
            plugin_id,
            path,
            persist,
            "MCP poller",
        )?;
        let instance_pre = self.linker.instantiate_pre(&component).map_err(|error| {
            anyhow!("MCP poller imports capabilities Squire does not offer: {error}")
        })?;
        PollerPre::new(instance_pre)
            .map_err(|error| anyhow!("MCP poller has incompatible exports: {error}"))
    }

    fn component(&self, plugin_id: &str, path: &Path) -> Result<PollerComponent> {
        if let Some(component) = self.components.get(plugin_id) {
            return Ok(component);
        }
        let component = self.load_and_link(plugin_id, path, true)?;
        self.components.insert(plugin_id, component.clone());
        Ok(component)
    }

    /// Drops a Plugin's compiled poller and its precompiled artifacts, so a
    /// replaced package is reloaded and a deleted one leaves nothing behind.
    pub fn evict(&self, plugin_id: &str) {
        self.components.remove(plugin_id);
        let _ = std::fs::remove_dir_all(self.cache_dir.join(plugin_id));
    }

    /// Runs one poll on a blocking thread and returns its page. The caller
    /// holds the Plugin's access lease for as long as this runs.
    pub async fn poll(
        self: Arc<Self>,
        server: PollServer,
        plugin_id: String,
        path: PathBuf,
        input: PollInput,
        deadline: Instant,
        cancellation: CancellationToken,
    ) -> Result<EventPollResponse> {
        tokio::task::spawn_blocking(move || {
            let component = self.component(&plugin_id, &path)?;
            let _active = self.epoch.begin();
            let mut store = budgeted_store(
                &self.engine,
                PollingState {
                    budget: ComponentBudget::new(deadline, cancellation),
                    server,
                    auth_error: None,
                },
            );
            let bindings = component
                .instantiate(&mut store)
                .map_err(|error| anyhow!("failed to instantiate MCP poller: {error}"))?;
            let outcome = bindings
                .squire_mcp_polling_polling()
                .call_poll(&mut store, &input);
            let page = match outcome {
                Ok(Ok(page)) => page,
                // A tool call that needed sign-in explains the failure best.
                _ if store.data().auth_error.is_some() => {
                    return Err(store.data_mut().auth_error.take().expect("checked above"))
                }
                Ok(Err(message)) => bail!(message),
                Err(error) => bail!("MCP poller failed: {error}"),
            };
            parse_page(&page, &input.event_type)
        })
        .await
        .context("MCP poller task failed")?
    }
}

/// A poller's page. Every field of a page has a default, so anything that is
/// not an object with an `events` list is refused rather than read as an
/// empty page with no cursor; so is an occurrence of another event type,
/// which would otherwise be dropped without a word. The event runtime checks
/// each occurrence itself, as it does for every producer.
fn parse_page(page: &str, event_type: &str) -> Result<EventPollResponse> {
    let value: Value =
        serde_json::from_str(page).context("MCP poller returned a page that is not JSON")?;
    if !value.get("events").is_some_and(Value::is_array) {
        bail!("MCP poller returned a page without an `events` list");
    }
    let page: EventPollResponse =
        serde_json::from_value(value).context("MCP poller returned an invalid page")?;
    for occurrence in &page.events {
        ensure!(
            occurrence.event_type == event_type,
            "MCP poller returned a `{}` occurrence when polled for `{event_type}`",
            occurrence.event_type
        );
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::parse_page;

    #[test]
    fn a_page_must_carry_an_events_list() {
        let page = parse_page(r#"{"events":[],"cursor":"7","hasMore":false}"#, "a").unwrap();
        assert_eq!(page.cursor.as_deref(), Some("7"));
        assert!(parse_page(r#"{"cursor":"7"}"#, "a").is_err());
        assert!(parse_page("[]", "a").is_err());
        assert!(parse_page("not json", "a").is_err());
    }

    #[test]
    fn occurrences_must_be_of_the_polled_type() {
        let event = |id: &str, kind: &str| {
            format!(r#"{{"events":[{{"id":"{id}","eventType":"{kind}","typeVersion":1}}]}}"#)
        };
        assert!(parse_page(&event("1", "note.created"), "note.created").is_ok());
        assert!(parse_page(&event("1", "note.deleted"), "note.created").is_err());
    }
}
