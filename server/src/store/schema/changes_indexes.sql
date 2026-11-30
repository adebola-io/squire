-- Change-feed pages filter by kind and cursor; pruning scans by timestamp.
CREATE INDEX changes_by_kind_seq ON changes(entity_kind, seq);
CREATE INDEX changes_by_at ON changes(at);
