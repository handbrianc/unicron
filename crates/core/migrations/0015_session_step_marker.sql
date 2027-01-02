-- Per-step activity marker for role session reuse (change fix-factory-run-findings,
-- design D4). Identifies in-flight work for a ticket+role without creating a new
-- session row per step; legacy rows keep NULL and fall back to opened_at.
ALTER TABLE sessions ADD COLUMN last_step_at TIMESTAMPTZ NULL;

-- Latest open role session lookup for ticket/role reuse.
CREATE INDEX idx_sessions_open_ticket_role ON sessions (ticket_id, role)
    WHERE state = 'open';
