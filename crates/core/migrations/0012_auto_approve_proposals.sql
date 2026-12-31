-- Operator-controlled proposal auto-approval setting (change
-- prd-ticket-quality-and-auto-approve, design D1): persists across restarts
-- in the one-row factory_state table; defaults off so a human approves first.
ALTER TABLE factory_state ADD COLUMN auto_approve_proposals BOOLEAN NOT NULL DEFAULT FALSE;
