//! What every MCP companion component (`transform.wasm`, `polling.wasm`)
//! shares: loading and caching compiled components, and the sandbox bounds
//! they run under.
use anyhow::{anyhow, Context, Result};
use std::{collections::HashMap, path::Path, sync::Mutex, time::Instant};
use tokio_util::sync::CancellationToken;
use wasmtime::{component::Component, Engine, Store, StoreLimits, StoreLimitsBuilder};

const MAX_MEMORY_BYTES: usize = 64 * 1024 * 1024;
const MAX_TABLE_ELEMENTS: usize = 10_000;
const MAX_INSTANCES: usize = 8;
const MAX_MEMORIES: usize = 2;
const MAX_TABLES: usize = 2;

const MAX_CACHED_COMPONENTS: usize = 16;
const LOW_RAM_CACHED_COMPONENTS: usize = 6;

/// The sandbox bounds every MCP companion component (`transform.wasm`,
/// `polling.wasm`) runs under: memory and table limits, a wall-clock deadline,
/// and cancellation, checked on each epoch tick.
pub(crate) struct ComponentBudget {
    limits: StoreLimits,
    pub deadline: Instant,
    pub cancellation: CancellationToken,
}

impl ComponentBudget {
    pub fn new(deadline: Instant, cancellation: CancellationToken) -> Self {
        let limits = StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY_BYTES)
            .table_elements(MAX_TABLE_ELEMENTS)
            .instances(MAX_INSTANCES)
            .memories(MAX_MEMORIES)
            .tables(MAX_TABLES)
            .build();
        Self {
            limits,
            deadline,
            cancellation,
        }
    }
}

/// Store data that carries a [`ComponentBudget`].
pub(crate) trait Budgeted: Send + 'static {
    fn budget(&mut self) -> &mut ComponentBudget;
}

/// A store whose component is stopped by its budget's limits, deadline, and
/// cancellation.
pub(crate) fn budgeted_store<T: Budgeted>(engine: &Engine, data: T) -> Store<T> {
    let mut store = Store::new(engine, data);
    store.limiter(|state| &mut state.budget().limits);
    store.set_epoch_deadline(1);
    store.epoch_deadline_callback(|mut store| {
        let budget = store.data_mut().budget();
        if budget.cancellation.is_cancelled() {
            return Err(wasmtime::Error::msg("invocation cancelled"));
        }
        if Instant::now() >= budget.deadline {
            return Err(wasmtime::Error::msg("invocation deadline expired"));
        }
        Ok(wasmtime::UpdateDeadline::Continue(1))
    });
    store
}

/// Compiled components of installed Plugins, least recently used dropped
/// first once the cache is full.
pub(crate) struct ComponentCache<P> {
    entries: Mutex<HashMap<String, (P, Instant)>>,
}

impl<P: Clone> ComponentCache<P> {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn get(&self, plugin_id: &str) -> Option<P> {
        let mut guard = self.entries.lock().unwrap();
        let (component, last_used) = guard.get_mut(plugin_id)?;
        *last_used = Instant::now();
        Some(component.clone())
    }

    pub fn insert(&self, plugin_id: &str, component: P) {
        let mut guard = self.entries.lock().unwrap();
        let cap = if crate::util::low_ram_host() {
            LOW_RAM_CACHED_COMPONENTS
        } else {
            MAX_CACHED_COMPONENTS
        };
        if !guard.contains_key(plugin_id) && guard.len() >= cap {
            if let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, (_, ts))| *ts)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest);
            }
        }
        guard.insert(plugin_id.to_string(), (component, Instant::now()));
    }

    pub fn remove(&self, plugin_id: &str) {
        self.entries.lock().unwrap().remove(plugin_id);
    }
}

/// Reads and compiles a companion component, reusing (and, with `persist`,
/// writing) its precompiled artifact under `cache_dir/<plugin_id>`. `kind`
/// names the file in errors (`MCP transform`, `MCP poller`).
pub(crate) fn load_component(
    engine: &Engine,
    cache_dir: &Path,
    plugin_id: &str,
    path: &Path,
    persist: bool,
    kind: &str,
) -> Result<Component> {
    let bytes =
        std::fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    let artifact = crate::wasm::cwasm_artifact_path(engine, cache_dir, plugin_id, &bytes);
    if persist && artifact.is_file() {
        // SAFETY: artifacts are written only by this runtime under SQUIRE_HOME.
        if let Ok(component) = unsafe { Component::deserialize_file(engine, &artifact) } {
            return Ok(component);
        }
        let _ = std::fs::remove_file(&artifact);
    }
    let serialized = {
        let _compile = crate::wasm::compile_gate().lock().unwrap();
        engine.precompile_component(&bytes).map_err(|error| {
            anyhow!(
                "{} is not a valid {kind} component: {error}",
                path.display()
            )
        })?
    };
    drop(bytes);
    if persist && crate::wasm::persist_cwasm(&artifact, &serialized).is_ok() {
        drop(serialized);
        // SAFETY: just written by this engine.
        if let Ok(component) = unsafe { Component::deserialize_file(engine, &artifact) } {
            return Ok(component);
        }
        let fallback = std::fs::read(&artifact)
            .with_context(|| format!("failed to read {}", artifact.display()))?;
        return unsafe { Component::deserialize(engine, &fallback) }
            .map_err(|error| anyhow!("failed to load compiled {kind}: {error}"));
    }
    // SAFETY: `serialized` was produced by this engine a moment ago.
    unsafe { Component::deserialize(engine, &serialized) }
        .map_err(|error| anyhow!("failed to load compiled {kind}: {error}"))
}
