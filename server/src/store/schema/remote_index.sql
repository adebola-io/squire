-- The controller's index of every paired computer (plan 041, section 3).
--
-- One row per conversation and per thread holds that computer's own summary
-- JSON verbatim, plus the columns the index is ordered and searched by. Times
-- are epoch milliseconds parsed from the summary, because the summary keeps
-- the computer's own strings. All ordering columns of an index run one
-- direction, so a tie never falls back to comparing text ("9" before "10").
CREATE TABLE remote_index_devices (
  device_id TEXT PRIMARY KEY, mode TEXT NOT NULL CHECK (mode IN ('changes','list')),
  cursor INTEGER, boot_id TEXT, online INTEGER NOT NULL DEFAULT 0,
  synced_at INTEGER, error TEXT) STRICT;
CREATE TABLE remote_conversations (
  device_id TEXT NOT NULL, conversation_id INTEGER NOT NULL, rev INTEGER NOT NULL,
  updated_at INTEGER NOT NULL, title TEXT NOT NULL, preview TEXT, summary TEXT NOT NULL,
  PRIMARY KEY (device_id, conversation_id)) STRICT;
CREATE INDEX remote_conversations_recent
  ON remote_conversations (updated_at DESC, device_id DESC, conversation_id DESC);
CREATE TABLE remote_threads (
  device_id TEXT NOT NULL, thread_id TEXT NOT NULL, rev INTEGER NOT NULL,
  last_activity_at INTEGER NOT NULL, title TEXT NOT NULL, client TEXT NOT NULL,
  working_until INTEGER, summary TEXT NOT NULL,
  PRIMARY KEY (device_id, thread_id)) STRICT;
CREATE INDEX remote_threads_recent
  ON remote_threads (last_activity_at DESC, device_id DESC, thread_id DESC);
