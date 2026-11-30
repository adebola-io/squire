-- Runtime state belongs to the boot that observed it. Reads classify stale
-- in-flight work without rewriting timestamps, payloads, or histories.
ALTER TABLE conversations ADD COLUMN boot_id TEXT;
ALTER TABLE tool_calls ADD COLUMN boot_id TEXT;
ALTER TABLE thread_calls ADD COLUMN boot_id TEXT;
ALTER TABLE jobs ADD COLUMN boot_id TEXT;
