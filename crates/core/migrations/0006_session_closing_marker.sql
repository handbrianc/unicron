-- Durable phase marker for transcript finalization.
--
-- A session snapshot is persisted before a close is attempted.  Once snapshot
-- persistence succeeds, `closing` is committed before the OpenCode DELETE.
-- This lets a restart retry the DELETE and closure-record write without ever
-- risking deletion of a session whose snapshot is missing.
ALTER TABLE sessions
    ADD COLUMN closing BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN closing_phase TEXT NULL CHECK (
        closing_phase IS NULL
        OR closing_phase IN ('snapshot_saved', 'remote_closed')
    );

CREATE INDEX idx_sessions_closing ON sessions (ticket_id)
    WHERE closing = TRUE;
