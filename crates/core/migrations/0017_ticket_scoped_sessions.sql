-- Ticket-scoped session reuse: record the session's project directory, the
-- role currently driving it after agent switches, and its chronological
-- role/model history. Existing rows keep `role` as the opening role and are
-- backfilled so the current role and history match pre-switch sessions.
ALTER TABLE sessions ADD COLUMN directory TEXT NULL;
ALTER TABLE sessions ADD COLUMN "current_role" TEXT NULL CHECK (
    "current_role" IS NULL OR "current_role" IN (
        'planner', 'implementer', 'verifier', 'gatekeeper',
        'ux_researcher', 'product_designer', 'frontend_engineer', 'data_engineer',
        'ai_ml_engineer', 'platform_engineer', 'security_engineer',
        'technical_writer', 'devops_release_engineer', 'site_reliability_engineer',
        'support_engineer', 'privacy_compliance_engineer',
        'human', 'system'));

UPDATE sessions SET "current_role" = role WHERE "current_role" IS NULL;

CREATE TABLE session_roles (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    session_id  TEXT NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    role        TEXT NOT NULL CHECK (role IN (
                    'planner', 'implementer', 'verifier', 'gatekeeper',
                    'ux_researcher', 'product_designer', 'frontend_engineer',
                    'data_engineer', 'ai_ml_engineer', 'platform_engineer',
                    'security_engineer', 'technical_writer',
                    'devops_release_engineer', 'site_reliability_engineer',
                    'support_engineer', 'privacy_compliance_engineer',
                    'human', 'system')),
    model       TEXT NULL,
    switched_at TIMESTAMPTZ NOT NULL
);

INSERT INTO session_roles (session_id, role, model, switched_at)
SELECT id, role, model, opened_at FROM sessions;

CREATE INDEX idx_session_roles_session ON session_roles (session_id, id);
CREATE INDEX idx_sessions_open_ticket ON sessions (ticket_id, opened_at)
    WHERE state = 'open';
