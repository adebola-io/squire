//! User-owned preferences frozen into each new conversation's system prompt.

use crate::store::Store;
use anyhow::{ensure, Result};
use rusqlite::OptionalExtension;
use serde::Serialize;

pub const MAX_INSTRUCTIONS: usize = 11_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    #[default]
    Default,
    Warm,
    Friendly,
    Concise,
}

impl Preset {
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "default" => Some(Self::Default),
            "warm" => Some(Self::Warm),
            "friendly" => Some(Self::Friendly),
            "concise" => Some(Self::Concise),
            _ => None,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Warm => "warm",
            Self::Friendly => "friendly",
            Self::Concise => "concise",
        }
    }

    fn prompt(self) -> &'static str {
        match self {
            Self::Default => include_str!("../../../prompts/styles/default.md"),
            Self::Warm => include_str!("../../../prompts/styles/warm.md"),
            Self::Friendly => include_str!("../../../prompts/styles/friendly.md"),
            Self::Concise => include_str!("../../../prompts/styles/concise.md"),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Personalization {
    pub preset: Preset,
    pub instructions: String,
}

pub fn load(store: &Store) -> Result<Personalization> {
    store.read_blocking(|db| {
        let read = |key: &str| -> Result<Option<String>> {
            Ok(db
                .query_row("SELECT value FROM meta WHERE key=?1", [key], |row| {
                    row.get(0)
                })
                .optional()?)
        };
        Ok(Personalization {
            preset: read("style_preset")?
                .as_deref()
                .and_then(Preset::from_id)
                .unwrap_or_default(),
            instructions: read("custom_instructions")?.unwrap_or_default(),
        })
    })
}

/// Both preferences commit together, so a new conversation never reads a partial edit.
pub fn save(store: &Store, value: &Personalization) -> Result<()> {
    ensure!(
        value.instructions.chars().count() <= MAX_INSTRUCTIONS,
        "Custom instructions cannot exceed {MAX_INSTRUCTIONS} characters"
    );
    let preset = value.preset.id();
    let instructions = value.instructions.clone();
    store.write_blocking(move |tx| {
        for (key, value) in [
            ("style_preset", preset),
            ("custom_instructions", instructions.as_str()),
        ] {
            tx.execute(
                "INSERT INTO meta(key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                (key, value),
            )?;
        }
        Ok(())
    })
}

/// Read optional instructions without letting a preference-store error block agent work.
/// This is shared by native conversations and external start_thread bootstrap.
pub fn prompt_section_from_store(store: &Store) -> Option<String> {
    match load(store) {
        Ok(value) => prompt_section(&value),
        Err(error) => {
            tracing::warn!(?error, "Could not read personalization; using defaults");
            None
        }
    }
}

/// None preserves the pre-personalization system prompt byte-for-byte.
pub fn prompt_section(value: &Personalization) -> Option<String> {
    let preset = value.preset.prompt().trim();
    let instructions = value.instructions.trim();
    if preset.is_empty() && instructions.is_empty() {
        return None;
    }

    let mut section = String::from(
        "User preferences (set by the user in Settings; follow them unless they conflict with safety or the task):",
    );
    if !preset.is_empty() {
        section.push('\n');
        section.push_str(preset);
    }
    if !instructions.is_empty() {
        section.push_str("\n\nCustom instructions from the user:\n");
        section.push_str(instructions);
    }
    Some(section)
}
