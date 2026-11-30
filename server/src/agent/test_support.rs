//! Test doubles shared by the agent's tests: a provider that always gives
//! the same reply, and a model registered with it.
use crate::{
    providers::{
        catalog::ModelMetadata,
        store::{ModelPrefs, ProfileInput},
        types::{ModelEvent, ModelProvider, ModelRef, ModelRequest, ModelStream, StopReason},
    },
    state::AppState,
};
use anyhow::Result;
use async_trait::async_trait;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio_util::sync::CancellationToken;

pub(crate) struct StaticProvider {
    pub(crate) calls: Arc<AtomicUsize>,
    pub(crate) reply: String,
}

#[async_trait]
impl ModelProvider for StaticProvider {
    async fn stream(
        &self,
        _request: ModelRequest,
        _cancel: CancellationToken,
    ) -> Result<ModelStream> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let reply = self.reply.clone();
        let stream = futures_util::stream::iter(vec![
            Ok(ModelEvent::TextDelta(reply)),
            Ok(ModelEvent::Done {
                stop_reason: StopReason::EndTurn,
            }),
        ]);
        Ok(Box::pin(stream))
    }

    async fn list_models(&self) -> Result<Vec<String>> {
        Ok(vec![])
    }
}

pub(crate) fn setup_model(
    state: &AppState,
    profile_id: &str,
    model_id: &str,
    context_window: u32,
    max_output: u32,
    provider: Arc<dyn ModelProvider>,
) -> ModelRef {
    let saved = state
        .agent
        .save_profile(
            None,
            ProfileInput {
                id: Some(profile_id.into()),
                kind: "custom".into(),
                display_name: profile_id.into(),
                base_url: "http://127.0.0.1:9".into(),
                api_key: Some("test-key-1234567890".into()),
                session_header: None,
            },
        )
        .expect("save profile");
    state.agent.insert_test_provider(&saved.id, provider);
    let model = ModelRef {
        profile_id: saved.id,
        model_id: model_id.into(),
    };
    state
        .agent
        .save_model_prefs(
            &model,
            &ModelPrefs {
                metadata: Some(ModelMetadata {
                    context_window,
                    max_output,
                    tools: false,
                    vision: false,
                    reasoning_style: "none".into(),
                    input_price: None,
                    output_price: None,
                    cache_read_price: None,
                    cache_write_price: None,
                    name: None,
                    reasoning_levels: vec![],
                    reasoning_default: None,
                }),
                ..Default::default()
            },
        )
        .expect("save model prefs");
    model
}
