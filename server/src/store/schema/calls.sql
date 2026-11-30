-- One durable record per tool or plugin call, whether foreground or detached.
-- Preserve public ids emitted to models and the UI while giving each call an
-- internal SQLite key. A promoted call keeps one payload (never copied).
CREATE TABLE calls (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    public_id        TEXT NOT NULL UNIQUE,
    conversation_id  INTEGER REFERENCES conversations(id) ON DELETE CASCADE,
    thread_id        INTEGER REFERENCES threads(id) ON DELETE CASCADE,
    message_id       INTEGER REFERENCES messages(id) ON DELETE CASCADE,
    ordinal          INTEGER,
    provider_call_id TEXT,
    source           TEXT NOT NULL,
    tool             TEXT NOT NULL,
    plugin_id        TEXT,
    action           TEXT,
    label            TEXT NOT NULL,
    mutative         INTEGER NOT NULL CHECK (mutative IN (0,1)),
    status           TEXT NOT NULL CHECK (
        status IN ('pending','running','completed','error','skipped','cancelled','rejected','interrupted')
    ),
    boot_id          TEXT,
    started_at       INTEGER,
    detached_at      INTEGER,
    finished_at      INTEGER,
    duration_ms      INTEGER,
    error            TEXT,
    command          TEXT,
    cwd              TEXT,
    metadata         TEXT,
    attachment_count INTEGER NOT NULL DEFAULT 0,
    payload_id       INTEGER REFERENCES payloads(id) ON DELETE SET NULL,
    foreground_text  TEXT,
    -- A multi_tool_use_parallel child names its parent call. Children are
    -- recorded from their first instant but listed only once promoted.
    parent_public_id TEXT,
    CHECK ((conversation_id IS NULL) <> (thread_id IS NULL)),
    UNIQUE (message_id, ordinal)
) STRICT;
CREATE INDEX calls_by_message ON calls(message_id,ordinal) WHERE message_id IS NOT NULL;
CREATE INDEX calls_by_thread ON calls(thread_id,started_at DESC,public_id DESC)
    WHERE thread_id IS NOT NULL;
CREATE INDEX calls_by_time ON calls(started_at)
    WHERE thread_id IS NOT NULL AND payload_id IS NOT NULL;
CREATE INDEX calls_running ON calls(status,boot_id) WHERE status='running';
CREATE INDEX calls_detached ON calls(conversation_id,started_at)
    WHERE detached_at IS NOT NULL;

-- Conversation jobs have their final result in jobs.payload_id; the original
-- foreground call payload holds the promotion notification the model saw.
INSERT INTO calls (
    public_id,conversation_id,message_id,ordinal,provider_call_id,
    source,tool,plugin_id,action,label,mutative,status,boot_id,
    started_at,detached_at,finished_at,duration_ms,error,
    attachment_count,payload_id,foreground_text
)
SELECT CAST(t.id AS TEXT),t.conversation_id,t.message_id,t.ordinal,t.call_id,
       'agent',t.tool,t.plugin_id,t.action,t.label,t.mutative,
       COALESCE(j.state,t.status),COALESCE(j.boot_id,t.boot_id),
       t.started_at,j.started_at,
       COALESCE(j.finished_at,t.finished_at),t.duration_ms,t.error,
       t.attachment_count,COALESCE(j.payload_id,t.payload_id),
       CASE WHEN j.id IS NOT NULL THEN p.model_text END
FROM tool_calls t
LEFT JOIN jobs j ON j.conversation_id=t.conversation_id
    AND j.public_id=CAST(t.id AS TEXT)
LEFT JOIN payloads p ON p.id=t.payload_id;

INSERT INTO calls (
    public_id,thread_id,source,tool,plugin_id,action,label,mutative,
    status,boot_id,started_at,detached_at,finished_at,duration_ms,
    error,command,cwd,metadata,payload_id
)
SELECT CAST(t.id AS TEXT),t.thread_id,t.source,t.tool,t.plugin_id,t.action,
       t.description,COALESCE((
         SELECT mutative FROM plugin_actions pa
         WHERE pa.plugin_id=t.plugin_id AND pa.action=t.action LIMIT 1
       ),0),COALESCE(j.state,t.status),
       COALESCE(j.boot_id,t.boot_id),t.started_at,t.promoted_at,
       COALESCE(j.finished_at,t.finished_at),t.duration_ms,t.error,
       t.command,t.cwd,t.metadata,
       -- Retention may have pruned the call's payload; keep the job's copy then.
       COALESCE(t.payload_id,j.payload_id)
FROM thread_calls t
LEFT JOIN jobs j ON j.thread_id=t.thread_id
    AND j.public_id=CAST(t.id AS TEXT);

-- A user can remove the assistant message while its job is detached.
-- Such jobs have no surviving call but must remain checkable after upgrade.
INSERT INTO calls (
    public_id,conversation_id,thread_id,source,tool,action,label,
    mutative,status,boot_id,started_at,detached_at,finished_at,payload_id
)
SELECT j.public_id,j.conversation_id,j.thread_id,'agent','use_action',
       j.action,j.action,1,j.state,j.boot_id,j.started_at,j.started_at,
       j.finished_at,j.payload_id
FROM jobs j
WHERE NOT EXISTS (SELECT 1 FROM calls c WHERE c.public_id=j.public_id);

-- Only one payload survives promotion. Capture obsolete payloads before
-- removing the source tables, then delete their attachment rows with them.
CREATE TEMP TABLE obsolete_call_payloads(id INTEGER PRIMARY KEY);
INSERT OR IGNORE INTO obsolete_call_payloads
SELECT t.payload_id FROM tool_calls t JOIN jobs j
  ON j.conversation_id=t.conversation_id AND j.public_id=CAST(t.id AS TEXT)
WHERE j.payload_id IS NOT NULL AND t.payload_id<>j.payload_id;
INSERT OR IGNORE INTO obsolete_call_payloads
SELECT j.payload_id FROM jobs j JOIN thread_calls t
  ON j.thread_id=t.thread_id AND j.public_id=CAST(t.id AS TEXT)
WHERE j.payload_id IS NOT NULL AND t.payload_id IS NOT NULL
  AND j.payload_id<>t.payload_id;

DROP TRIGGER tool_calls_drop_payload;
DROP TRIGGER thread_calls_drop_payload;
DROP TRIGGER jobs_drop_payload;
DROP TRIGGER thread_calls_activity_insert;
DROP TRIGGER thread_calls_activity_update;

DROP TABLE jobs;
DROP TABLE tool_calls;
DROP TABLE thread_calls;

DELETE FROM payloads
WHERE id IN (SELECT id FROM obsolete_call_payloads)
  AND NOT EXISTS (SELECT 1 FROM calls c WHERE c.payload_id=payloads.id);
DROP TABLE obsolete_call_payloads;

-- Counts cover listed calls: top-level calls, and parallel children once
-- promoted. Recompute them for the copied rows before triggers take over.
UPDATE threads SET
    call_count=(SELECT COUNT(*) FROM calls c WHERE c.thread_id=threads.id),
    error_count=(SELECT COUNT(*) FROM calls c
                 WHERE c.thread_id=threads.id AND c.status='error');

CREATE TRIGGER calls_drop_payload AFTER DELETE ON calls
WHEN old.payload_id IS NOT NULL BEGIN
    DELETE FROM payloads WHERE id=old.payload_id;
END;
CREATE TRIGGER calls_activity_insert AFTER INSERT ON calls
WHEN new.thread_id IS NOT NULL BEGIN
    UPDATE threads SET
        call_count=call_count
            + (new.parent_public_id IS NULL OR new.detached_at IS NOT NULL),
        error_count=error_count
            + ((new.parent_public_id IS NULL OR new.detached_at IS NOT NULL)
               AND new.status='error'),
        last_activity_at=MAX(last_activity_at,new.started_at),
        rev=rev+1 WHERE id=new.thread_id;
    UPDATE connections
    SET last_activity_at=MAX(last_activity_at,new.started_at)
    WHERE id=(SELECT connection_id FROM threads WHERE id=new.thread_id);
END;
-- Promotion ends a foreground interval, so it counts as activity too; this
-- keeps every Working deadline within a fixed horizon of last_activity_at.
CREATE TRIGGER calls_activity_update AFTER UPDATE OF status, detached_at ON calls
WHEN new.thread_id IS NOT NULL BEGIN
    UPDATE threads SET
        call_count=call_count
            + (new.parent_public_id IS NULL OR new.detached_at IS NOT NULL)
            - (old.parent_public_id IS NULL OR old.detached_at IS NOT NULL),
        error_count=error_count
            + ((new.parent_public_id IS NULL OR new.detached_at IS NOT NULL)
               AND new.status='error')
            - ((old.parent_public_id IS NULL OR old.detached_at IS NOT NULL)
               AND old.status='error'),
        last_activity_at=MAX(last_activity_at,
            COALESCE(new.finished_at,new.detached_at,new.started_at)),
        rev=rev+1 WHERE id=new.thread_id;
    UPDATE connections
    SET last_activity_at=MAX(last_activity_at,
        COALESCE(new.finished_at,new.detached_at,new.started_at))
    WHERE id=(SELECT connection_id FROM threads WHERE id=new.thread_id);
END;
