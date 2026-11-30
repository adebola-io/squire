-- Pinning chats to the top of the sidebar (0 = unpinned, unix ms = pinned time).
ALTER TABLE conversations ADD COLUMN pinned_at INTEGER NOT NULL DEFAULT 0 CHECK (pinned_at >= 0);
CREATE INDEX conversations_pinned_list
  ON conversations(kind, pinned_at DESC, updated_at DESC, id DESC);

ALTER TABLE remote_conversations ADD COLUMN pinned_at INTEGER NOT NULL DEFAULT 0 CHECK (pinned_at >= 0);
CREATE INDEX remote_conversations_pinned_recent
  ON remote_conversations(pinned_at DESC, updated_at DESC, device_id DESC, conversation_id DESC);
