-- `triggers.event_type` duplicated `spec_json.eventType` and nothing read it.
DROP INDEX triggers_by_event;
ALTER TABLE triggers DROP COLUMN event_type;
