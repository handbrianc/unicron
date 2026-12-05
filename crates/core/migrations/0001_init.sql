-- Factory baseline schema (design D8, establishes-factory-baseline tasks 4.1).
--
-- The tables mirror the unicron-core domain types; enum columns are TEXT with
-- CHECK constraints carrying the domain enum values in their serde
-- (snake_case) spelling. Structural sub-objects (gate inputs, block info,
-- event payloads) are stored as JSONB so the domain types stay the contract.

CREATE TABLE tickets (
    -- UUIDv7 strings (crate::ticket::TicketId), sortable by creation time.
    id                   UUID PRIMARY KEY,
    title                TEXT NOT NULL,
    -- Status (crate::status::Status), pipeline order plus blocked.
    status               TEXT NOT NULL CHECK (status IN (
                             'idea', 'proposed', 'ready', 'implementing',
                             'verifying', 'done', 'blocked')),
    created_at           TIMESTAMPTZ NOT NULL,
    updated_at           TIMESTAMPTZ NOT NULL,
    -- Option<OpenSpecLink>; the change id is extracted for querying.
    openspec             JSONB NULL,
    openspec_change      TEXT NULL,
    -- Option<HumanApproval>
    approval             JSONB NULL,
    -- Option<AtomicityVerdict>
    atomicity            JSONB NULL,
    current_state_doc    TEXT NULL,
    dashboard_facing     BOOLEAN NOT NULL DEFAULT FALSE,
    -- Option<TestResults> (DoD gate inputs)
    test_results         JSONB NULL,
    -- Option<BlockInfo>: the current escalation, case and reason extracted
    -- for querying (escalations keeps the historical record).
    blocked              JSONB NULL,
    blocked_case         TEXT NULL CHECK (blocked_case IN (
                             'proposal_approval', 'initial_architecture',
                             'high_risk_architecture_change',
                             'repeatedly_failing_loop', 'failing_tests',
                             'contradictory_requirements',
                             'high_risk_pull_request', 'high_risk_deployment')),
    blocked_reason       TEXT NULL,
    consecutive_failures INTEGER NOT NULL DEFAULT 0
                             CHECK (consecutive_failures >= 0),
    -- Vec<FailureRecord>
    failure_history      JSONB NOT NULL DEFAULT '[]'::jsonb,
    -- Vec<GateResult> (DoR/DoD state: every recorded gate evaluation)
    gate_results         JSONB NOT NULL DEFAULT '[]'::jsonb
);

-- The per-ticket audit trail: one row per DomainEvent, gap-free sequences
-- starting at 1 (crate::event::DomainEvent). `payload` is the full
-- self-contained event; role/actor/event/action/outcome are extracted for
-- the auditable-per-ticket queries (agent-orchestration spec).
CREATE TABLE ticket_events (
    ticket_id  UUID NOT NULL REFERENCES tickets (id) ON DELETE CASCADE,
    sequence   BIGINT NOT NULL CHECK (sequence > 0),
    ts         TIMESTAMPTZ NOT NULL,
    role       TEXT NOT NULL CHECK (role IN (
                   'planner', 'implementer', 'verifier', 'gatekeeper',
                   'human', 'system')),
    actor_name TEXT NOT NULL,
    event      TEXT NOT NULL,
    action     TEXT NULL,
    outcome    TEXT NULL CHECK (outcome IN ('succeeded', 'failed', 'refused',
                                             'escalated')),
    payload    JSONB NOT NULL,
    PRIMARY KEY (ticket_id, sequence)
);

-- Which agent session worked on which ticket and role (design D8; the
-- drill-down's session list and the failure evidence's session links).
CREATE TABLE sessions (
    -- The OpenCode session id (crate::ports::SessionHandle::session_id).
    id        TEXT PRIMARY KEY,
    ticket_id UUID NOT NULL REFERENCES tickets (id) ON DELETE CASCADE,
    role      TEXT NOT NULL CHECK (role IN (
                  'planner', 'implementer', 'verifier', 'gatekeeper',
                  'human', 'system')),
    model     TEXT NULL,
    state     TEXT NOT NULL CHECK (state IN ('open', 'closed')),
    opened_at TIMESTAMPTZ NOT NULL,
    closed_at TIMESTAMPTZ NULL
);

CREATE INDEX idx_sessions_ticket ON sessions (ticket_id, opened_at);

-- The append-only history of escalations raised per ticket (design D8/D9):
-- a ticket's current escalation lives on the ticket (blocked_*), this table
-- keeps every occurrence, including resumed ones.
CREATE TABLE escalations (
    id              BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    ticket_id       UUID NOT NULL REFERENCES tickets (id) ON DELETE CASCADE,
    escalation_case TEXT NOT NULL CHECK (escalation_case IN (
                        'proposal_approval', 'initial_architecture',
                        'high_risk_architecture_change',
                        'repeatedly_failing_loop', 'failing_tests',
                        'contradictory_requirements',
                        'high_risk_pull_request', 'high_risk_deployment')),
    reason          TEXT NOT NULL,
    -- Evidence links: failing output refs, session ids, change ids.
    links           JSONB NOT NULL DEFAULT '[]'::jsonb,
    ts              TIMESTAMPTZ NOT NULL
);

CREATE INDEX idx_escalations_ticket ON escalations (ticket_id, ts);

-- Persisted transcripts: the ordered stream of an OpenCode session, mirrored
-- from the event stream (tasks 4.1/5.2). Ordinals are per-session, 1-based
-- and gap-free.
CREATE TABLE transcripts (
    session_id TEXT NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    ordinal    BIGINT NOT NULL CHECK (ordinal > 0),
    -- The full TranscriptEntry (speaker, content, at).
    payload    JSONB NOT NULL,
    ts         TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (session_id, ordinal)
);
