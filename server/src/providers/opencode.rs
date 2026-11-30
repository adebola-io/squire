//! OpenCode publishes each model's wire protocol and API URL in /models.
//! Use that authoritative listing for both discovery and inference; models.dev
//! remains a supplementary source of display metadata, not a routing gate.

use super::rig::RigProvider;
use super::types::{ModelProvider, ModelRequest, ModelStream};
use super::wire;
use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;
use url::Url;

const MAX_CATALOG_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Wire {
    ChatCompletions,
    Responses,
    Messages,
    Gemini,
}

impl Wire {
    fn from_api(name: &str) -> Option<Self> {
        match name {
            "chat-completions" => Some(Self::ChatCompletions),
            "responses" => Some(Self::Responses),
            "messages" => Some(Self::Messages),
            "generate-content" => Some(Self::Gemini),
            _ => None,
        }
    }

    fn rig_kind(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chatCompletions",
            Self::Responses => "responses",
            Self::Messages => "anthropic",
            Self::Gemini => "google",
        }
    }
}

#[derive(Clone)]
struct ModelRoute {
    wire: Wire,
    base_url: String,
    max_output: Option<u32>,
}

pub struct OpenCodeProvider {
    models_url: Url,
    api_key: Option<String>,
    session_header: Option<String>,
    http: reqwest::Client,
    routes: RwLock<HashMap<String, ModelRoute>>,
    adapters: Mutex<HashMap<(Wire, String), Arc<RigProvider>>>,
}

impl OpenCodeProvider {
    pub fn new(
        base_url: &str,
        api_key: Option<String>,
        session_header: Option<&str>,
    ) -> Result<Self> {
        let models_url = Url::parse(&format!("{}/models", base_url.trim_end_matches('/')))
            .context("Invalid OpenCode models URL")?;
        wire::session_header(session_header)?;
        Ok(Self {
            models_url,
            api_key,
            session_header: session_header.map(str::to_string),
            http: wire::client()?,
            routes: RwLock::new(HashMap::new()),
            adapters: Mutex::new(HashMap::new()),
        })
    }

    async fn refresh_routes(&self) -> Result<()> {
        // The catalog is public, so credentials are only sent to inference.
        let response = self
            .http
            .get(self.models_url.clone())
            .timeout(Duration::from_secs(15))
            .send()
            .await?
            .error_for_status()?;
        let bytes = crate::util::limited_bytes(
            response,
            MAX_CATALOG_BYTES,
            "OpenCode model listing is too large",
        )
        .await?;
        let document: Value =
            serde_json::from_slice(&bytes).context("Invalid OpenCode model listing")?;
        let models = document["data"]
            .as_array()
            .context("OpenCode model listing has no data array")?;
        let mut routes = HashMap::new();
        for model in models {
            let Some(id) = model["id"].as_str() else {
                continue;
            };
            let Some(apis) = model["api"].as_object() else {
                continue;
            };
            // A model may expose more than one protocol. Use a supported,
            // explicitly declared route; never infer one from the model ID.
            let Some((wire, endpoint)) = [
                "responses",
                "messages",
                "chat-completions",
                "generate-content",
            ]
            .into_iter()
            .filter_map(|name| Some((Wire::from_api(name)?, apis.get(name)?)))
            .next() else {
                continue;
            };
            let base_url = endpoint["base_url"]
                .as_str()
                .with_context(|| format!("OpenCode model {id} has no API URL"))?;
            let url = Url::parse(base_url)
                .with_context(|| format!("Invalid OpenCode API URL for {id}"))?;
            // The model listing is remote data. Never forward an API key to
            // another origin, even if it advertises a supported protocol.
            ensure!(
                url.origin() == self.models_url.origin()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none(),
                "OpenCode model {id} declares an unsafe API URL"
            );
            routes.insert(
                id.to_string(),
                ModelRoute {
                    wire,
                    base_url: base_url.trim_end_matches('/').to_string(),
                    max_output: model["limit"]["output"]
                        .as_u64()
                        .and_then(|value| value.try_into().ok()),
                },
            );
        }
        ensure!(
            !routes.is_empty(),
            "OpenCode lists no supported model routes"
        );
        *self.routes.write().await = routes;
        Ok(())
    }

    async fn route(&self, model: &str) -> Result<ModelRoute> {
        if let Some(route) = self.routes.read().await.get(model).cloned() {
            return Ok(route);
        }
        // A saved model can be used immediately after startup, before the
        // first model-picker discovery request has populated this cache.
        self.refresh_routes().await?;
        self.routes
            .read()
            .await
            .get(model)
            .cloned()
            .with_context(|| format!("OpenCode does not offer model {model}"))
    }

    async fn adapter(&self, route: &ModelRoute) -> Result<Arc<RigProvider>> {
        let key = (route.wire, route.base_url.clone());
        let mut adapters = self.adapters.lock().await;
        if let Some(adapter) = adapters.get(&key) {
            return Ok(adapter.clone());
        }
        let provider = RigProvider::new(
            &route.base_url,
            self.api_key.clone(),
            route.wire.rig_kind(),
            self.session_header.as_deref(),
        )?;
        let provider = match route.wire {
            Wire::ChatCompletions => provider.with_deepseek_gateway(),
            Wire::Gemini => provider.with_zen_gemini(),
            _ => provider,
        };
        let adapter = Arc::new(provider);
        adapters.insert(key, adapter.clone());
        Ok(adapter)
    }
}

#[async_trait]
impl ModelProvider for OpenCodeProvider {
    async fn list_models(&self) -> Result<Vec<String>> {
        self.refresh_routes().await?;
        let mut ids: Vec<_> = self.routes.read().await.keys().cloned().collect();
        ids.sort();
        Ok(ids)
    }

    async fn stream(
        &self,
        mut request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<ModelStream> {
        let route = self.route(&request.model).await?;
        if route.wire == Wire::Messages && request.max_output_tokens.is_none() {
            request.max_output_tokens = Some(route.max_output.with_context(|| {
                format!(
                    "OpenCode model {} has no published output limit",
                    request.model
                )
            })?);
        }
        self.adapter(&route).await?.stream(request, cancel).await
    }
}
