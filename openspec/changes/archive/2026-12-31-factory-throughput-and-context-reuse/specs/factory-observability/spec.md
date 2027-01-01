# factory-observability Specification

## Purpose
Expose factory runtime timing and queue health so orchestration bottlenecks
can be diagnosed before they compound.

## ADDED Requirements

### Requirement: Step audits record step duration, queue wait, and turn latency

Each role step audit SHALL record the step duration, the time the trigger spent
waiting before processing, and a turn-latency summary derived from the task
transcript timestamps (turn count, median gap, p90 gap, and maximum gap).
Timing fields SHALL be optional and serde-defaulted so legacy audit rows decode
unchanged. The runner SHALL also emit these timings in structured logs per
completed step.

#### Scenario: New step audit carries timing fields

- **WHEN** a role step completes or fails after opening a session
- **THEN** its persisted best-practices audit event carries step duration,
  queue wait, and turn-latency summary fields

#### Scenario: Legacy audit rows remain readable

- **WHEN** an audit event persisted before timing fields existed is decoded
- **THEN** it decodes with empty timing fields and renders safely

### Requirement: Runtime metrics endpoint reports queue and ticket backlog

The server SHALL expose `GET /api/metrics` returning JSON with the active
project, generation timestamp, total ticket count, ticket counts by status,
oldest non-terminal ticket age in seconds by status, and optional NATS queue
metrics. Queue metrics SHALL include stream message count, byte size, and
first/last stream sequence when a NATS trigger sink is configured, plus
per-role consumer delivered, ack-pending, pending, and waiting counts. The
in-memory test harness SHALL return null queue metrics.

#### Scenario: Metrics reflect backlog and queue state

- **WHEN** a client requests `GET /api/metrics` on a bound project
- **THEN** the response includes ticket counts and oldest non-terminal ages by
  status, and NATS stream/consumer metrics when the real queue is wired

#### Scenario: Queue metrics are unavailable in memory harness

- **WHEN** the server runs on the in-memory stack without a trigger sink
- **THEN** `/api/metrics` still returns ticket metrics with queue set to null
