use crate::{
    epoch::EpochTicker,
    mcp_component::{budgeted_store, load_component, Budgeted, ComponentBudget, ComponentCache},
};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use wasmtime::{component::Linker, Engine};

wasmtime::component::bindgen!({
    path: "../wit/squire-mcp-transform.wit",
    world: "transformer",
});

pub use exports::squire::mcp_transform::transform::TransformInput;

pub struct TransformState {
    budget: ComponentBudget,
}

impl Budgeted for TransformState {
    fn budget(&mut self) -> &mut ComponentBudget {
        &mut self.budget
    }
}

/// A compiled and linked transform, ready to instantiate.
pub type TransformComponent = TransformerPre<TransformState>;

pub struct McpTransformRuntime {
    engine: Engine,
    linker: Linker<TransformState>,
    components: ComponentCache<TransformComponent>,
    cache_dir: PathBuf,
    epoch: Arc<EpochTicker>,
}

impl McpTransformRuntime {
    pub fn new(engine: Engine, epoch: Arc<EpochTicker>, cache_dir: PathBuf) -> Result<Self> {
        let linker = Linker::new(&engine);
        Ok(Self {
            engine,
            linker,
            components: ComponentCache::new(),
            cache_dir,
            epoch,
        })
    }

    /// Compiles and links a transform, rejecting components that import host
    /// capabilities or do not export the transform interface.
    pub fn compile(&self, path: &Path) -> Result<TransformComponent> {
        self.load_and_link("_adhoc", path, false)
    }

    fn load_and_link(
        &self,
        plugin_id: &str,
        path: &Path,
        persist: bool,
    ) -> Result<TransformComponent> {
        let component = load_component(
            &self.engine,
            &self.cache_dir,
            plugin_id,
            path,
            persist,
            "MCP transform",
        )?;
        let instance_pre = self.linker.instantiate_pre(&component).map_err(|error| {
            anyhow!("MCP transform imports capabilities or has an incompatible interface: {error}")
        })?;
        TransformerPre::new(instance_pre)
            .map_err(|error| anyhow!("MCP transform has incompatible exports: {error}"))
    }

    /// Caches an installed Plugin's compiled transform (LRU-bounded).
    pub fn insert(&self, plugin_id: &str, component: TransformComponent) {
        self.components.insert(plugin_id, component);
    }

    pub fn evict(&self, plugin_id: &str) {
        self.components.remove(plugin_id);
        let _ = std::fs::remove_dir_all(self.cache_dir.join(plugin_id));
    }

    /// Runs the transform and returns the parsed structured content together
    /// with the attachment indices it selected.
    pub fn invoke_blocking(
        &self,
        plugin_id: &str,
        path: &Path,
        input: TransformInput,
        deadline: Instant,
        cancellation: CancellationToken,
    ) -> Result<(Value, Vec<u32>)> {
        let component = self.component(plugin_id, path)?;
        let _active = self.epoch.begin();
        let mut store = budgeted_store(
            &self.engine,
            TransformState {
                budget: ComponentBudget::new(deadline, cancellation),
            },
        );
        let bindings = component
            .instantiate(&mut store)
            .map_err(|error| anyhow!("failed to instantiate MCP transform component: {error}"))?;
        let output = bindings
            .squire_mcp_transform_transform()
            .call_transform(&mut store, &input)
            .map_err(|error| anyhow!("MCP transform invocation failed: {error}"))?
            .map_err(anyhow::Error::msg)?;
        let structured_content: Value = serde_json::from_str(&output.structured_json)
            .context("MCP transform returned invalid structured JSON")?;
        if !structured_content.is_object() {
            bail!("MCP transform structured JSON must be an object");
        }
        if let Some(index) = output
            .attachments
            .iter()
            .find(|index| **index as usize >= input.attachments.len())
        {
            bail!("MCP transform returned unknown attachment index {index}");
        }
        Ok((structured_content, output.attachments))
    }

    fn component(&self, plugin_id: &str, path: &Path) -> Result<TransformComponent> {
        if let Some(component) = self.components.get(plugin_id) {
            return Ok(component);
        }
        let component = self.load_and_link(plugin_id, path, true)?;
        self.insert(plugin_id, component.clone());
        Ok(component)
    }
}
