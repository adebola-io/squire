//! Built-in provider directory. These are code-defined: display name, wire
//! kind, default base URL, key guidance and docs. They are materialized
//! into the providers table on startup (definitions refresh on directory
//! upgrades, secrets are never touched); nothing is seeded from settings.
//!
//! Wire rule: `anthropic` uses Messages, `responses` uses the Responses API,
//! `google` uses its own adapter, `opencode` routes each model to the format
//! OpenCode Go serves it on (see `opencode`), and the rest use Chat
//! Completions.

pub struct BuiltinProvider {
    pub id: &'static str,
    pub display_name: &'static str,
    /// Adapter selector and catalog key: Anthropic Messages, OpenAI Responses,
    /// Google, or OpenAI-compatible Chat Completions.
    pub kind: &'static str,
    pub base_url: &'static str,
    pub session_header: Option<&'static str>,
    /// Short label for the key field, e.g. `"API key"`.
    pub key_label: &'static str,
    pub key_placeholder: &'static str,
    pub doc_url: &'static str,
    /// Icon name in the shared set.
    pub icon: &'static str,
    /// Whether usage is billed to the user's own subscription rather than an
    /// API account, so Squire records tokens and shows no price.
    pub subscription_billed: bool,
}

pub const BUILTINS: &[BuiltinProvider] = &[
    BuiltinProvider {
        id: "anthropic",
        display_name: "Anthropic",
        kind: "anthropic",
        base_url: "https://api.anthropic.com",
        session_header: None,
        key_label: "API key",
        key_placeholder: "sk-ant-…",
        doc_url: "https://console.anthropic.com",
        icon: "anthropic",
        subscription_billed: false,
    },
    BuiltinProvider {
        id: "openai",
        display_name: "OpenAI",
        kind: "openai",
        base_url: "https://api.openai.com/v1",
        session_header: None,
        key_label: "API key",
        key_placeholder: "sk-…",
        doc_url: "https://platform.openai.com",
        icon: "openai",
        subscription_billed: false,
    },
    BuiltinProvider {
        id: "chatgpt",
        display_name: "ChatGPT",
        kind: "chatgpt",
        base_url: "https://chatgpt.com/backend-api/codex",
        session_header: None,
        key_label: "ChatGPT account",
        key_placeholder: "",
        doc_url: "https://chatgpt.com",
        icon: "openai",
        subscription_billed: true,
    },
    BuiltinProvider {
        id: "openai-responses",
        display_name: "OpenAI Responses",
        kind: "responses",
        base_url: "https://api.openai.com/v1",
        session_header: None,
        key_label: "API key",
        key_placeholder: "sk-…",
        doc_url: "https://platform.openai.com",
        icon: "openai",
        subscription_billed: false,
    },
    BuiltinProvider {
        id: "google",
        display_name: "Google",
        kind: "google",
        base_url: "https://generativelanguage.googleapis.com",
        session_header: None,
        key_label: "AI Studio API key",
        key_placeholder: "AIza…",
        doc_url: "https://ai.google.dev",
        icon: "google",
        subscription_billed: false,
    },
    BuiltinProvider {
        id: crate::acp::types::ANTIGRAVITY,
        display_name: "Google Antigravity",
        kind: "acp",
        base_url: "acp://antigravity",
        session_header: None,
        key_label: "Antigravity account",
        key_placeholder: "",
        doc_url: "https://antigravity.google/docs/cli/acp",
        icon: "google",
        subscription_billed: false,
    },
    BuiltinProvider {
        id: crate::acp::types::CLAUDE_AGENT,
        display_name: "Claude Code (ACP)",
        kind: "acp",
        base_url: "acp://claude",
        session_header: None,
        key_label: "Claude account (sign in with Claude Code)",
        key_placeholder: "",
        doc_url: "https://github.com/agentclientprotocol/claude-agent-acp",
        // The owner chose the brand mark over the letter tile on 2026-12-01,
        // knowing plan 048's D9 question 6 is still open with Anthropic.
        icon: "claude",
        subscription_billed: true,
    },
    BuiltinProvider {
        id: "xai",
        display_name: "xAI",
        kind: "xai",
        base_url: "https://api.x.ai/v1",
        session_header: None,
        key_label: "API key",
        key_placeholder: "xai-…",
        doc_url: "https://docs.x.ai",
        icon: "xai",
        subscription_billed: false,
    },
    BuiltinProvider {
        id: "deepseek",
        display_name: "DeepSeek",
        kind: "deepseek",
        base_url: "https://api.deepseek.com",
        session_header: None,
        key_label: "API key",
        key_placeholder: "sk-…",
        doc_url: "https://platform.deepseek.com",
        icon: "deepseek",
        subscription_billed: false,
    },
    BuiltinProvider {
        id: "zai",
        display_name: "ZAI",
        kind: "glm",
        base_url: "https://api.z.ai/api/paas/v4",
        session_header: None,
        key_label: "API key",
        key_placeholder: "…",
        doc_url: "https://docs.z.ai",
        icon: "zai",
        subscription_billed: false,
    },
    BuiltinProvider {
        id: "meta",
        display_name: "Meta",
        kind: "meta",
        base_url: "https://api.meta.ai/v1",
        session_header: None,
        key_label: "API key",
        key_placeholder: "…",
        doc_url: "https://dev.meta.ai/docs",
        icon: "meta",
        subscription_billed: false,
    },
    BuiltinProvider {
        id: "openrouter",
        display_name: "OpenRouter",
        kind: "openrouter",
        base_url: "https://openrouter.ai/api/v1",
        session_header: None,
        key_label: "API key",
        key_placeholder: "sk-or-…",
        doc_url: "https://openrouter.ai",
        icon: "openrouter",
        subscription_billed: false,
    },
    BuiltinProvider {
        id: "opencode-zen",
        display_name: "OpenCode Zen",
        kind: "opencode-zen",
        base_url: "https://opencode.ai/zen/v1",
        session_header: None,
        key_label: "API key",
        key_placeholder: "oc_sk_…",
        doc_url: "https://opencode.ai/docs/zen",
        icon: "opencode",
        subscription_billed: false,
    },
    BuiltinProvider {
        id: "opencode-go",
        display_name: "OpenCode Go",
        kind: "opencode",
        base_url: "https://opencode.ai/inference/go/v1",
        session_header: Some("x-opencode-session"),
        key_label: "API key",
        key_placeholder: "oc_sk_…",
        doc_url: "https://opencode.ai",
        icon: "opencode",
        subscription_billed: false,
    },
];

/// Whether this profile's usage is billed to the user's own subscription, so
/// Squire records tokens and never a price.
pub fn subscription_billed(profile_id: &str) -> bool {
    BUILTINS
        .iter()
        .any(|builtin| builtin.id == profile_id && builtin.subscription_billed)
}
