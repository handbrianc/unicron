# Proposal

## Why

A live diagnosis of the 20-ticket factory run found that all 13 ready tickets
were stalled by Definition of Ready refusals for hours while every NATS
consumer had zero pending work. The stalls were not queue starvation: they
were deadlocks and false refusals in the readiness and durability path.

- Eight ready tickets carried valid environment preflights in shapes the
  canonical parser rejected (`probes`, `executables[].probe`,
  `version_or_bounded_output`, nested `version_probe`, structured
  `environment.summary`), and the parser silently cleared the preflight so the
  gate refused with only a generic "not recorded" message.
- Four ready tickets ran host tools through `unicron host-exec ...`; the gate
  demanded preflight coverage for `unicron` instead of the actual host tool.
- A stale project-level preflight cache (`cargo`/`rustc` unavailable) took
  precedence over a ticket's linked change preflight in planner prompts, so
  later plans copied the stale environment instead of probing the host bridge.
- Refused ready tickets refreshed disk inputs but never invoked an agent to
  repair fixable ready artifacts, so they waited forever for human input even
  though every approval criterion was already met.
- Gatekeeper `failed:` verdicts at Proposed were counted as ordinary step
  failures; the failure-loop threshold blocked tickets that were doing their
  job refusing an unrunnable verification plan. Contradictory-requirements
  escalations were distinct and must stay immediate.
- Implementation files written by roles before verification were left
  uncommitted. When the project directory was unbound and restored during an
  app restart, untracked implementation and test files vanished before the
  verifier ran.
- Transcript snapshot and remote-close bookkeeping repeatedly warned on typed
  HTTP 404 responses from OpenCode for sessions that were already gone; the
  session record stayed open and retried forever instead of closing cleanly.

## What Changes

- Make the canonical environment preflight parser accept the documented
  alternate field names and nested probe shapes the agents actually emit, while
  still failing closed on genuinely malformed or incomplete artifacts. Surface
  parse/validation errors on the ticket and in the DoR refusal criteria instead
  of silently clearing the preflight.
- Teach the preflight command parser to unwrap `unicron host-exec [ENV=...]
  <tool> ...` and shell `-c` wrappers to the real tool, and match preflight
  host-bridge probes to those commands. Add an exact canonical preflight JSON
  shape and host-bridge instructions to planner/gatekeeper prompts.
- Give a linked change preflight precedence over the project preflight cache in
  planner prompts, keeping the cache as the fallback for new changes only.
- Add bounded DoR remediation: reconcile publishes a gatekeeper remediation
  trigger for a refused ready ticket whose human approval is already recorded,
  the gatekeeper receives the refusal criteria and may correct the change's
  verification plan/preflight, and a still-refused remediation counts against
  the failure threshold instead of looping forever.
- Treat a gatekeeper `failed:` verdict at Proposed as a review refusal: record
  a refused Proposal gate result for visibility and retry context without
  incrementing the consecutive-failure counter or blocking via the
  repeatedly-failing-loop escalation. `contradictory-requirements` still
  escalates immediately.
- Add a durable implementation checkpoint: before verification can advance,
  completed pre-verification implementation steps commit the project's current
  work to git (excluding `.unicron/**`) with the Unicron identity. A checkpoint
  failure fails the step instead of advancing unprotected work.
- Close transcript/session bookkeeping gracefully when OpenCode returns a typed
  404: remote-gone snapshots close the persisted session record without leaving
  it open for retry, and snapshot callers treat a vanished remote session as
  already closed rather than warning forever.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `ticket-management`: Definition of Ready preflight parsing, host-bridge
  command coverage, parse-error surfacing, bounded ready remediation, and
  durable implementation checkpoint inputs.
- `agent-orchestration`: preflight prompt shape/precedence, gatekeeper review
  refusal semantics at Proposed, remediation trigger handling, and checkpoint
  enforcement before verification.
- `session-linkage`: typed 404 transcript/session-close cleanup.

## Impact

- `crates/core`: preflight parser/normalizer, host-exec/shell command
  extraction, preflight error field on tickets, gate criteria wording, and
  tests.
- `crates/core/src/openspec_fs.rs`: detailed preflight read result and change
  artifact error propagation.
- `crates/orchestrator/src/runner.rs`: planner/gatekeeper prompts, preflight
  precedence, gatekeeper review refusal handling, ready remediation flow,
  implementation checkpoint invocation, and tests.
- `crates/orchestrator/src/engine.rs`: failure-loop behavior tests around
  review refusals.
- `crates/server/src/state/mod.rs`, `real.rs`, `lifecycle.rs`: reconcile
  remediation trigger, preflight error propagation, transcript 404 cleanup,
  and git checkpoint/commit helper.
- Specs: `openspec/specs/ticket-management/spec.md`,
  `openspec/specs/agent-orchestration/spec.md`,
  `openspec/specs/session-linkage/spec.md`.
