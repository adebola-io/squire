-- Index foreign keys checked when deleting conversations, messages, and
-- payloads so cascading deletes never scan entire tables (notably `calls`,
-- which previously scanned once per deleted tool call via `calls_drop_payload`).
CREATE INDEX calls_by_conversation ON calls(conversation_id)
    WHERE conversation_id IS NOT NULL;
CREATE INDEX calls_by_payload ON calls(payload_id)
    WHERE payload_id IS NOT NULL;
CREATE INDEX conversations_by_parent ON conversations(parent_conversation_id)
    WHERE parent_conversation_id IS NOT NULL;
CREATE INDEX brief_items_by_conversation ON brief_items(discuss_conversation_id)
    WHERE discuss_conversation_id IS NOT NULL;
CREATE INDEX commitments_by_conversation ON commitments(conversation_id)
    WHERE conversation_id IS NOT NULL;
CREATE INDEX commitments_by_origin_conversation ON commitments(origin_conversation_id)
    WHERE origin_conversation_id IS NOT NULL;
CREATE INDEX commitments_by_origin_message ON commitments(origin_message_id)
    WHERE origin_message_id IS NOT NULL;
CREATE INDEX firings_by_delivered_message ON firings(delivered_message_id)
    WHERE delivered_message_id IS NOT NULL;
