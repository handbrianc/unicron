-- Optimistic concurrency for ticket saves (change harden-board-data-integrity,
-- design D2): every save compares-and-swaps on the writer's version and bumps
-- the row's version on success, so a stale writer is refused instead of
-- silently overwriting a concurrent change (e.g. a human blocking a ticket
-- while an agent step runs).
ALTER TABLE tickets ADD COLUMN version BIGINT NOT NULL DEFAULT 0;
