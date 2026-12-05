//! SQLite persistence for `acp_runtimes` and `acp_sessions`.

use super::types::{AcpDriver, AcpRuntimeConfig, UpdateAcpConfigInput, API_KEY_ENV};
use crate::store::{secrets::Secrets, Store};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

fn api_key_secret_name(profile_id: &str) -> String {
    format!("acp:{profile_id}:{API_KEY_ENV}")
}

/// Whether Squire may keep a key for this profile at all. Agents the user
/// signs in to themselves keep none.
fn signs_in_here(profile_id: &str) -> bool {
    AcpDriver::for_profile(profile_id).is_none_or(AcpDriver::signs_in_here)
}

fn get_config_in(db: &Connection, profile_id: &str) -> Result<AcpRuntimeConfig> {
    let row = db
        .query_row(
            "SELECT command, args_json, preferred_auth \
             FROM acp_runtimes WHERE profile_id = ?1",
            [profile_id],
            |r| Ok((r.get(0)?, r.get::<_, String>(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((command, args, preferred_auth)) = row else {
        return Ok(AcpRuntimeConfig::default_for(profile_id));
    };
    Ok(AcpRuntimeConfig {
        profile_id: profile_id.to_string(),
        command,
        args: serde_json::from_str(&args)?,
        preferred_auth,
    })
}

pub fn get_config(store: &Store, profile_id: &str) -> Result<AcpRuntimeConfig> {
    let profile_id = profile_id.to_string();
    store.read_blocking(move |db| get_config_in(db, &profile_id))
}

/// Reads, changes and writes one profile's runtime row in a single write
/// transaction, so concurrent changes cannot overwrite each other.
fn modify_config<T: Send + 'static>(
    store: &Store,
    profile_id: &str,
    change: impl FnOnce(&Connection, &mut AcpRuntimeConfig) -> Result<T> + Send + 'static,
) -> Result<T> {
    let profile_id = profile_id.to_string();
    store.write_blocking(move |db| {
        let mut cfg = get_config_in(db, &profile_id)?;
        let value = change(db, &mut cfg)?;
        upsert_config_in(db, &cfg)?;
        Ok(value)
    })
}

pub fn get_api_key(store: &Store, profile_id: &str) -> Result<Option<String>> {
    store.secrets.get(&api_key_secret_name(profile_id))
}

/// Applies `input` and reports whether the runtime that would launch changed.
pub fn update_config(store: &Store, profile_id: &str, input: UpdateAcpConfigInput) -> Result<bool> {
    modify_config(store, profile_id, move |db, cfg| {
        let mut runtime_changed = false;
        if let Some(command) = input.command {
            let command = command
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            runtime_changed |= command != cfg.command;
            cfg.command = command;
        }
        if let Some(args) = input.args {
            runtime_changed |= args != cfg.args;
            cfg.args = args;
        }
        // Arguments belong to a specific command; without one they would be
        // settings nothing reads.
        if cfg.command.is_none() {
            cfg.args.clear();
        }
        if let Some(key) = input.api_key {
            // An agent the user signs in to themselves never takes a key here;
            // this is the server's check, so a direct call is refused too.
            if !signs_in_here(&cfg.profile_id) {
                anyhow::bail!(
                    "{} does not take an API key in Squire. Sign in to it yourself.",
                    cfg.profile_id
                );
            }
            let name = api_key_secret_name(&cfg.profile_id);
            match key.trim() {
                "" => Secrets::delete_in(db, &name)?,
                key => Secrets::set_in(db, &name, key)?,
            }
            runtime_changed = true;
        }
        Ok(runtime_changed)
    })
}

pub fn set_preferred_auth(store: &Store, profile_id: &str, method: Option<&str>) -> Result<()> {
    let method = method.map(str::to_string);
    modify_config(store, profile_id, move |_, cfg| {
        cfg.preferred_auth = method;
        Ok(())
    })
}

fn upsert_config_in(db: &Connection, cfg: &AcpRuntimeConfig) -> Result<()> {
    db.execute(
        "INSERT INTO acp_runtimes (
            profile_id, command, args_json, preferred_auth, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5)
        ON CONFLICT(profile_id) DO UPDATE SET
            command = excluded.command,
            args_json = excluded.args_json,
            preferred_auth = excluded.preferred_auth,
            updated_at = excluded.updated_at",
        params![
            cfg.profile_id,
            cfg.command,
            serde_json::to_string(&cfg.args)?,
            cfg.preferred_auth,
            chrono::Utc::now().timestamp_millis(),
        ],
    )?;
    Ok(())
}

/// Whether this host has ever set up or chatted with this provider, which is
/// when a startup check is worth launching its runtime for.
pub fn has_history(store: &Store, profile_id: &str) -> Result<bool> {
    let profile_id = profile_id.to_string();
    store.read_blocking(move |db| {
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM acp_runtimes WHERE profile_id = ?1) \
             OR EXISTS(SELECT 1 FROM acp_sessions s \
                       JOIN conversations c ON c.id = s.conversation_id \
                       JOIN provider_profiles p ON p.id = c.model_profile_id \
                       WHERE p.public_id = ?1)",
            [&profile_id],
            |r| r.get(0),
        )?)
    })
}

/// The ACP profile a Conversation runs on, if it runs on one.
pub fn conversation_profile(store: &Store, conversation_id: &str) -> Result<Option<String>> {
    let conversation_id = conversation_id.to_string();
    store.read_blocking(move |db| {
        Ok(db
            .query_row(
                "SELECT p.public_id FROM conversations c \
                 JOIN provider_profiles p ON p.id = c.model_profile_id \
                 WHERE c.id = ?1 AND p.kind = 'acp'",
                [&conversation_id],
                |r| r.get(0),
            )
            .optional()?)
    })
}

/// The agent session a Conversation is bound to, once its first turn opened one.
#[derive(Clone, Debug)]
pub struct StoredAcpSession {
    pub cwd: String,
    pub agent_session_id: String,
    pub can_resume: bool,
    pub can_load: bool,
}

impl StoredAcpSession {
    /// Whether a new agent process can pick this session up again.
    pub fn reopenable(&self) -> bool {
        self.can_resume || self.can_load
    }
}

pub fn get_session_in(db: &Connection, conversation_id: &str) -> Result<Option<StoredAcpSession>> {
    Ok(db
        .query_row(
            "SELECT cwd, agent_session_id, can_resume, can_load \
             FROM acp_sessions WHERE conversation_id = ?1",
            [conversation_id],
            |r| {
                Ok(StoredAcpSession {
                    cwd: r.get(0)?,
                    agent_session_id: r.get(1)?,
                    can_resume: r.get(2)?,
                    can_load: r.get(3)?,
                })
            },
        )
        .optional()?)
}

pub fn get_session(store: &Store, conversation_id: &str) -> Result<Option<StoredAcpSession>> {
    let conversation_id = conversation_id.to_string();
    store.read_blocking(move |db| get_session_in(db, &conversation_id))
}

pub fn upsert_session(
    store: &Store,
    conversation_id: &str,
    session: &StoredAcpSession,
) -> Result<()> {
    let conversation_id = conversation_id.to_string();
    let session = session.clone();
    store.write_blocking(move |db| {
        db.execute(
            "INSERT INTO acp_sessions (
                conversation_id, cwd, agent_session_id, can_resume, can_load, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(conversation_id) DO UPDATE SET
                cwd = excluded.cwd,
                agent_session_id = excluded.agent_session_id,
                can_resume = excluded.can_resume,
                can_load = excluded.can_load,
                updated_at = excluded.updated_at",
            params![
                conversation_id,
                session.cwd,
                session.agent_session_id,
                session.can_resume,
                session.can_load,
                chrono::Utc::now().timestamp_millis(),
            ],
        )?;
        Ok(())
    })
}

/// Whether a Conversation runs on an ACP provider: its model's profile kind,
/// the same source every other provider decision reads.
pub fn is_acp_conversation_in(db: &Connection, conversation_id: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM conversations c \
         JOIN provider_profiles p ON p.id = c.model_profile_id \
         WHERE c.id = ?1 AND p.kind = 'acp')",
        [conversation_id],
        |r| r.get(0),
    )?)
}

pub fn is_acp_conversation(store: &Store, conversation_id: &str) -> Result<bool> {
    let conversation_id = conversation_id.to_string();
    store.read_blocking(move |db| is_acp_conversation_in(db, &conversation_id))
}
