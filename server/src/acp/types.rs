//! Domain types for ACP provider profiles (`provider_profiles.kind = 'acp'`).

use serde::{Deserialize, Serialize};

/// Google Antigravity, run through the user's own `agy acp`.
pub const ANTIGRAVITY: &str = "antigravity";

/// Claude Code, run through the user's own `claude-agent-acp` adapter and
/// billed to their own Claude subscription.
pub const CLAUDE_AGENT: &str = "claude-code-acp";

/// The environment variable an Antigravity runtime reads its API key from.
pub const API_KEY_ENV: &str = "GEMINI_API_KEY";

/// The model offered when the agent exposes no model selector: whatever it
/// runs by default.
pub const DEFAULT_MODEL: &str = "default";

/// The ACP agents Squire knows how to run. Everything that differs between
/// them — where the runtime is found, how it is verified, how it is launched
/// and how the user is told about it — hangs off this.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpDriver {
    #[default]
    Antigravity,
    ClaudeAgent,
}

impl AcpDriver {
    pub fn for_profile(profile_id: &str) -> Option<Self> {
        match profile_id {
            ANTIGRAVITY => Some(Self::Antigravity),
            CLAUDE_AGENT => Some(Self::ClaudeAgent),
            _ => None,
        }
    }

    /// The builtin profile this driver serves.
    pub fn profile_id(self) -> &'static str {
        match self {
            Self::Antigravity => ANTIGRAVITY,
            Self::ClaudeAgent => CLAUDE_AGENT,
        }
    }

    /// The product name the user knows, for sentences Squire writes.
    pub fn product(self) -> &'static str {
        match self {
            Self::Antigravity => "Antigravity",
            Self::ClaudeAgent => "Claude Code",
        }
    }

    /// Whether Squire can install this runtime itself.
    pub fn can_install(self) -> bool {
        matches!(self, Self::Antigravity)
    }

    /// Whether Squire may sign this provider in and out. Claude Code keeps one
    /// login per configuration directory, shared with the user's terminal, so
    /// both stay there.
    pub fn signs_in_here(self) -> bool {
        matches!(self, Self::Antigravity)
    }

    pub fn not_installed(self) -> &'static str {
        match self {
            Self::Antigravity => "Antigravity isn't installed on this computer.",
            Self::ClaudeAgent => {
                "The Claude Code adapter for Squire isn't installed on this computer."
            }
        }
    }

    pub fn not_checked(self) -> &'static str {
        match self {
            Self::Antigravity => {
                "Squire is checking Antigravity on this computer. Try again in a moment."
            }
            Self::ClaudeAgent => {
                "Squire is checking Claude Code on this computer. Try again in a moment."
            }
        }
    }

    pub fn sign_in_required(self) -> &'static str {
        match self {
            Self::Antigravity => {
                "Sign in to Antigravity first: Settings → Providers → Google Antigravity."
            }
            Self::ClaudeAgent => {
                "Sign in with Claude in a terminal first: Settings → Providers → Claude Code (ACP) shows the command."
            }
        }
    }
}

/// Persisted per-host runtime settings for an ACP provider profile.
#[derive(Clone, Debug)]
pub struct AcpRuntimeConfig {
    pub profile_id: String,
    /// A specific executable to run, with `args`. Without one, Squire runs the
    /// runtime it finds for the profile's driver.
    pub command: Option<String>,
    pub args: Vec<String>,
    pub preferred_auth: Option<String>,
}

impl AcpRuntimeConfig {
    pub fn default_for(profile_id: &str) -> Self {
        Self {
            profile_id: profile_id.to_string(),
            command: None,
            args: Vec::new(),
            preferred_auth: None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAcpConfigInput {
    pub command: Option<Option<String>>,
    pub args: Option<Vec<String>>,
    /// Empty string deletes the stored API key; non-empty saves it.
    pub api_key: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeKind {
    /// The runtime Squire found on this computer.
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
    /// The agent accepts HTTP MCP servers, so Squire's own server can be
    /// handed to it per session.
    pub http_mcp: bool,
    /// The agent accepts a system prompt, in append mode.
    pub system_prompt: bool,
    /// The agent accepts additional workspace roots.
    pub additional_directories: bool,
    /// The agent can delete a stored session.
    pub delete_session: bool,
    /// The agent can copy a session into a new one (`session/fork`), which
    /// is how an agent chat branches.
    pub fork_session: bool,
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
    /// The driver whose wording this probe reports in.
    pub driver: AcpDriver,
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
        driver: AcpDriver,
        runtime: Option<ResolvedRuntime>,
        adapter: Option<AdapterInfo>,
        detail: String,
        error: Option<String>,
    ) -> Self {
        Self {
            driver,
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
            AcpStatus::AuthRequired => Some(self.driver.sign_in_required().into()),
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
    /// Which agent this profile runs, so the page can word itself for it.
    pub driver: AcpDriver,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub has_api_key: bool,
    /// Whether the vendor publishes an installer for this platform.
    pub can_install: bool,
    pub probe: Option<AcpProbeState>,
    /// For an agent the user signs in to themselves, the terminal commands
    /// that do it, quoted for this computer's shell.
    pub sign_in_commands: Vec<SignInCommand>,
}

/// A terminal command that signs in to an agent, by sign-in method.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInCommand {
    /// `claudeai` (a Claude subscription) or `console` (Anthropic Console).
    pub method: &'static str,
    pub command: String,
}
