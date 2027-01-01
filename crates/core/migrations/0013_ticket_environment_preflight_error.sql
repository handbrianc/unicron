-- Durably record a present-but-invalid environment preflight parse or
-- validation error on the ticket (change fix-dor-gate-and-host-bridge-preflight,
-- design D1): nullable TEXT so legacy rows read None without backfill.
ALTER TABLE tickets ADD COLUMN environment_preflight_error TEXT NULL;
