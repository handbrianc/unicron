-- Persisted project execution order (change prd-full-automation-and-ordered-execution,
-- design D3): PRD-promoted tickets receive sequential work_order ranks in the
-- evaluated work order; legacy/manual rows without a rank fall back to
-- creation order (id/created_at). Nullable so existing rows migrate safely.
ALTER TABLE tickets ADD COLUMN work_order BIGINT;
CREATE INDEX tickets_work_order_idx ON tickets (work_order);
