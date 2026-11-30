-- The durable desktop cursor names an entity, not its full content.
-- Preserve sequence numbers so existing cursors still replay after upgrade.
CREATE TABLE changes_v2 (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    at INTEGER NOT NULL,
    entity_kind TEXT NOT NULL CHECK (entity_kind IN
        ('conversation','commitment','thread','brief','notification','settings',
         'plugin','installation')),
    entity_id INTEGER NOT NULL,
    public_id TEXT,
    rev INTEGER NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0 CHECK (deleted IN (0,1))
) STRICT;
INSERT INTO changes_v2(seq,at,entity_kind,entity_id,public_id,rev,deleted)
SELECT c.seq,c.at,c.entity_kind,c.entity_id,
       CASE WHEN c.entity_kind='thread' THEN t.public_id
            WHEN c.entity_kind='conversation' THEN CAST(c.entity_id AS TEXT)
            ELSE NULL END,
       c.rev,c.deleted
FROM changes c LEFT JOIN threads t ON c.entity_kind='thread' AND t.id=c.entity_id;
DROP TABLE changes;
ALTER TABLE changes_v2 RENAME TO changes;
CREATE INDEX changes_by_entity ON changes(entity_kind,entity_id);
CREATE INDEX changes_by_public_id ON changes(entity_kind,public_id);
