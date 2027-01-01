-- Canonical environment preflight and human browser-verification decision
-- gate inputs (change streamline-factory-runs-and-verification): nullable
-- JSONB so legacy rows read None without backfill.
ALTER TABLE tickets ADD COLUMN environment_preflight JSONB NULL;
ALTER TABLE tickets ADD COLUMN browser_verification JSONB NULL;
