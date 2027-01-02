# Design — Route verification failures to the implementer

## Context

`EscalationEngine::apply` records an explicit verifier `unicron-verdict:
failed:` outcome as a failure and leaves the ticket in `verifying` unless the
failure-loop threshold is exceeded. The reconciler therefore re-publishes the
`verifying` trigger, retrying the same verifier on unchanged implementation
until the ticket blocks as a repeatedly failing loop.

## Decisions

- **Explicit rework transition in core (D1).** Add
  `machine::return_verification_for_rework(ticket, actor)` alongside
  `machine::advance`. It is allowed only from `verifying`, moves the ticket to
  `implementing`, and emits the standard `StatusChanged` event. It is not a
  general backwards edge: `Status::can_advance_to` and the pipeline state
  machine remain strictly forward, so no other code path can rewind the board.
- **Runner routing after escalation (D2).** In
  `apply_step_outcome_inner`, after `EscalationEngine::apply` records the
  failure, route only when the role is `Verifier`, the ticket is still
  `verifying` (not blocked by the threshold), the outcome is `Failed`, and
  `agent_reported_failure` is true. On routing, mark the step delegated so
  `process_trigger` publishes a fresh `implementing` trigger; the ticket's
  new `default_role` is the implementer.
- **Failure accounting preserved (D3).** The escalation engine has already
  recorded the failure and incremented `consecutive_failures`; routing does not
  clear or double-count it, and does not bypass `failure_loop` blocking. The
  failure record stays in `failure_history`, so the implementer's existing
  previous-attempt context (`push_failure_context` generic branch) carries the
  verifier's summary on the next step.
- **Non-verdict failures keep existing paths (D4).** Runtime/protocol/session
  failures and DoD refusals do not set `agent_reported_failure`; they remain
  in `verifying` for verifier retry. `failing-tests` and
  `contradictory-requirements` verdicts continue to escalate directly through
  the engine.
- **Deterministic conflict replay (D5).** The routing condition depends only
  on the fresh ticket state and the recorded outcome, so `persist`'s conflict
  re-apply reproduces the same transition and delegated flag. If the ticket
  moved on mid-step, the existing stale handling records audit events only and
  does not rewind state.

## Risks

- **Loss of the verifier's artifact details.** The implementer sees the
  failure summary and evidence links from `failure_history`; it can inspect
  the verifier session transcript or evidence files referenced there for
  details. This matches existing previous-failure prompt behavior.
- **Threshold semantics.** `failure_loop` triggers when
  `consecutive_failures > failure_threshold`. Rework runs on failures up to
  and including the threshold; the next failure blocks without delegating.
  The existing counter-reset behavior (only human resume resets it) is
  unchanged.
