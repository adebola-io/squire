-- Host runtime configuration and per-conversation session bindings for ACP
-- providers registered in `provider_profiles` (`kind = 'acp'`).

CREATE TABLE acp_runtimes (
    profile_id        TEXT PRIMARY KEY,
    command           TEXT,   -- NULL: run the `agy` found on this computer
    args_json         TEXT NOT NULL DEFAULT '[]',
    default_cwd       TEXT,
    preferred_auth    TEXT,
    updated_at        INTEGER NOT NULL
) STRICT;

-- The agent session an ACP Conversation's turns run in, written when its first
-- turn opens one. Whether a Conversation is ACP at all comes from its model's
-- provider profile (`conversations.model_profile_id`), not from this table.
CREATE TABLE acp_sessions (
    conversation_id   INTEGER PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
    cwd               TEXT NOT NULL,
    agent_session_id  TEXT NOT NULL,
    can_resume        INTEGER NOT NULL CHECK (can_resume IN (0, 1)),
    can_load          INTEGER NOT NULL CHECK (can_load IN (0, 1)),
    updated_at        INTEGER NOT NULL
) STRICT;
