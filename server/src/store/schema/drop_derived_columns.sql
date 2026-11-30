-- The call rows and boot identity are the source of truth. Only values that
-- a restart can make stale are dropped: running counts and the foreground
-- summary. call_count and error_count are written in the same transaction as
-- their cause and never need repair, so they stay (maintained from calls.sql).
DROP TRIGGER thread_calls_count_insert;
DROP TRIGGER thread_calls_count_update;
CREATE TRIGGER thread_calls_activity_insert AFTER INSERT ON thread_calls BEGIN
    UPDATE threads SET
        last_activity_at = MAX(last_activity_at, new.started_at),
        rev = rev + 1
    WHERE id = new.thread_id;
    UPDATE connections SET last_activity_at = MAX(last_activity_at, new.started_at)
    WHERE id = (SELECT connection_id FROM threads WHERE id = new.thread_id);
END;
CREATE TRIGGER thread_calls_activity_update AFTER UPDATE OF status ON thread_calls BEGIN
    UPDATE threads SET
        last_activity_at = MAX(last_activity_at, COALESCE(new.finished_at, new.started_at)),
        rev = rev + 1
    WHERE id = new.thread_id;
    UPDATE connections SET last_activity_at =
        MAX(last_activity_at, COALESCE(new.finished_at, new.started_at))
    WHERE id = (SELECT connection_id FROM threads WHERE id = new.thread_id);
END;

ALTER TABLE threads DROP COLUMN running_count;
ALTER TABLE threads DROP COLUMN foreground_count;
ALTER TABLE threads DROP COLUMN last_foreground_started_at;
ALTER TABLE threads DROP COLUMN last_foreground_end_at;
ALTER TABLE threads DROP COLUMN last_batch_had_ordinary;
ALTER TABLE threads DROP COLUMN current_batch_has_ordinary;
ALTER TABLE threads DROP COLUMN recent_foreground_gaps;
ALTER TABLE threads DROP COLUMN foreground_grace_ms;
-- Promotion still records the end of an MCP foreground interval.
ALTER TABLE conversations DROP COLUMN preview;
