-- Verification capability in Definition of Ready and post-Done project
-- lifecycle hygiene (change harden-factory-run-quality): structured gate
-- inputs stored as nullable JSONB so legacy rows read None without backfill.
ALTER TABLE tickets ADD COLUMN verification_plan JSONB NULL;
ALTER TABLE tickets ADD COLUMN lifecycle JSONB NULL;
