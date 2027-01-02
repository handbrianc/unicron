-- Persisted host-terminal UI opt-out (change fix-factory-run-findings,
-- design terminal default-enabled + persisted opt-out): persists across
-- restarts in the one-row factory_state table; defaults false so the
-- terminal stays enabled by default unless the operator opts out or sets an
-- explicit disabling environment override.
ALTER TABLE factory_state ADD COLUMN terminal_opt_out BOOLEAN NOT NULL DEFAULT FALSE;
