-- Guided intake (change draft-proposal-on-create, design D1): the creator's
-- goal, constraints, and acceptance travel with the ticket so the planner is
-- prompted with the creator's details and context. Option<Intake>; all-empty
-- input stores as NULL, so existing rows read None without a backfill.
ALTER TABLE tickets ADD COLUMN intake JSONB NULL;
