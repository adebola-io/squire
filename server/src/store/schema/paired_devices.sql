-- v18: account-independent installation identity and paired-device metadata.
-- Secret values live exclusively in secrets; refs below name those rows.
CREATE TABLE paired_identity (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    public_key BLOB NOT NULL CHECK (length(public_key) = 32),
    secret_ref TEXT NOT NULL UNIQUE REFERENCES secrets(key),
    created_at INTEGER NOT NULL
) STRICT;

CREATE TABLE paired_controllers (
    public_key BLOB PRIMARY KEY CHECK (length(public_key) = 32),
    name TEXT NOT NULL,
    kind TEXT,
    paired_at INTEGER NOT NULL,
    last_used_at INTEGER NOT NULL,
    generation TEXT NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE paired_targets (
    public_key BLOB PRIMARY KEY CHECK (length(public_key) = 32),
    name TEXT NOT NULL,
    kind TEXT,
    -- The hosted device id this target was paired with, for the account list.
    device_id TEXT,
    paired_at INTEGER NOT NULL,
    last_used_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE paired_pending (
    public_key BLOB PRIMARY KEY CHECK (length(public_key) = 32),
    name TEXT NOT NULL,
    kind TEXT,
    secret_ref TEXT NOT NULL UNIQUE REFERENCES secrets(key),
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL CHECK (expires_at > created_at)
) STRICT, WITHOUT ROWID;
CREATE INDEX paired_pending_expiry ON paired_pending(expires_at);

CREATE TABLE paired_invitations (
    id TEXT PRIMARY KEY,
    public_key BLOB NOT NULL CHECK (length(public_key) = 32),
    name TEXT NOT NULL,
    kind TEXT,
    secret_ref TEXT NOT NULL UNIQUE REFERENCES secrets(key),
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL CHECK (expires_at > created_at)
) STRICT, WITHOUT ROWID;
CREATE INDEX paired_invitations_expiry ON paired_invitations(expires_at);
