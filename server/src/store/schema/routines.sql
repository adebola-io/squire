-- Routines (plan 047): replaces the unused commitments/briefs tables with
-- routines, triggers, firings, routine_runs, and remote_routines, and adds
-- event subjects and conversation routine links.

DELETE FROM changes WHERE entity_kind = 'commitment';
DELETE FROM notifications WHERE subject_kind = 'commitment';

DROP TABLE brief_items;
DROP TABLE briefs;
DROP TABLE firings;
DROP TABLE triggers;
DROP TABLE commitments;

CREATE TABLE routines (
  id                     INTEGER PRIMARY KEY AUTOINCREMENT,
  name                   TEXT NOT NULL,
  instruction            TEXT NOT NULL,
  conversation_mode      TEXT NOT NULL CHECK (conversation_mode IN ('ongoing', 'separate')),
  read_only              INTEGER NOT NULL CHECK (read_only IN (0, 1)),
  state                  TEXT NOT NULL DEFAULT 'active' CHECK (state IN ('active', 'paused', 'archived')),
  model_profile_id       INTEGER NOT NULL,
  model_id               TEXT NOT NULL,
  origin_conversation_id INTEGER REFERENCES conversations(id) ON DELETE SET NULL,
  origin_run_id          INTEGER REFERENCES routine_runs(id) ON DELETE SET NULL,
  -- Why the routine needs the user, e.g. its model or credentials failed
  -- before a run could start. Cleared when a run starts.
  attention_error        TEXT,
  -- Firings dropped because the pending queue was full, reported once in the
  -- next run's opening message.
  overflow_count         INTEGER NOT NULL DEFAULT 0,
  overflow_since         INTEGER,
  created_at             INTEGER NOT NULL,
  updated_at             INTEGER NOT NULL,
  rev                    INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE INDEX routines_list ON routines(state, updated_at DESC, id DESC);
CREATE INDEX routines_by_origin_conversation ON routines(origin_conversation_id)
  WHERE origin_conversation_id IS NOT NULL;
CREATE INDEX routines_by_origin_run ON routines(origin_run_id)
  WHERE origin_run_id IS NOT NULL;

CREATE TABLE triggers (
  id                   INTEGER PRIMARY KEY AUTOINCREMENT,
  routine_id           INTEGER NOT NULL REFERENCES routines(id) ON DELETE CASCADE,
  kind                 TEXT NOT NULL CHECK (kind IN ('at', 'recurring', 'event', 'app_launch')),
  spec_json            TEXT NOT NULL,
  event_type           TEXT,
  timezone             TEXT,
  enabled              INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
  next_fire_at         INTEGER,
  last_fired_at        INTEGER,
  fired_count          INTEGER NOT NULL DEFAULT 0,
  cursor               TEXT,
  next_poll_at         INTEGER,
  error_kind           TEXT CHECK (error_kind IN ('plugin_disabled', 'auth_required', 'plugin_removed', 'transient')),
  last_error           TEXT,
  consecutive_failures INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE INDEX triggers_due ON triggers(next_fire_at)
  WHERE enabled = 1 AND next_fire_at IS NOT NULL;
CREATE INDEX triggers_by_event ON triggers(event_type)
  WHERE kind = 'event' AND enabled = 1;
CREATE INDEX triggers_by_routine ON triggers(routine_id);

CREATE TABLE routine_runs (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  routine_id      INTEGER NOT NULL REFERENCES routines(id) ON DELETE CASCADE,
  conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
  wake_message_id INTEGER REFERENCES messages(id) ON DELETE SET NULL,
  subject_id      TEXT,
  started_at      INTEGER NOT NULL,
  ended_at        INTEGER,
  outcome         TEXT CHECK (outcome IN ('finished', 'failed', 'stopped')),
  error           TEXT
) STRICT;
CREATE INDEX routine_runs_by_routine ON routine_runs(routine_id, started_at DESC, id DESC);
CREATE INDEX routine_runs_by_conversation ON routine_runs(conversation_id, started_at DESC, id DESC);
CREATE INDEX routine_runs_open ON routine_runs(routine_id) WHERE ended_at IS NULL;
CREATE INDEX routine_runs_by_wake_message ON routine_runs(wake_message_id)
  WHERE wake_message_id IS NOT NULL;

CREATE TABLE firings (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  routine_id     INTEGER NOT NULL REFERENCES routines(id) ON DELETE CASCADE,
  trigger_id     INTEGER REFERENCES triggers(id) ON DELETE SET NULL,
  event_id       INTEGER REFERENCES events(id) ON DELETE SET NULL,
  cause          TEXT NOT NULL CHECK (cause IN ('scheduled', 'event', 'app_launch', 'run_now')),
  subject_id     TEXT,
  occurred_at    INTEGER NOT NULL,
  created_at     INTEGER NOT NULL,
  note           TEXT,
  status         TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'delivered')),
  delivered_at   INTEGER,
  run_id         INTEGER REFERENCES routine_runs(id) ON DELETE SET NULL
) STRICT;
CREATE UNIQUE INDEX firings_trigger_event_unique ON firings(trigger_id, event_id)
  WHERE trigger_id IS NOT NULL AND event_id IS NOT NULL;
CREATE INDEX firings_pending ON firings(routine_id, occurred_at ASC, id ASC)
  WHERE status = 'pending';
CREATE INDEX firings_pending_all ON firings(created_at ASC, id ASC)
  WHERE status = 'pending';
CREATE INDEX firings_by_run ON firings(run_id) WHERE run_id IS NOT NULL;
CREATE INDEX firings_by_event ON firings(event_id) WHERE event_id IS NOT NULL;
CREATE INDEX firings_by_trigger ON firings(trigger_id) WHERE trigger_id IS NOT NULL;

CREATE TABLE remote_routines (
  device_id    TEXT NOT NULL,
  routine_id   INTEGER NOT NULL,
  rev          INTEGER NOT NULL,
  state        TEXT NOT NULL CHECK (state IN ('active', 'paused', 'archived')),
  name         TEXT NOT NULL,
  summary      TEXT NOT NULL,
  next_fire_at INTEGER,
  updated_at   INTEGER NOT NULL,
  PRIMARY KEY (device_id, routine_id)
) STRICT;
CREATE INDEX remote_routines_state_order
  ON remote_routines(state, updated_at DESC, device_id DESC, routine_id DESC);

ALTER TABLE events ADD COLUMN subject_id TEXT;
ALTER TABLE events ADD COLUMN subject_title TEXT;

ALTER TABLE conversations ADD COLUMN routine_id INTEGER REFERENCES routines(id) ON DELETE SET NULL;
ALTER TABLE conversations ADD COLUMN routine_subject_id TEXT;
-- The conversation outlived its routine (set when the routine is deleted).
ALTER TABLE conversations ADD COLUMN routine_deleted INTEGER NOT NULL DEFAULT 0
  CHECK (routine_deleted IN (0, 1));
CREATE UNIQUE INDEX conversations_by_routine_subject
  ON conversations(routine_id, routine_subject_id)
  WHERE routine_id IS NOT NULL AND routine_subject_id IS NOT NULL;
CREATE INDEX conversations_by_routine
  ON conversations(routine_id)
  WHERE routine_id IS NOT NULL;
