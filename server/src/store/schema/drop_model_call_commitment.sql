-- Drop the legacy commitment_id column once migration 24 has removed its
-- foreign-key clause and committed the reloaded schema.
ALTER TABLE model_calls DROP COLUMN commitment_id;
