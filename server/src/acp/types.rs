//! Domain types for the Antigravity provider (`provider_profiles.kind = 'acp'`).

use serde::{Deserialize, Serialize};

/// The one ACP provider Squire ships. Its runtime, installer and isolation
/// profile are all Antigravity's.
pub const ANTIGRAVITY: &str = "antigravity";

/// The environment variable an Antigravity runtime reads its API key from.
pub const API_KEY_ENV: &str = "GEMINI_API_KEY";

/// The model offered when the agent exposes no model selector: whatever it
/// runs by default.
pub const DEFAULT_MODEL: &str = "default";

/// Persisted per-host runtime settings for an ACP provider profile.
#[derive(Clone, Debug)]
pub struct AcpRuntimeConfig {
    pub profile_id: String,
    /// A specific executable to run, with `args`. Without one, Squire runs the
    /// `agy` it finds.
    pub command: Option<String>,
    pub args: Vec<String>,
    pub default_cwd: Option<String>,
    pub preferred_auth: Option<String>,
}

impl AcpRuntimeConfig {
    pub fn default_for(profile_id: &str) -> Self {
        Self {
            profile_id: profile_id.to_string(),
            command: None,
            args: Vec::new(),
            default_cwd: None,
            preferred_auth: None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAcpConfigInput {
    pub command: Option<Option<String>>,
    pub args: Option<Vec<String>>,
    pub default_cwd: Option<Option<String>>,
    /// Empty string deletes the stored API key; non-empty saves it.
    pub api_key: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeKind {
    /// The `agy` Squire found on this computer.
    Detected,
    /// The command set in the provider's settings.
    Custom,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedRuntime {
    pub kind: RuntimeKind,
    pub command: String,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpAuthMethod {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// Interactive terminal sign-in, which `authenticate` cannot run.
    pub terminal: bool,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpCapabilities {
    pub load_session: bool,
    pub resume_session: bool,
    pub image_prompt: bool,
    pub logout: bool,
}

/// What an adapter reports about itself in its `initialize` response.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterInfo {
    pub name: Option<String>,
    pub version: Option<String>,
    pub capabilities: AcpCapabilities,
    pub auth_methods: Vec<AcpAuthMethod>,
}

#[derive(Clone, Debug)]
pub struct DiscoveredAcpModel {
    pub id: String,
    pub name: String,
}

/// The model and reasoning selectors a session advertises, with their
/// current values. Agent-internal option IDs never leave the server.
#[derive(Clone, Debug, Default)]
pub struct DiscoveredOptions {
    pub model_option_id: Option<String>,
    pub models: Vec<DiscoveredAcpModel>,
    pub current_model_id: Option<String>,
    pub thought_option_id: Option<String>,
    pub thought_levels: Vec<String>,
    pub current_thought_level: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AcpAuthState {
    Unknown,
    Authenticated,
    AuthRequired,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AcpStatus {
    Checking,
    Ready,
    AuthRequired,
    Missing,
    Incompatible,
    Installing,
    Error,
}

/// The latest probe of an ACP provider on this host.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpProbeState {
    /// The runtime that was resolved, if any.
    pub runtime: Option<ResolvedRuntime>,
    /// What the runtime reported from `initialize`, if it got that far.
    pub adapter: Option<AdapterInfo>,
    /// Whether the adapter is one Squire can confine to its own tools.
    pub adapter_verified: bool,
    /// Why the adapter is or is not verified, or why no runtime resolved.
    pub detail: String,
    pub auth_state: AcpAuthState,
    #[serde(skip)]
    pub options: DiscoveredOptions,
    /// A failure that kept the probe from finishing.
    pub error: Option<String>,
}

impl AcpProbeState {
    /// A probe that stopped before a verified adapter answered.
    pub fn unverified(
        runtime: Option<ResolvedRuntime>,
        adapter: Option<AdapterInfo>,
        detail: String,
        error: Option<String>,
    ) -> Self {
        Self {
            runtime,
            adapter,
            adapter_verified: false,
            detail,
            auth_state: AcpAuthState::Unknown,
            options: DiscoveredOptions::default(),
            error,
        }
    }

    pub fn status(&self) -> AcpStatus {
        if self.error.is_some() {
            AcpStatus::Error
        } else if self.runtime.is_none() {
            AcpStatus::Missing
        } else if !self.adapter_verified {
            AcpStatus::Incompatible
        } else if self.auth_state == AcpAuthState::AuthRequired {
            AcpStatus::AuthRequired
        } else {
            AcpStatus::Ready
        }
    }

    /// Why the provider cannot run a chat, or `None` when it can.
    pub fn problem(&self) -> Option<String> {
        match self.status() {
            AcpStatus::Ready => None,
            AcpStatus::AuthRequired => Some(
                "Sign in to Antigravity first: Settings → Providers → Google Antigravity.".into(),
            ),
            AcpStatus::Error => self.error.clone(),
            _ => Some(self.detail.clone()),
        }
    }
}

/// Public view returned by `GET /desktop/acp/:profile_id/status`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpStatusView {
    pub status: AcpStatus,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub default_cwd: Option<String>,
    pub has_api_key: bool,
    /// Whether Google publishes an installer for this platform.
    pub can_install: bool,
    pub probe: Option<AcpProbeState>,
}
