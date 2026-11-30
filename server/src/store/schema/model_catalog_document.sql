-- The upstream catalog is cached verbatim. Metadata and routing indexes are
-- derived in memory; a new Squire build never invalidates the stored document.
-- The old derived row cache is intentionally discarded on upgrade. Offline
-- starts use editable defaults until a successful online refresh.
DROP TABLE model_catalog;
CREATE TABLE model_catalog (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    document    BLOB NOT NULL,
    etag        TEXT,
    fetched_at  INTEGER NOT NULL
) STRICT;
