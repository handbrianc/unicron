# Spec Delta

## ADDED Requirements

### Requirement: Role prompts enforce verification capability and honest evidence

The planner step ask and prompt SHALL direct the planner to write
`openspec/changes/<change-id>/verification-plan.json` naming exact runnable
unit, integration, and (when dashboard-facing) browser E2E commands, planned
repository-relative test paths, capability evidence, and the execution
environment summary. The gatekeeper prompt SHALL require confirming the plan
against the actual execution environment before implementation, correcting the
plan when a command is wrong, or ending with a failed verdict naming any
blocker that cannot be resolved. The implementer prompt SHALL require
repeatable smoke/E2E tests in the planned repository paths and repository
evidence paths rather than `/tmp` or other ephemeral locations. The verifier
prompt SHALL require the honest suite-status/evidence shape, reject docs-only
`passed: true` placeholders, direct evidence logs under the change's
repository `evidence/` directory, require dashboard-facing browser E2E to run,
and require a `failed` verdict when an applicable suite cannot run. Prompts
SHALL NOT direct agents to use ephemeral paths for verification harnesses or
evidence.

#### Scenario: Planner prompt plans verification
- **WHEN** the planner task prompt is built for a ticket linked to change `<change-id>`
- **THEN** it names `openspec/changes/<change-id>/verification-plan.json` and requires runnable suite commands with planned repository test paths and capability evidence

#### Scenario: Gatekeeper confirms capability
- **WHEN** the gatekeeper task prompt is built for a proposed ticket
- **THEN** it requires validating or correcting the verification plan against the actual environment and failing with the blocker when a planned verifier cannot run

#### Scenario: Verifier prompt requires honest statuses and repo evidence
- **WHEN** the verifier task prompt is built for a verifying ticket
- **THEN** it describes the explicit suite statuses, repository-relative evidence and output references, residual-risk field, rejection of dashboard E2E inapplicability, and `failed` verdict for suites that cannot run

### Requirement: Retried role steps receive previous failure context

When a role step is retried after a recorded failure and the ticket carries a
non-empty latest failure summary, the task prompt for the retried role SHALL
include that failure summary as prior failure context. The verifier retains its
existing verification-specific retry wording; other roles receive a generic
previous-attempt failure section.

#### Scenario: Gatekeeper retry sees prior blocker
- **WHEN** a gatekeeper step is retried after a failed review recorded in the ticket's failure history
- **THEN** the gatekeeper task prompt includes the latest failure summary so it can correct the verification plan or blocker

### Requirement: Bestpractices selections are cached and reused

The runner SHALL cache successful bestpractices document and piece selections
per ticket context fingerprint, role, status, linked change, and piece budget.
On a cache hit for a later attempt with the same key, the runner SHALL skip the
tool-free document and piece selection turns and selection-model switches,
resolve the cached pieces against the immutable library, apply the budget, fill
the same audit fields, set `selection_ran=false` with a descriptive
`selection_skipped_reason`, and record `selection_reused=true` in the audit
record. The task prompt on a cache hit SHALL include full ticket context
because no selection prompt carried context in that session. Changing the
ticket's proposal, intake, supplemental docs, current state, status, role, or
budget SHALL change the cache key so selections are not reused across changed
context.

#### Scenario: Retry reuses selection turns
- **WHEN** a role step is retried for the same ticket context, role, status, and budget after a previous successful selection
- **THEN** the selection turns are skipped, the cached pieces are applied, and the audit record marks the selection reused

#### Scenario: Changed ticket context invalidates cache
- **WHEN** the ticket's proposal or current-state documentation changes before the next role step
- **THEN** the cache key changes and the selection turns run again against the updated context

### Requirement: Task prompts keep a stable static prefix and batch tool use

The task prompt SHALL place role-invariant static blocks (verdict protocol and
operating rules) before dynamic bestpractices pieces, ticket context, and step
asks so shared static text forms a stable prompt prefix. Operating rules SHALL
instruct agents to batch related shell/build/test actions into fewer tool calls
and to avoid leaving verification harnesses or evidence only in `/tmp` or other
ephemeral paths. Existing tool-free selection turns and role tool-denial rules
SHALL remain in force; verification coverage requirements SHALL NOT be reduced.

#### Scenario: Static prefix precedes dynamic context
- **WHEN** a task prompt is built
- **THEN** the verdict protocol and operating rules appear before the dynamic selected pieces and ticket context

#### Scenario: Tool batching rule present
- **WHEN** a task prompt includes operating rules
- **THEN** the rules direct batching related shell/build/test actions and keeping evidence in repository paths

### Requirement: Project lifecycle finalizer runs before done

The runner SHALL expose a `ProjectLifecycle` port configured in
`RunnerOptions`. For a completed verifier step in verifying whose Definition of
Done inputs other than lifecycle are satisfied, the runner SHALL call the
finalizer against the ticket's project root before attempting the advance to
done, record the returned `LifecycleReport` on the ticket, and record a failed
lifecycle report when the port is missing, the project root is missing, or the
finalizer errors. A failed lifecycle report SHALL cause the Definition of Done
gate to refuse the advance and the existing verifier-ok/DoD-refused path SHALL
record a failed step that feeds escalation.

#### Scenario: Successful lifecycle recorded before done
- **WHEN** the verifier completes with all other DoD inputs satisfied and the lifecycle finalizer succeeds
- **THEN** the runner records the completed lifecycle report on the ticket before the gate evaluates done

#### Scenario: Lifecycle failure blocks done
- **WHEN** the lifecycle finalizer returns an error or a failed report
- **THEN** the ticket does not advance to done, the refusal names the lifecycle failure, and the verifier step is recorded as failed for escalation

#### Scenario: Non-verifier steps never run lifecycle
- **WHEN** a planner, implementer, or gatekeeper step completes or fails
- **THEN** the runner does not invoke the project lifecycle finalizer
