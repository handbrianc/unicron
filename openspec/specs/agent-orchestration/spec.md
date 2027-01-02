# agent-orchestration Specification

## Purpose

Agent orchestration implements the observer pattern for the factory: agents subscribe to factory events over the message broker, the status a ticket occupies determines which agent role acts next, agents delegate to each other, and runaway work escalates to a human instead of looping forever.

## Requirements

### Requirement: Status entry invokes the configured agent role

When an eligible ticket enters a role status, the system SHALL trigger the
agent role configured for that status with the ticket's proposal and
documentation as context. Every non-terminal, non-blocked status SHALL
configure and invoke a governing agent: `idea` invokes the planner, `proposed`
the gatekeeper, `ready` and `implementing` the implementer, `verifying` the
verifier, and each of the twelve specialist role statuses invokes its own role
agent (`ux_researcher`, `product_designer`, `frontend_engineer`,
`data_engineer`, `ai_ml_engineer`, `platform_engineer`, `security_engineer`,
`technical_writer`, `devops_release_engineer`, `site_reliability_engineer`,
`support_engineer`, `privacy_compliance_engineer`). `blocked` (human
escalation) and `done` (terminal) SHALL invoke no autonomous agent. The trigger
SHALL be published only when the status change is confirmed against persisted
state: when the prior status cannot be read, the system SHALL NOT publish a
trigger (the reconcile loop re-derives pending work instead), so a storage
failure never re-invokes a role. A status trigger SHALL be suppressed when the
ticket is outside its project's active-ticket window: the first
`UNICRON_ACTIVE_TICKETS` unfinished tickets in persisted work order excluding
`done` and `blocked`. When an active-window slot frees, the server SHALL wake
the next eligible ticket(s) in work order. A `blocked` ticket SHALL NOT stall
later unfinished tickets.

#### Scenario: Ready ticket triggers the implementer

- **WHEN** an eligible ticket becomes ready within its project's active-ticket window
- **THEN** the implementing role is invoked with the ticket's proposal, supplemental docs, and current-state documentation

#### Scenario: Idea ticket triggers the planner with its details and context

- **WHEN** an eligible ticket created from a raw idea enters the idea column within its project's active-ticket window
- **THEN** the planner role is invoked with the ticket's reserved OpenSpec change id and captured intake as context, drafting the proposal into the reserved change directory

#### Scenario: Specialist role status triggers its governing agent

- **WHEN** an eligible ticket enters a specialist role status such as `security_engineer` within its project's active-ticket window
- **THEN** the role agent named for that status is invoked with the ticket's proposal and documentation as context

#### Scenario: Status without a configured role

- **WHEN** a ticket enters a status that has no agent role configured (such as `blocked` or `done`)
- **THEN** no agent is invoked; `blocked` waits for human escalation handling and `done` is terminal

#### Scenario: Unreadable prior status does not re-invoke

- **WHEN** a ticket is saved and its prior status cannot be read from storage
- **THEN** no work trigger is published for the save, and the reconcile loop re-derives the trigger if the ticket still needs work

#### Scenario: Ticket outside the active window does not dispatch

- **WHEN** a ticket is not among the first configured active-window unfinished tickets in its project's work order, excluding blocked tickets
- **THEN** no work trigger is published for it until an active-window slot frees

#### Scenario: Later ticket status change does not dispatch

- **WHEN** a ticket outside its project's active-ticket window changes to another role status
- **THEN** no work trigger is published for it

#### Scenario: Blocked ticket does not stall later work

- **WHEN** an earlier ticket is blocked and later unfinished tickets fit in the active window
- **THEN** the later tickets remain eligible for trigger publication and admission

#### Scenario: Finishing or unblocking a ticket wakes the next eligible ticket

- **WHEN** an active-window slot frees because a ticket reaches `done` or leaves `blocked`
- **THEN** the server publishes triggers for the next eligible unfinished ticket(s) in work order up to the active-window limit

#### Scenario: Finishing the earliest ticket wakes the next one

- **WHEN** an active ticket enters `done` and frees an active-window slot
- **THEN** the server publishes triggers for the next eligible unfinished ticket(s) in work order up to the active-window limit

### Requirement: Agents observe through the broker

Agent roles SHALL receive work triggers and state changes via the message broker and SHALL publish results back as events; the board's persistent state remains the single source of truth.

#### Scenario: Agent delegation
- **WHEN** an implementing agent finishes and requests verification
- **THEN** a verification event is published and the verifying role is invoked for the ticket

#### Scenario: Broker outage
- **WHEN** the message broker is unavailable
- **THEN** the board marks orchestration as degraded, and work triggers published while degraded are delivered once the broker is reachable again

### Requirement: Repeated failure escalates to a human

The system SHALL detect an agent loop that fails repeatedly on the same ticket and SHALL move the ticket to blocked with the failure history and session links attached.

#### Scenario: Loop threshold exceeded
- **WHEN** the same ticket fails its current step more than the configured consecutive-failure threshold
- **THEN** the ticket moves to blocked with case "repeatedly failing loop", a failure summary, and links to the failing sessions

#### Scenario: Resume after human fix
- **WHEN** a human unblocks the ticket after addressing the cause
- **THEN** the consecutive-failure counter resets and the ticket resumes from its last status

### Requirement: Failing test suites escalate to a human

When a ticket's test suite fails during verification, the system SHALL escalate the ticket to a human rather than retrying indefinitely.

#### Scenario: Verification fails
- **WHEN** the test suite fails on a ticket in verification
- **THEN** the ticket moves to blocked with case "failing tests" and the failing output is linked from the ticket

### Requirement: Agent work is auditable per ticket

For every automated action taken on a ticket, the system SHALL record which agent role acted, when, and with what result, viewable from the ticket.

#### Scenario: Review activity history
- **WHEN** a user opens a ticket's activity
- **THEN** each agent invocation is listed in order with its role, timestamp, and outcome

### Requirement: A step waits for the agent run to finish

When a role's step delivers its prompt, the system SHALL treat the run as
finished only when the session reports idle for that run (the session
detail's `time.idle` marks completion of the delivered prompt, not an earlier
run on a reused session), and SHALL read the turn's response from the
transcript only afterwards. When the completion budget expires, the system
SHALL continue polling until termination is known before recording a timeout
failure and allowing a retry. A prompt delivery that does not return in time
SHALL fall through to the completion poll rather than re-deliver the prompt
(a re-delivery would run the agent twice).

#### Scenario: Prompt response returns before the run finishes

- **WHEN** the prompt request returns while the session is still running
- **THEN** the runner polls the session detail until the delivered run reports idle, and only then reads the transcript and parses the turn response

#### Scenario: A second prompt on a reused session

- **WHEN** a role step delivers a later prompt to a session that already completed an earlier run (such as the needfulness turn followed by memory-selection turns and the task prompt)
- **THEN** the earlier run's idle marker does not finish the later prompt, and the runner waits until the idle marker reflects that later run

#### Scenario: Session never reports idle

- **WHEN** the session does not report idle within the step's wait budget
- **THEN** the step remains non-retryable until termination is known, and only then is a named timeout failure recorded

#### Scenario: Prompt delivery does not return in time

- **WHEN** the prompt request does not return within its delivery budget
- **THEN** the prompt is not re-sent, and the runner waits for completion by polling the session detail instead

### Requirement: A step's verdict reflects the run's outcome

A step SHALL be recorded as completed only when its transcript yields an
explicit verdict line. A run that ended in error (the session's terminal
outcome carries an error), a transcript with no assistant message, and an
assistant message without a verdict line SHALL all be recorded as a
failed step — never as completed — with the failure surfaced on the
ticket and counted toward the consecutive-failure threshold. The task prompt
SHALL direct the agent to write the verdict as a plain final line without
backticks, code fences, or surrounding markup. The runner SHALL parse the
last verdict line of the last assistant message, accepting a verdict line
wrapped in one matching pair of inline-code backticks as that line while
still treating missing or unrecognized verdict lines as failures.

#### Scenario: Provider error ends the run

- **WHEN** the session's terminal outcome reports an error (for example
  the provider refuses the request with a usage limit)
- **THEN** the step is recorded as failed with the error surfaced on the
  ticket, and the failure counts toward the consecutive-failure threshold

#### Scenario: Run finishes without a verdict line

- **WHEN** the run finishes without an error but the transcript's
  assistant messages contain no verdict line (or there is no assistant
  message at all)
- **THEN** the step is recorded as failed rather than completed

#### Scenario: Backtick-wrapped verdict line is still recognized

- **WHEN** the last assistant message ends with a recognized verdict line
  wrapped in one matching pair of inline-code backticks
- **THEN** the runner parses that line as the step's verdict

### Requirement: The planner's draft links to its ticket

When the planner completes having drafted an OpenSpec change into the
factory repo, the runner SHALL attach that change to the ticket — set the
ticket's change link and re-derive the gate inputs — before the advance
attempt, so a raw-idea ticket advances off `idea` on the same completion
flow. The change id SHALL come from the planner's verdict line; when the
verdict carries no id, the runner SHALL fall back to the change directory
newly created under the factory's `openspec/changes/` during the step,
attaching only when exactly one candidate exists. When no draft can be
located, the link SHALL stay unset and the advance SHALL be refused as
today.

#### Scenario: Verdict names the change id

- **WHEN** the planner's verdict line carries the drafted change id
- **THEN** the runner attaches that change to the ticket before the
  advance attempt, and the proposal gate passes on the same completion
  flow

#### Scenario: Verdict carries no id

- **WHEN** the verdict has no change id but exactly one change directory
  with a proposal was created under the factory's `openspec/changes/`
  during the step
- **THEN** the runner attaches that change

#### Scenario: No draft can be located

- **WHEN** the verdict names no id and no unambiguous new change directory
  exists
- **THEN** the ticket's link stays unset, the advance is refused, and the
  refusal is recorded on the ticket

### Requirement: The reconcile does not duplicate an in-flight step

While a role's step for a ticket is in flight, the reconcile loop SHALL NOT
re-derive a work trigger for that ticket and role. A step is in flight when
the role has a session for the ticket whose latest step marker is after the
ticket's last save; legacy sessions without a marker fall back to `opened_at`.
Elapsed time alone SHALL NOT make such a session retryable, including after
a runner restart, because its run or outcome persistence may still be active.
An orphaned session without a saved outcome requires operator intervention
after verifying that the run has stopped. Reconcile SHALL also treat a
recently published queued trigger for an unchanged ticket/status as pending
for a bounded queued-trigger TTL, and SHALL skip re-deriving triggers for a
role whose consumer already has a pending backlog at or above a bounded limit.
Reconcile SHALL process only tickets in each project's active-ticket window
(first configured `N` unfinished tickets in work order excluding `done` and
`blocked`).

#### Scenario: A multi-minute step does not accumulate duplicate triggers
- **WHEN** a role's step runs for many reconcile intervals (the completion wait makes minutes normal)
- **THEN** the reconcile publishes no further trigger for that ticket and role until the step's save lands

#### Scenario: An old unsaved session remains unconfirmed
- **WHEN** a role's session has a step marker after the ticket's last save, regardless of its age
- **THEN** the reconcile does not re-derive the work trigger

#### Scenario: Queued trigger is not immediately republished
- **WHEN** reconcile published a trigger for an unchanged ticket and the
  trigger is queued or not yet started
- **THEN** reconcile preserves the pending-queued mark through its TTL and
  suppresses immediate republishing, resetting when the ticket is saved or its
  status changes

#### Scenario: Large role consumer backlog suppresses reconcile publishing
- **WHEN** the role's durable consumer pending count is at or above the
  reconcile pending-backlog limit
- **THEN** reconcile skips re-deriving triggers for tickets in that role

#### Scenario: Reconcile processes the active window
- **WHEN** a project has unfinished tickets beyond the active-window limit, or an earlier blocked ticket and later unfinished tickets
- **THEN** reconcile processes only tickets inside the active window and skips tickets outside it; blocked tickets do not stall later tickets

#### Scenario: Reconcile skips later tickets
- **WHEN** a project has unfinished tickets outside its configured active-ticket window
- **THEN** reconcile leaves those later tickets untouched until an active-window slot frees

### Requirement: Verification results reach the Definition of Done gate

When the verifier completes its step, the runner SHALL attach the suite results the verifier recorded in the change directory (`openspec/changes/<change-id>/test-results.json`, in the ticket's `TestResults` shape) to the ticket before the advance attempt from `verifying` to the next board status. A missing or malformed results file SHALL attach nothing. On every completed or skipped step in the final non-terminal status (`privacy_compliance_engineer`), the runner SHALL refresh these inputs from disk before running the lifecycle finalizer and the Definition of Done gate, so repaired artifacts are picked up on retries and human resumes. The Definition of Done gate at the final transition into `done` SHALL evaluate the refreshed results attached to the ticket.

#### Scenario: Results file present and valid

- **WHEN** the verifier completes with `ok` and the linked change directory holds a valid `test-results.json`
- **THEN** the runner attaches the results before advancing `verifying` → `devops_release_engineer`, and the Definition of Done gate at the final transition into `done` evaluates the recorded passing suites

#### Scenario: Results file missing or malformed

- **WHEN** the verifier completes but the change directory holds no `test-results.json`, or one that does not parse
- **THEN** nothing is attached, and the Definition of Done gate refuses the final transition into `done` with its unmet criteria recorded on the ticket

#### Scenario: Final transition consumes refreshed verifier results

- **WHEN** a ticket reaches the final non-terminal status and attempts the transition into `done`
- **THEN** the Definition of Done gate evaluates the suite results attached by the verifier's earlier step, refreshed from disk when the final status step completed or skipped

#### Scenario: Final-status retry picks up repaired results

- **WHEN** a final-status step retries after a prior refusal and the linked change directory now holds a valid `test-results.json`
- **THEN** the runner refreshes the ticket's attached results before the final gate and the repaired results can satisfy the Definition of Done

### Requirement: The planner's draft links back and delegates

When the planner invoked for an idea completes and the proposal it drafted exists on disk for the ticket's linked change, the system SHALL link the proposal content to the ticket, advance it from `idea` to the next board status (`ux_researcher`), and delegate to that status's governing agent. While no draft exists on disk for the linked change, the proposal gate on leaving `idea` SHALL refuse the advance and the system SHALL NOT re-invoke the planner for the same status entry.

#### Scenario: Draft lands and the ticket advances

- **WHEN** the planner's step completes and a proposal exists on disk for the ticket's linked change
- **THEN** the proposal content links to the ticket, the ticket advances to `ux_researcher`, and the `ux_researcher` agent is invoked for downstream work

#### Scenario: No draft, no re-invocation

- **WHEN** the planner's step completes but no proposal exists on disk for the linked change
- **THEN** the proposal gate refuses the advance, the ticket waits in `idea` with the recorded gate refusal visible, and the planner is not re-invoked for that status entry

### Requirement: Verifier intent proofs reach the Definition of Done gate

When the verifier completes its step for a ticket linked to an OpenSpec change and a project root is available, the runner SHALL verify the change's Lean intent proof against that project's actual artifacts and the recorded `test-results.json`, attach the resulting `IntentProofResult` to the ticket before the advance attempt from `verifying` to the next board status, and clear any stale proof result when the current verification fails or no project root/link exists. On every completed or skipped step in the final non-terminal status (`privacy_compliance_engineer`), the runner SHALL re-verify the intent proof against the ticket's project root before the lifecycle finalizer and the Definition of Done gate, replacing a stale failed result when the proof was repaired and clearing a stale result when no root/link exists or verification fails. The Definition of Done gate at the final transition into `done` SHALL evaluate the refreshed proof result. The verifier's step ask SHALL name the exact project-relative targets — `test-results.json`, `intent-proof.json`, and `proofs/IntentProofs.lean` under `openspec/changes/<change-id>/` — and state that a missing or misplaced file fails verification.

#### Scenario: Verifier prompt names the exact artifact paths

- **WHEN** the verifier task prompt is built for a ticket linked to change `<change-id>`
- **THEN** it names `openspec/changes/<change-id>/test-results.json`, `openspec/changes/<change-id>/intent-proof.json`, and `openspec/changes/<change-id>/proofs/IntentProofs.lean`, and says a missing or misplaced file fails verification

#### Scenario: Verifier completion verifies and attaches the proof

- **WHEN** the verifier completes with `ok` and the linked change holds a valid intent proof manifest, Lean proof module, and passing recorded suites
- **THEN** the runner runs Lean verification against the ticket's project, attaches the verified result before advancing to the next board status, and the ticket reaches `done` when the final transition's Definition of Done criteria are met

#### Scenario: Failed proof verification refuses and escalates

- **WHEN** the verifier completes with `ok` but the linked change's intent proof is missing, malformed, or fails Lean verification
- **THEN** the runner attaches the failed result (or clears a stale one), the Definition of Done gate at the final transition into `done` refuses the advance, the refusal is recorded as a failed final status step, and the failure counts toward the consecutive-failure threshold

#### Scenario: Proof verification follows the ticket's own project

- **WHEN** a stamped ticket runs its verifier step
- **THEN** the intent proof is verified against the ticket's stamped project directory, never another project or the boot-time fallback

#### Scenario: Non-verifier, non-final steps never produce proof gate inputs

- **WHEN** a non-verifier step outside the final non-terminal status completes or fails
- **THEN** the runner does not verify or attach an intent proof result for that step

#### Scenario: Final-status handoff refreshes a repaired proof

- **WHEN** a completed or skipped final-status step runs after the on-disk intent proof artifacts were repaired
- **THEN** the runner re-verifies the proof against the ticket's project root before the lifecycle and gate, replacing the stale failed result with the refreshed result

### Requirement: Role steps require a bootstrapped project

Before a role performs a ticket's step, the orchestrator SHALL consult a work
gate that confirms the ticket's project is bootstrapped (git, initialized
OpenSpec, CodeGraph setup/index, and project `AGENTS.md`). When the gate
refuses, the runner SHALL skip the step: it SHALL NOT open an agent session,
send prompts, or record step events for the refused trigger. The trigger is
consumed; the reconcile loop SHALL re-derive work once the project becomes
ready.

#### Scenario: Bootstrapped project proceeds

- **WHEN** a role runner receives a trigger for a ticket whose project is
  bootstrapped
- **THEN** the gate permits the step and the runner opens the session and
  performs the role step as before

#### Scenario: Refused bootstrap skips agent work

- **WHEN** the work gate reports that the ticket's project bootstrap failed or
  is missing required pieces
- **THEN** the runner logs the refusal, consumes the trigger without opening
  a session or sending prompts, and leaves the ticket unmodified so reconcile
  can retry later

### Requirement: Verifier retries carry the previous failure

When a verifier task prompt is built for a ticket in `verifying` after an
earlier failed attempt, it SHALL include the most recent recorded failure
summary so the agent can correct the missing or invalid artifact. Only
verifier task prompts in `verifying` carry this failure context.

#### Scenario: Retry prompt includes the prior gate refusal

- **WHEN** a verifier step retries after the Definition of Done refused the
  advance (for example because the proof module was missing)
- **THEN** the verifier task prompt includes the previous failure summary
  naming the refused criterion, and the agent can correct the artifact path

#### Scenario: Other roles do not receive verifier failure context

- **WHEN** an implementer, planner, or gatekeeper prompt is built for the
  same ticket
- **THEN** it does not include the verifier retry failure section

### Requirement: Verifier prompt explains project-agnostic Lean verification

Every verifier task prompt SHALL state that Lean intent proof verification is
performed by Unicron's dedicated verifier service for any project regardless
of the project's language or toolchain, that the Lean toolchain and the
embedded `Unicron.Intent` library and generated `UnicronGenerated` module are
supplied by Unicron rather than by the project, and that the agent SHALL NOT
search the project or host toolchain for Lean or its modules and SHALL NOT
attempt to run Lean itself.

#### Scenario: Prompt states Lean verification is supplied by Unicron

- **WHEN** the verifier task prompt is built for any ticket in `verifying`
- **THEN** it states that Unicron's verifier service runs Lean verification
  project-agnostically and supplies the Lean toolchain plus the
  `Unicron.Intent` and `UnicronGenerated` modules, which are not project
  dependencies

#### Scenario: Prompt stops Lean toolchain searching

- **WHEN** the verifier task prompt is built for any ticket in `verifying`
- **THEN** it tells the agent not to search the project or host toolchain for
  `lean`, `lake`, `Unicron.Intent`, or `UnicronGenerated`, and not to run Lean
  itself, leaving Lean execution to Unicron after the agent writes its
  artifacts and reports its verdict

#### Scenario: Other roles do not receive Lean verification guidance

- **WHEN** a planner, implementer, or gatekeeper task prompt is built
- **THEN** it does not include the verifier's project-agnostic Lean
  verification guidance

### Requirement: Role prompts carry token-economical operating rules

Task prompts SHALL include concise operating rules covering: honor exact
versions pinned in the proposal/design instead of researching latest; choose a
single default when requirements already determine the choice rather than
enumerating alternatives; do not re-derive facts already present in the ticket
context; do not probe speculatively for environment tools and after a missing
tool fall back once to a simpler available approach; avoid redundant reading
by relying on the ticket context and change artifacts already in the session,
not opening OpenSpec workflow-guide skills or CLI help unless a required step
is otherwise unclear, preferring `openspec instructions` when CLI guidance is
needed, and bounding long file or shell output; avoid duplicate work by not
re-running the same build/test command within a role unless inputs changed;
use CodeGraph for symbol lookup in non-trivial indexed codebases and read
known paths directly for tiny or new workspaces or when CodeGraph output omits
the source; and prefer `cmp`/`sha256sum`-style byte checks over shell-capture
tricks. The planner task prompt SHALL additionally direct the planner to
record exact pinned versions of direct dependencies, build/test plugins, and
named toolchain commands in `design.md`, or the project-provided exact
version-resolution rule.

#### Scenario: Task prompt includes operating rules

- **WHEN** a role task prompt is built for any role
- **THEN** it includes concise operating rules for pinned versions, prompt
  decisions, environment probes, redundant workflow-document reading,
  duplicate build/test runs, CodeGraph scope, and byte checks

#### Scenario: Planner pins versions for downstream roles

- **WHEN** the planner task prompt is built
- **THEN** it directs the planner to record exact pinned versions of direct
  dependencies, build/test plugins, and named toolchain commands in
  `design.md`, or the project-provided exact version-resolution rule when no
  pin is chosen

#### Scenario: Downstream roles use pinned versions

- **WHEN** the implementer, verifier, or gatekeeper task prompt is built for a
  design that pins versions
- **THEN** it directs the role to use those pinned versions and not re-research
  latest versions unless a pin is missing or incompatible

### Requirement: Role agent definitions restrict unused high-cost capabilities

Installed role agent definitions SHALL configure OpenCode permissions that deny
capabilities the factory roles do not use — image generation, video
generation, browser control, interactive questions, and subagent launch —
while retaining the read, search, edit, shell, skill, web, Code Mode, and MCP
capabilities the roles need. Existing hand-tuned agent definitions SHALL NOT be
overwritten by bootstrap backfill; only freshly installed definitions receive
the updated permissions.

#### Scenario: Fresh role definitions carry restricted permissions

- **WHEN** role agent definitions are installed into a new project
- **THEN** the definitions deny unused media, browser, question, and subagent
  capabilities and keep the tools the role needs

#### Scenario: Existing role definitions remain untouched

- **WHEN** a project already has role agent definitions and bootstrap backfill
  runs without force
- **THEN** existing definitions are preserved unchanged

### Requirement: Verifier prompt guides intent-proof manifest and Lean proof shape

Every verifier task prompt in `verifying` SHALL direct the agent to store only
each claim's bare Lean theorem identifier in `intent-proof.json` (the name
declared inside namespace `UnicronProofs`, without a `UnicronProofs.` prefix
or dotted qualification) and to include `set_option maxRecDepth 100000` in
`proofs/IntentProofs.lean` after the imports and before
`namespace UnicronProofs`, because `by decide` over long statements and
generated evidence can exceed Lean's default recursion depth. The prompt
SHALL state that the manifest `theorem` field and the authored Lean theorem
name must match.

#### Scenario: Verifier prompt specifies bare theorem names

- **WHEN** the verifier task prompt is built for a ticket in `verifying`
- **THEN** it states that the manifest theorem field is a bare Lean identifier
  declared inside namespace `UnicronProofs`, gives a concrete bare example,
  and says not to qualify it with `UnicronProofs.`

#### Scenario: Verifier prompt directs maxRecDepth option

- **WHEN** the verifier task prompt is built for a ticket in `verifying`
- **THEN** it directs the agent to set `set_option maxRecDepth 100000` in
  `proofs/IntentProofs.lean` after the imports and before the namespace and
  explains that `by decide` can otherwise exceed Lean's default recursion
  depth

#### Scenario: Other roles do not receive intent-proof shape guidance

- **WHEN** a planner, implementer, or gatekeeper task prompt is built
- **THEN** it does not include the verifier's bare-theorem or maxRecDepth
  artifact-shape guidance

### Requirement: Role prompts require per-piece bestpractices attestation

When a task prompt includes applied bestpractices guardrails from project
memory, the prompt SHALL direct the agent to attest, in its final assistant
message, each kept piece id with either an applied statement carrying concrete
evidence from the work or a not-applicable statement carrying a reason, using
a machine-readable line format. The runner SHALL parse these attestation
lines, match them against the kept pieces of that step, record each kept
piece's status (applied, not-applicable, or missing) and evidence in the
step's audit record, and flag any kept piece without an attestation. Unknown
piece ids SHALL be ignored with a warning. A missing attestation SHALL be
flagged in the audit record and ticket drill-down, and SHALL NOT by itself
fail a step whose verdict is otherwise valid.

#### Scenario: Prompt requests per-piece attestation

- **WHEN** an implementer task prompt includes project-memory guardrail pieces `vol-01-code#1-1-clarity` and `vol-02-deps#1-scope`
- **THEN** the prompt lists those kept piece ids and shows the required attestation line format with applied and not-applicable variants

#### Scenario: Applied and not-applicable attestations are recorded

- **WHEN** the final assistant message attests one kept piece as applied with evidence and another as not applicable with a reason
- **THEN** the audit record shows the applied piece with its evidence, the not-applicable piece with its reason, and no missing flags for those pieces

#### Scenario: Missing attestation is flagged

- **WHEN** a kept piece has no valid attestation line in the role's final assistant message
- **THEN** the audit record marks that piece missing and the ticket drill-down flags it, while the step's verdict outcome is unchanged

#### Scenario: Unknown piece attestation is ignored

- **WHEN** an attestation line names a piece id that was not kept for the step
- **THEN** the runner logs a warning and does not add it to the step's recorded attestations

#### Scenario: No kept pieces needs no attestation

- **WHEN** a step applies no bestpractices pieces
- **THEN** no attestation lines are required and the audit record displays no missing-attestation flags

### Requirement: Verifier QA adherence is recorded

Every verifier task prompt SHALL require the verifier to state whether the
verified artifacts satisfy the bestpractices guardrails applied in the step,
using a machine-readable QA adherence line in addition to per-piece
attestations. The runner SHALL parse the verifier's QA adherence result and
record it with the verifier step's bestpractices audit record. A missing or
failing QA adherence statement SHALL be flagged in the audit record and
ticket drill-down; non-verifier roles SHALL NOT be asked for this line.

#### Scenario: Verifier prompt requests QA adherence
- **WHEN** a verifier task prompt is built for a ticket in `verifying`
- **THEN** it asks for a machine-readable QA adherence line stating pass or fail with a reason and the per-piece attestations

#### Scenario: Verifier QA result is recorded
- **WHEN** the verifier's final assistant message contains a pass QA adherence line
- **THEN** the verifier step's audit record shows QA adherence as passing

#### Scenario: Missing or failing verifier QA is flagged
- **WHEN** the verifier's final assistant message has no QA adherence line or reports a failing QA adherence
- **THEN** the audit record flags QA adherence as missing or failing and shows it in the ticket drill-down

#### Scenario: Non-verifier roles do not receive QA adherence instructions
- **WHEN** a planner, implementer, or gatekeeper task prompt is built
- **THEN** it does not contain the verifier QA adherence line instruction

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

### Requirement: Task prompts keep a stable static prefix and batch tool use

The task prompt SHALL place role-invariant static blocks (verdict protocol and
operating rules) before dynamic project-memory guardrails, ticket context,
and step asks so shared static text forms a stable prompt prefix. Operating
rules SHALL instruct agents to batch related shell/build/test actions into
fewer tool calls and to avoid leaving verification harnesses or evidence only
in `/tmp` or other ephemeral paths. Tool-free needfulness and memory-selection
turns and role tool-denial rules SHALL remain in force; verification coverage
requirements SHALL NOT be reduced.

#### Scenario: Static prefix precedes dynamic context

- **WHEN** a task prompt is built
- **THEN** the verdict protocol and operating rules appear before the dynamic project-memory guardrails and ticket context

#### Scenario: Tool batching rule present

- **WHEN** a task prompt includes operating rules
- **THEN** the rules direct batching related shell/build/test actions and keeping evidence in repository paths

### Requirement: Project lifecycle finalizer runs before done

The runner SHALL expose a `ProjectLifecycle` port configured in `RunnerOptions`. Before opening a final-status role session, the runner SHALL refresh on-disk test-results and intent-proof inputs and evaluate the non-lifecycle Definition of Done prerequisites; when those prerequisites fail, the runner SHALL record the DoD refusal and a failed step without opening a privacy session. For a completed or skipped step in the final non-terminal status (`privacy_compliance_engineer`) whose Definition of Done inputs other than lifecycle are satisfied, the runner SHALL call the finalizer against the ticket's project root before attempting the transition into `done`, record the returned `LifecycleReport` on the ticket, and record a failed lifecycle report when the port is missing, the project root is missing, or the finalizer errors. A failed lifecycle report SHALL cause the Definition of Done gate to refuse the advance and the refused-DoD path SHALL record the final status step as failed that feeds escalation.

The project lifecycle finalizer SHALL run these steps in order: clean verified ELF core dumps; archive the ticket's linked OpenSpec change under implementation and verify its synced specs; verify project Lean intent proofs; update the project's CodeGraph index; update the project's `AGENTS.md` through an OpenCode `/init` call while preserving and refreshing the managed implemented-changes block; and commit the resulting repository state with the Unicron identity. Lifecycle proof verification SHALL make the ticket's linked change proof mandatory and SHALL record failures of unrelated active or archived project proofs as advisory in the lifecycle report without blocking the ticket. Unrelated proofs SHALL still be discovered and attempted, and unchanged proof inputs SHALL be cached per change with invalidation when manifest, proof, claimed artifacts, or test results change. The lifecycle report SHALL record the baseline commit sha, the change ids whose proofs verified, advisory proof failures, the commit sha, and whether CodeGraph and guidance were updated.

#### Scenario: Successful lifecycle recorded before done

- **WHEN** the final status step completes or skips with all other DoD inputs satisfied and the lifecycle finalizer succeeds
- **THEN** the runner records the completed lifecycle report on the ticket before the gate evaluates done

#### Scenario: Lifecycle failure blocks done

- **WHEN** the lifecycle finalizer returns an error or a failed report
- **THEN** the ticket does not advance to done, the refusal names the lifecycle failure, and the final status step is recorded as failed for escalation

#### Scenario: Non-verifier steps never run lifecycle

- **WHEN** a planner, implementer, or gatekeeper step (or any step in a status other than the final non-terminal status) completes, fails, or skips
- **THEN** the runner does not invoke the project lifecycle finalizer

#### Scenario: Final-status prerequisites fail without opening a privacy session

- **WHEN** a ticket reaches the final status but its test-results or intent proof prerequisites fail
- **THEN** the runner records the Definition of Done refusal and a failed step without opening a privacy_compliance_engineer session or recording a skipped privacy action

#### Scenario: Repaired proof completes on retry

- **WHEN** a refused final-status prerequisite is repaired on disk and a retry trigger arrives
- **THEN** the runner re-verifies the proof, runs lifecycle, and advances the ticket to done through the normal path

#### Scenario: All project Lean proofs run before done

- **WHEN** the lifecycle finalizer runs for a ticket and the project contains intent-proof artifacts for active and archived changes
- **THEN** every discovered change's Lean intent proof is verified against the ticket's project root and the report lists each verified change id plus any advisory failures

#### Scenario: Any project Lean proof failure refuses done

- **WHEN** the ticket's linked change Lean proof fails verification
- **THEN** the lifecycle report fails naming the linked change and reason, and the ticket does not advance to done; unrelated project proof failures are recorded as advisory without blocking this ticket

#### Scenario: Linked project proof is mandatory and unrelated failures are advisory

- **WHEN** the lifecycle finalizer verifies project proofs and an unrelated active or archived proof fails while the ticket's linked change proof verifies
- **THEN** all discovered proofs are attempted, the unrelated failure is recorded as a proof failure on the lifecycle report, and the ticket may still complete

#### Scenario: Linked proof failure refuses done

- **WHEN** the ticket's linked change Lean proof fails verification
- **THEN** the lifecycle report fails naming the linked change and reason, and the ticket does not advance to done

#### Scenario: AGENTS.md is refreshed through OpenCode /init

- **WHEN** the lifecycle finalizer reaches the guidance step
- **THEN** it runs OpenCode `/init` against the ticket's project root, ensures the project `AGENTS.md` exists, and preserves and updates the managed lifecycle block entries

#### Scenario: CodeGraph index is updated before commit

- **WHEN** the lifecycle finalizer runs after archiving and proof verification
- **THEN** it updates the project's CodeGraph index and records the update state in the lifecycle report before committing repository state

#### Scenario: Guidance or CodeGraph update failure refuses done

- **WHEN** OpenCode `/init` fails or the CodeGraph index update fails
- **THEN** the lifecycle report fails with a reason naming the failed step and the ticket does not advance to done

### Requirement: Verification-plan prompts specify the exact JSON shape

The planner and gatekeeper step asks SHALL state the exact
`verification-plan.json` snake_case shape: `unit`, `integration`, and
(when dashboard-facing) `e2e` suites with `command`, `runnable`, string
`evidence`, and repository-relative `test_paths` array, plus a plain-string
`environment` summary. The ask SHALL warn against camelCase aliases such as
`testPaths`/`capabilityEvidence` and against an object `environment`. The ask
SHALL state that browser E2E is optional for non-dashboard tickets and may be
omitted or explicitly marked `runnable: false` with evidence explaining it is
not applicable, while any listed `test_paths` remain repository-relative.

#### Scenario: Planner ask names exact schema
- **WHEN** the planner step ask is built for a ticket linked to change `<change-id>`
- **THEN** it includes the exact verification-plan JSON shape with snake_case keys and string environment

#### Scenario: Gatekeeper ask names exact schema
- **WHEN** the gatekeeper step ask is built for a proposed ticket
- **THEN** it includes the exact verification-plan JSON shape when confirming or correcting the plan

#### Scenario: Prompts explain optional browser E2E
- **WHEN** the planner or gatekeeper step ask is built
- **THEN** it states that optional browser E2E for non-dashboard tickets may be omitted or marked not applicable

### Requirement: Ticket work runs only in the active project

Role runners, work gates, and the reconcile loop SHALL operate only on tickets
belonging to the active factory project. Before a role step opens a session or
sends a prompt, the work gate SHALL refuse a ticket whose stamped project is not
the active binding, and the reconcile loop SHALL skip re-deriving triggers or
attaching drafts for non-active-project tickets. A refused trigger SHALL NOT
open a session, send a prompt, or write files in the other project; when the
ticket's project becomes active again, reconcile SHALL re-derive its work.

#### Scenario: Non-active project trigger is refused
- **WHEN** a work trigger arrives for a ticket whose stamped project is not the active project
- **THEN** the work gate refuses the step and no session opens or prompt is sent

#### Scenario: Reconcile skips other projects' tickets
- **WHEN** the reconcile loop runs while project B is active and project A still has non-terminal tickets
- **THEN** project A's tickets are skipped (no trigger re-derived, no draft attached, no bootstrap work executed as ticket work) and only project B's tickets are considered

#### Scenario: Active project ticket work addresses its own project
- **WHEN** the active project is B and a role step runs for a ticket stamped to B
- **THEN** the session opens at B's folder and drafts, proof/diff checks, and lifecycle operations address B

#### Scenario: Reactivated project resumes its work
- **WHEN** the operator activates project A again
- **THEN** reconcile considers A's non-terminal tickets again and their triggers, sessions, and code work address A

### Requirement: Completed and skipped steps advance to the next board status

On a completed or not-needed-skipped step, the runner SHALL attempt to advance the ticket to the next status in board lifecycle order, invoking the next status's governing agent via a fresh work trigger when the advance succeeds. Gates SHALL remain at their stage boundaries on the expanded chain: the Proposal gate on `idea` → `ux_researcher`, the Definition of Ready gate on `ready` → `implementing`, and the Definition of Done gate on `privacy_compliance_engineer` → `done`. `blocked` and `done` SHALL NOT advance automatically.

#### Scenario: Planner completion advances to the next lifecycle status

- **WHEN** a planner step completes at `idea` with a valid linked proposal
- **THEN** the ticket advances to `ux_researcher` and the `ux_researcher` agent is triggered, rather than advancing directly to `proposed`

#### Scenario: Specialist completion hands off to the next column

- **WHEN** a specialist status agent completes or skips its step (for example at `security_engineer`)
- **THEN** the ticket advances to the next column (`technical_writer`) and that status's governing agent is triggered

#### Scenario: Stage gates keep their boundaries

- **WHEN** a ticket attempts `idea` → `ux_researcher`, `ready` → `implementing`, or `privacy_compliance_engineer` → `done`
- **THEN** the Proposal, Definition of Ready, or Definition of Done gate respectively evaluates the transition

#### Scenario: Blocked and done do not advance

- **WHEN** a ticket is blocked or done
- **THEN** no automatic successor advance or delegation occurs

### Requirement: A refused Definition of Done fails the final status step

When the final non-terminal status's completed or skipped step attempts the transition into `done` and the Definition of Done gate refuses, the runner SHALL record that step as failed with the gate's unmet criteria as the summary. The failure SHALL count toward the consecutive-failure threshold (escalation as for any failed step), and the gate refusal SHALL stay recorded on the ticket. A failed project lifecycle report SHALL follow the same path.

#### Scenario: Refused final transition escalates

- **WHEN** the final status step completes or skips and the Definition of Done gate refuses the transition into `done` (for example missing passing results, an invalid proof, or a failed lifecycle report)
- **THEN** the final status step is recorded as failed with the unmet criteria, the failure counts toward the threshold, and repeated occurrences block the ticket for a human

#### Scenario: Resume after the gate passes

- **WHEN** a human resumes the ticket and the final status step completes with passing Definition of Done inputs
- **THEN** the lifecycle report is recorded, the gate passes, and the ticket reaches `done`

### Requirement: Needfulness decisions are recorded in the step audit

Every status step's bestpractices/audit record SHALL include the role's
needfulness decision and, when skipped, the skip reason, plus project memory
fields (version, path, reused, rebuilt) when guardrails were evaluated; the
ticket detail API and dashboard drill-down SHALL render these so a reviewer
can see why a role did or did not perform work and which memory version
supplied its guardrails. Existing audit records without the fields SHALL
decode as before.

#### Scenario: Skip reason rendered in drill-down

- **WHEN** a status step is skipped because the ticket is not needed for that role
- **THEN** the ticket's audit record exposes the not-needed decision and reason and the drill-down renders it

#### Scenario: Needed decision recorded

- **WHEN** a status step proceeds because the ticket is needed for that role
- **THEN** its audit record exposes the needed decision and its memory fields

#### Scenario: Legacy audit records decode unchanged

- **WHEN** a ticket carries audit records persisted before this change
- **THEN** they decode and render without needfulness or memory fields and
  any legacy `over_budget` omission decodes as an unknown omission rather
  than failing drill-down

### Requirement: Post-verification status roles preserve verified behavior

After `verifying`, the statuses `devops_release_engineer`, `site_reliability_engineer`, `support_engineer`, and `privacy_compliance_engineer` SHALL produce records, specifications, plans, documentation, and evidence artifacts only. Their step asks and installed agent definitions SHALL forbid modifying application implementation, tests, runtime configuration, or verification artifacts after verification. Before applying a completed or skipped outcome for a post-verification status, the runner SHALL compare the ticket project's protected repository files with a pre-step snapshot and SHALL fail the step when protected implementation, test, runtime, configuration, or verification files were added, modified, or deleted, so the step does not advance and the failure counts toward escalation. Changes limited to markdown documentation and the ticket's linked change artifacts under either `openspec/changes/<change-id>/` or its dated archive directory `openspec/changes/archive/YYYY-MM-DD-<change-id>/` — excluding `test-results.json`, `intent-proof.json`, `verification-plan.json`, `proofs/`, `evidence/built_code.rs`, and `evidence/test_code.rs` — SHALL be allowed.

#### Scenario: Post-verification asks restrict deliverables to artifacts

- **WHEN** a task prompt is built for a post-verification status role
- **THEN** its step ask directs records, specifications, plans, documentation, or evidence into the linked change directory or repository docs and forbids modifying application implementation, tests, runtime configuration, or verification artifacts after verification

#### Scenario: Post-verification code change fails the step

- **WHEN** a completed or skipped post-verification step adds, modifies, or deletes a protected implementation, test, runtime, or configuration file
- **THEN** the runner converts the outcome to a failed step naming the changed paths, the ticket does not advance, the failed audit records `post_verification_change`, and the failure counts toward the escalation threshold

#### Scenario: Protected verification artifact change fails the step

- **WHEN** a post-verification step modifies `test-results.json`, `intent-proof.json`, `verification-plan.json`, `proofs/`, `evidence/built_code.rs`, or `evidence/test_code.rs` in the active or archived linked change directory
- **THEN** the runner fails the step without handoff and records the changed artifact paths as failure evidence

#### Scenario: Allowed artifact or documentation change advances

- **WHEN** a post-verification step writes or updates markdown documentation or its linked-change artifact/evidence files, active or archived, other than the protected verification artifacts
- **THEN** the step outcome applies normally and the ticket advances to the next board status

#### Scenario: Pre-verification roles are unaffected by the post-verification guard

- **WHEN** a status role before `verifying` adds or modifies application implementation or test files
- **THEN** the post-verification file guard does not apply to that step

### Requirement: Lifecycle finalization reconciles archived references and project documentation

After archive resolution and before proof verification, CodeGraph refresh,
guidance refresh, and commit, the project lifecycle finalizer SHALL reconcile
change-local archive references and documentation freshness.

The lifecycle SHALL rewrite every repository-relative occurrence of
`openspec/changes/<change-id>/` to the resolved archive path in archived
JSON, Markdown, YAML, and plain-text artifacts and in repository documents,
skipping evidence log files and binary content; the rewrite SHALL be
idempotent. If an archived `verification-plan.json` exists, the lifecycle
SHALL parse it as an object and label it as a planning snapshot by adding
`planning_snapshot: true` and, when an archived `test-results.json` exists,
`final_results_ref` naming that archived test-results path; malformed plan
JSON SHALL fail the lifecycle naming the file. For each synced main capability
spec whose `## Purpose` body still starts with `TBD` or contains
`Update Purpose after archive`, the lifecycle SHALL replace that placeholder
with a deterministic capability purpose. When `openspec/config.yaml` lacks an
active `context:` key, the lifecycle SHALL append a non-empty project context
block naming the project and treating `AGENTS.md` and `README.md` as
authoritative sources. A failure to perform any reconciliation or repair
SHALL fail the lifecycle naming the failing step and the ticket SHALL NOT
advance to done.

#### Scenario: Archived references resolve to archive path

- **WHEN** the lifecycle archives a linked change and archived artifacts or repository docs contain `openspec/changes/<change-id>/...` paths
- **THEN** those paths are rewritten to `openspec/changes/archive/YYYY-MM-DD-<change-id>/...` before guidance refresh and commit

#### Scenario: Evidence logs stay verbatim

- **WHEN** an archived evidence `.log` file contains the old active change path
- **THEN** the lifecycle leaves the log bytes unchanged while rewriting Markdown and JSON references

#### Scenario: Archived verification plan is labelled as planning snapshot

- **WHEN** an archived change contains `verification-plan.json` and `test-results.json`
- **THEN** the archived plan gains `planning_snapshot: true` and `final_results_ref` pointing to the archived `test-results.json`

#### Scenario: Malformed archived verification plan refuses done

- **WHEN** archived `verification-plan.json` is not valid JSON
- **THEN** the lifecycle fails naming the file and the ticket does not advance to done

#### Scenario: Synced spec placeholder purpose is replaced

- **WHEN** a synced main spec has `## Purpose` starting with `TBD` or saying to update purpose after archive
- **THEN** the lifecycle replaces the placeholder with a deterministic purpose for that capability

#### Scenario: Missing config context receives fallback

- **WHEN** `openspec/config.yaml` has no active `context:` key
- **THEN** the lifecycle appends a non-empty context block naming the project

#### Scenario: Lifecycle reconciliation is idempotent

- **WHEN** the lifecycle retries after a partial run where references were already rebased and the plan was already labelled
- **THEN** reconciliation succeeds as a no-op without duplicating paths, labels, or context blocks

### Requirement: Guidance refresh normalizes volatile repository state

During lifecycle guidance refresh after OpenCode `/init`, the lifecycle SHALL
normalize generated `## Repo state` and `## Repository state` sections before
merging the managed lifecycle block. The section body up to the next heading
of equal or higher level or an HTML comment marker SHALL be replaced with a
stable statement that git is authoritative for commit hashes, branch names,
and working-tree status and that volatile git state must not be duplicated.
Other human guidance, CodeGraph markers, and lifecycle entries SHALL be
preserved; normalization SHALL be idempotent.

#### Scenario: Stale /init repository state is replaced

- **WHEN** OpenCode `/init` writes a `## Repo state` section naming an old commit or uncommitted files
- **THEN** the lifecycle replaces that section body with the stable git-authority statement before commit

#### Scenario: Adjacent CodeGraph marker survives normalization

- **WHEN** a `## Repo state` section is immediately followed by a HTML comment marker such as `<!-- CODEGRAPH_START -->`
- **THEN** normalization stops before the marker and preserves it and its section

### Requirement: Specialist records scale to ticket risk and documentation stays fresh

Specialist and post-verification step asks SHALL instruct the agent to scale
its records and evidence to the ticket's actual risk and blast radius, keep
them concise, avoid duplicating other change artifacts, and cite existing
artifacts rather than hardcoding paths that will move on archive. They SHALL
state that when no role-specific obligation or surface applies, the agent
uses the `unicron-verdict: not-needed: <reason>` protocol without modifying
files. The technical-writer step ask SHALL direct links to stable
`openspec/specs/` capability contracts instead of active change-delta paths,
avoid `TBD` placeholders and volatile git metadata in documentation, and keep
`openspec/config.yaml` project context current.

#### Scenario: Specialist asks carry proportionality and skip guidance

- **WHEN** a specialist or post-verification step ask is built
- **THEN** it includes proportionality, non-duplication, stable-reference, and `not-needed` guidance

#### Scenario: Technical writer ask prevents stale documentation links

- **WHEN** the technical-writer step ask is built
- **THEN** it names stable `openspec/specs/` contracts, forbids TBD placeholders and volatile git metadata, and asks for current `openspec/config.yaml` context

### Requirement: Lifecycle repair covers every archived change and main spec

The lifecycle archive-reference reconciliation SHALL rewrite active
`openspec/changes/<change-id>/...` references for every dated archive directory
under `openspec/changes/archive/` to its archive path, not only the change
currently being finalized, in repository Markdown, JSON, YAML, and text
artifacts. It SHALL repair placeholder `## Purpose` bodies in every main
capability `openspec/specs/**/spec.md`, not only capabilities touched by the
current change, replacing `TBD` or `Update Purpose after archive` text with a
deterministic capability purpose. Both passes SHALL be idempotent and SHALL NOT
rewrite evidence logs or binary files.

#### Scenario: Older archived references in README are repaired

- **WHEN** a repository README still links to `openspec/changes/<old-id>/...` for a change already under `openspec/changes/archive/YYYY-MM-DD-<old-id>`
- **THEN** lifecycle reconciliation rewrites that link to the archive path even when the current ticket archived a different change

#### Scenario: Unrelated main spec placeholder purpose is repaired

- **WHEN** an unrelated main capability spec under `openspec/specs/` has `## Purpose` starting with `TBD` or saying to update purpose after archive
- **THEN** lifecycle reconciliation replaces it with the deterministic capability purpose

### Requirement: Host-tool-missing verdict requests host installation

The verdict protocol SHALL recognize `unicron-verdict: host-tool-missing: <tool>`.
Task prompts SHALL direct agents to run host commands through the host bridge
and to report this verdict instead of falling back or marking a failure when a
required host tool is missing.

#### Scenario: Agent reports missing host tool

- **WHEN** a role agent's final assistant message ends with `unicron-verdict: host-tool-missing: zip`
- **THEN** the runner does not advance the ticket or record a generic failed step; it resolves the host tool install request

### Requirement: Host install retries same status or blocks for approval

On a `host-tool-missing` verdict the runner SHALL ask the host tool provisioner
to ensure the tool is installed. When the host installs it without human
intervention or it is already present, the runner SHALL persist a non-failing
host-tool outcome and republish the same status trigger so the role retries.
When approval or sudo credentials are required, the runner SHALL escalate the
ticket to `blocked` with case `host_tool_installation`, prior status preserved,
reason naming the tool and install command, and typed install request on the
block. A provisioner error or absent host tool backend SHALL follow failed-step
handling.

#### Scenario: Automatic host install retries the role

- **WHEN** the host permits non-interactive installation and the missing tool is installed
- **THEN** the ticket stays at the same status, the failure counter is unchanged, and the role trigger is republished

#### Scenario: Approval-gated install blocks the ticket

- **WHEN** the host requires sudo credentials or human approval
- **THEN** the ticket moves to blocked with case `host_tool_installation` and the pending install request displayed in blocked state

### Requirement: Board UI handles host tool installation blocks

Blocked tickets with case `host_tool_installation` SHALL render the pending
install request in the board drill-down with an approve action and optional
sudo password input, and approving SHALL resume the ticket on success or keep
it blocked with an error on failure.

#### Scenario: Blocked host tool card offers approval

- **WHEN** a ticket is blocked on `host_tool_installation`
- **THEN** its drill-down shows the tool, packages, install command, an Approve installation button, and a sudo password field when credentials may be needed

### Requirement: Role steps determine needfulness before any other work

Before any other agent work begins for a ticket, the status-governing agent
SHALL make a quick LLM determination whether the ticket would benefit from
its role — whether working the role's goal to conclusion adds value that
justifies the time and tokens to support the work in the ticket. The runner
SHALL deliver this determination as a tool-free turn before memory
evaluation, selection, model switching, or task work, containing the
ticket's context and the role step ask and asking for only a
`unicron-needfulness:` line: `unicron-needfulness: needed` or
`unicron-needfulness: not-needed: <reason>`. A missing assistant message,
errored or interrupted run, missing marker, or malformed marker SHALL fail
the step with a `needfulness_*` failure stage and deliver no later prompt.

When the agent answers `not-needed`, it SHALL NOT perform role work or modify
files; the runner SHALL record the skipped decision and reason, count no
failure, send no memory, selection, model-switch, or task prompt, and hand
off to the next lifecycle agent through the existing skipped-step advance
when gates allow (unmet Proposal, Definition of Ready, or Definition of Done
gates still refuse crossing and record the refusal). When the agent answers
`needed`, the runner records the needed decision and continues to project
memory guardrail evaluation and the role task. The task prompt SHALL NOT ask
for needfulness again and SHALL retain the normal verdict protocol without a
`not-needed` verdict option.

#### Scenario: Needfulness turn runs before memory and task work

- **WHEN** a status agent step begins after its session opens
- **THEN** the first prompt is a tool-free needfulness determination turn
  with the ticket context and role step ask, before any memory read/rebuild,
  selection turn, selection model switch, or task prompt

#### Scenario: Needed determination proceeds

- **WHEN** the needfulness turn answers `unicron-needfulness: needed`
- **THEN** the step records the needed decision, evaluates the agent's
  project memory guardrails, and proceeds to the role task

#### Scenario: Not-needed determination skips work and hands off

- **WHEN** the needfulness turn answers `unicron-needfulness: not-needed: <reason>`
- **THEN** no memory or task work runs, no files are modified, the skipped
  decision and reason are recorded without a failure, and the next lifecycle
  agent is triggered when the advance is allowed

#### Scenario: Needfulness protocol violation fails the step

- **WHEN** the needfulness turn ends in a run error, has no assistant
  message, lacks the marker line, or carries a malformed marker
- **THEN** the step is recorded as failed naming the needfulness failure and
  no later memory-selection or task prompt is delivered

#### Scenario: Skip crossing a gate is refused

- **WHEN** a not-needed step would cross an unmet gate (for example leaving
  `idea` with no proposal or entering `done` without DoD inputs)
- **THEN** the gate refuses the transition, the refusal is recorded on the
  ticket, and the ticket does not advance

### Requirement: Role steps evaluate and apply per-agent project memory guardrails

After a status agent answers `needed` in its needfulness turn, the runner
SHALL resolve the current bestpractices library and the agent's project
memory guardrails before delivering the task prompt. With no configured or
non-empty library it SHALL skip memory evaluation and record a skip reason.
With a library it SHALL reuse a valid matching project memory file as
specified in `project-memory`, applying its Markdown body as guardrails in the
task prompt with per-piece attestation ids from its metadata; otherwise it
SHALL rebuild the memory for this agent with tool-free role/project-focused
document and piece selection, atomically write the memory file, and apply all
resolved selected pieces with no budget. The task prompt SHALL carry the
guardrails under an explicit project-memory guardrail section before the
ticket context and step ask. Memory read/rebuild/write failures, selection
protocol failures, or selection model-switch failures SHALL fail the step
with a named failure stage and deliver no task prompt. Memory reuse SHALL skip
selection turns and selection model switches; rebuild selection SHALL use the
configured selection model when present and restore the role task model
before the task prompt. The runner SHALL NOT inject the sidecar repository's
root `AGENTS.md` or any fixed baseline sidecar text; guardrail content comes
only from the agent's project memory.

#### Scenario: Needed step reuses valid memory guardrails

- **WHEN** a needed role step finds a valid project memory file matching the
  current bestpractices fingerprint
- **THEN** the task prompt carries the memory's Markdown guardrails and its
  kept piece attestation ids, no selection turns or selection model switches
  run, and the audit marks memory reused

#### Scenario: Needed step rebuilds stale or missing memory first

- **WHEN** a needed role step finds no memory file or one whose fingerprint,
  role, schema, metadata, or body markers do not match
- **THEN** the runner runs role/project-focused document and piece selection,
  writes the rebuilt memory file atomically, and uses its pieces for the task
  prompt guardrails

#### Scenario: Selection model switches around memory rebuild

- **WHEN** a selection model is configured for the role or instance and
  memory rebuild selection runs
- **THEN** the runner switches the session to the selection model before the
  document-selection prompt and restores the role task model before the task
  prompt; a switch or restore failure fails the step and sends no later prompt

#### Scenario: Memory reuse skips selection model switches

- **WHEN** memory is reused without selection turns
- **THEN** no selection model switch or restore call is made and the task
  prompt runs on the role task model

#### Scenario: No library keeps the needfulness-first task path

- **WHEN** no bestpractices library is configured or it is empty
- **THEN** the needfulness turn still runs, memory is skipped with a recorded
  reason, and a needed step proceeds to the task prompt without guardrails

#### Scenario: Project memory write failure delivers no task prompt

- **WHEN** rebuilding memory fails to write the project memory file
- **THEN** the step fails naming `project_memory_write`, no task prompt or
  verdict parsing runs, and the previously valid memory remains intact

#### Scenario: Sidecar root guidance is never injected

- **WHEN** the bestpractices sidecar repository has a root `AGENTS.md` or a
  role-foundations document
- **THEN** the root `AGENTS.md` is not read into any agent prompt or memory
  file, no fixed sidecar baseline is prepended, and only pieces selected into
  the agent's project memory appear as bestpractices guardrails

### Requirement: Role steps record structured project-memory audit

Every role step SHALL record a structured bestpractices audit record on the
ticket, stored in the ticket's existing audit event trail without requiring a
SQL schema migration. The record SHALL include the role, step outcome, the
needfulness decision and reason, task model and effort, selection model and
effort when memory rebuild selection ran, project memory version, path,
reused and rebuilt flags, selected document ids, requested piece ids in
selection order, kept pieces (id, document id, character length), omitted
pieces with an omission reason (`duplicate_subsumed` or `unknown`), total
kept characters, and whether selection was skipped (for example no library
configured, no documents selected, or memory reused). The record SHALL NOT
include any budget field or over-budget omission reason. The record SHALL be
exposed through the ticket detail API and dashboard drill-down so a reviewer
can see what guidance each role actually received and whether project memory
was reused or rebuilt.

#### Scenario: Memory rebuild selection is recorded

- **WHEN** a role step rebuilds its project memory and completes
- **THEN** its audit record names the models, memory version and path, rebuilt
  flag, selected documents, kept piece ids and lengths, omitted duplicate or
  unknown pieces, and total kept characters

#### Scenario: Memory reuse is recorded

- **WHEN** a role step reuses a valid project memory file
- **THEN** its audit record records the memory version, path, reused flag,
  selected documents/pieces from memory metadata, and no selection run

#### Scenario: Omitted pieces and reasons are recorded

- **WHEN** selected pieces are subsumed by an ancestor or unknown
- **THEN** the audit record lists each omitted piece with `duplicate_subsumed`
  or `unknown` while kept pieces remain applied

#### Scenario: No selected documents is recorded

- **WHEN** the agent answers `unicron-documents: none` or no library is configured
- **THEN** the audit record still records the step's models and that selection produced no applied pieces

#### Scenario: Selection failure is recorded

- **WHEN** a memory-selection turn fails a protocol or model-switch rule and the step fails
- **THEN** the ticket audit record records the selection failure stage, the models involved, and any documents or pieces resolved before the failure

### Requirement: Role task prompts carry full ticket context without duplicates

Every role step session SHALL receive the current ticket context (ticket intro,
deduplicated guided intake including any PRD source excerpt, linked OpenSpec
proposal, supplemental docs, and current-state documentation) and the role step
ask once in the tool-free needfulness prompt. Whenever ticket context is
rendered, each distinct artifact SHALL appear once: current-state documentation
that is also listed among supplemental documents, or duplicate supplemental
documents, SHALL be included only once. The follow-up task prompt SHALL NOT
repeat that ticket context or step ask; it SHALL keep the stable static prefix
(verdict protocol and operating rules), guardrails, preflight summary,
failure/retry context, role-specific instructions, and a compact reference to
the earlier ticket context and step. Verifier retry failure context and
role-specific instructions remain after the shared prefix and before the
closing task instruction.

#### Scenario: Task prompt always includes full ticket context

- **WHEN** a role step's prompts are built after memory reuse or rebuild selection
- **THEN** the session's needfulness prompt includes the ticket intro, guided
  intake, proposal, supplemental documentation, and current-state documentation
  once each

#### Scenario: Ticket context is delivered once in the session

- **WHEN** a role step opens a session with its needfulness turn and then the task turn
- **THEN** the needfulness prompt carries the ticket intro, guided intake,
  proposal, supplemental documentation, and current-state documentation once
  each, and the task prompt does not repeat those sections or the step ask

#### Scenario: Current-state documentation is not duplicated

- **WHEN** the linked change's current-state documentation is also present in
  the ticket's supplemental documentation
- **THEN** the rendered ticket context includes that documentation content
  only once

### Requirement: Project role steps serialize per project

Role runners SHALL coordinate project work with a shared/exclusive project step
lock. Artifact-only roles (planner, UX researcher, product designer, and
gatekeeper) SHALL run under a shared project read lock because they write only
their ticket's linked change artifacts; roles that mutate project code, tests,
shared documentation, or verification/lifecycle state SHALL run under an
exclusive project write lock held through the step, its post-step apply,
lifecycle, and commit work. A role runner whose trigger needs a busy lock SHALL
wait in the fair lock queue without acknowledging-and-dropping the trigger,
rechecking the ticket status after acquiring the lock. Project memory/lookup
materialization writes are serialized per project across concurrent artifact
steps. The server SHALL run a bounded, configurable number of workers per role over
each role's durable queue consumer: defaults are planner 3 and every other role
1, overridable with `UNICRON_ROLE_WORKERS` (`role=count` entries; planner hard
maximum 4, other roles hard maximum 8). The legacy `UNICRON_PLANNER_WORKERS`
remains accepted and takes precedence for the planner role. Every worker of a
role shares the same project step locks and per-project memory mutex.

#### Scenario: Concurrent ticket waits instead of mutating a project mid-step

- **WHEN** one ticket's mutating role step or lifecycle executes for a project
  and another role runner receives a trigger for a ticket in that same project
- **THEN** the second trigger waits for its lock turn, does not mutate project
  files concurrently, and does not fail the in-flight step

#### Scenario: Waiting trigger is re-derived after the project is free

- **WHEN** the in-flight project step finishes and releases the project lock
- **THEN** the waiting trigger proceeds normally (the queued trigger opens its
  session, and reconcile re-derivation remains the fallback for dropped work)

#### Scenario: Concurrent artifact steps overlap safely

- **WHEN** two artifact-only role steps run for different tickets in the same
  project
- **THEN** both may run concurrently under shared project locks, while a
  mutating role step waits for the writers to drain before acquiring the
  exclusive lock

#### Scenario: Waiting mutating trigger is not dropped

- **WHEN** a mutating role runner receives a trigger while artifact readers or
  another mutating step hold the project lock
- **THEN** the runner waits for its exclusive lock turn and opens its session
  once acquired instead of dropping the trigger and relying on reconcile to
  recreate it

#### Scenario: Stale trigger after a wait is skipped

- **WHEN** a waiting trigger's ticket moved to another status while the runner
  waited for the project lock
- **THEN** the runner rechecks the ticket, skips the stale trigger, and records
  no step events

#### Scenario: Bounded per-role workers share the artifact lane

- **WHEN** the server starts with `UNICRON_ROLE_WORKERS` naming counts within
  bounds (planner 1..=4, other roles 1..=8), or with the legacy
  `UNICRON_PLANNER_WORKERS` set within 1..=4
- **THEN** it starts the resolved number of runners per role over that role's
  durable consumer sharing one project step lock set, so artifact sessions
  overlap under shared read locks up to the configured pool while mutating
  roles still wait for an exclusive lock

#### Scenario: Role worker bound refused

- **WHEN** `UNICRON_ROLE_WORKERS` is malformed, unknown, duplicated, or names a
  count outside the role's bound, or the legacy `UNICRON_PLANNER_WORKERS` is
  unparsable, zero, or greater than 4
- **THEN** startup refuses with an error naming the violating variable and the
  offending role or value

### Requirement: Archived change inputs resolve past residual active directories

When a change has a unique dated archive and an active directory that lacks the
requested artifact, readers SHALL resolve the archive directory for that
artifact instead of treating the active directory as authoritative. This
applies to test results, verification plans, change artifacts, and Lean intent
proof verification. Resolution SHALL validate that at most one dated archive
matches the change id before returning any active directory result, so an active
artifact cannot bypass archive ambiguity checks; multiple matching archives
still fail closed.

#### Scenario: Residual active release record does not hide archived test results

- **WHEN** an archived change contains `test-results.json` and `verification-plan.json` while `openspec/changes/<change-id>/` exists with only post-archive markdown/evidence files
- **THEN** Definition of Done refresh reads the archived test results and verification plan

#### Scenario: Active artifact does not bypass archive ambiguity

- **WHEN** an active directory carries `test-results.json` or `proposal.md` while more than one dated archive matches the change id
- **THEN** artifact resolution fails closed for the ambiguous archive instead of returning the active artifact

#### Scenario: Multiple dated archives remain ambiguous

- **WHEN** more than one dated archive matches the change id
- **THEN** resolution fails closed as before

### Requirement: Lifecycle synced-spec validation accepts canonical evolution across archived changes

When lifecycle verification of an archived change finds that a canonical
`openspec/specs/<capability>/spec.md` requirement differs from that archived
change's delta, it SHALL accept the requirement when another dated archived
change's delta for the same capability defines that requirement with the current
canonical content. Supersession evidence SHALL include only archived deltas
whose dated directory date is on or after the validated archive's date; a
strictly older archive SHALL NOT explain a mismatch, while same-day ordering
remains uncertain and same-day archives remain eligible evidence. It SHALL
likewise accept a missing requirement when another eligible dated archived delta
explicitly removes or renames it, and a still-present removed or renamed
requirement when another eligible archived delta's definition matches the
canonical content or removes/renames the replacement. A mismatch that no
eligible dated archived delta explains SHALL continue to fail closed as stale,
missing, removed, or renamed, and the ticket SHALL NOT advance to done.

#### Scenario: Later archived change supersedes an earlier archived delta

- **WHEN** an older archived change's delta declares a requirement while a later archived change's delta modifies that same requirement to the current canonical text
- **THEN** lifecycle synced-spec verification for the older archived change passes using the archived delta whose requirement matches canonical

#### Scenario: Strictly older archive cannot mask stale canonical requirement

- **WHEN** the validated archived change modifies a requirement to newer canonical text while a strictly older archived delta defines the old text and the canonical spec still contains that old text
- **THEN** lifecycle synced-spec verification fails as stale canonical requirement because strictly older archives are excluded from supersession evidence

#### Scenario: Unexplained canonical mismatch fails closed

- **WHEN** a canonical requirement differs from the archived delta and no dated archived delta for that capability matches the canonical text
- **THEN** lifecycle synced-spec verification fails as stale canonical requirement and the ticket does not advance to done

#### Scenario: Superseded requirement removal is accepted

- **WHEN** an archived delta requires a requirement that another dated archived delta explicitly removes or renames
- **THEN** lifecycle synced-spec verification accepts the requirement's absence from the canonical spec

### Requirement: Reconcile trigger re-derivation uses bounded exponential backoff

The reconcile loop SHALL track per-ticket and per-status re-derivation timing
and SHALL republish a ticket's status trigger only when that ticket is due.
After publishing a reconcile trigger, the next attempt SHALL back off
exponentially from a 15-second base to a 6-hour cap, with deterministic
jitter derived from ticket identity so a large backlog spreads across time. A
change to the ticket's status or `updated_at` SHALL reset its schedule so a
newly saved ticket or new status is eligible immediately. While a step is in
flight, reconcile SHALL continue to skip re-derivation. The default reconcile
cadence SHALL be 5 seconds unless overridden by `UNICRON_RECONCILE_MS`.

#### Scenario: Repeated reconcile ticks do not republish an unchanged ticket

- **WHEN** reconcile runs repeatedly with an unchanged non-terminal ticket and
  no in-flight session after a trigger was already published
- **THEN** only the due publish happens; subsequent ticks skip until the
  backoff deadline, and a ticket save or status change makes it eligible again

#### Scenario: A large backlog does not flood the broker

- **WHEN** hundreds of queued tickets await work across many reconcile ticks
- **THEN** each ticket's republish interval grows exponentially to the cap, so
  the queue is not repopulated every tick

### Requirement: Planner prompts reuse shared project preflight and PRD excerpt

Planner prompts SHALL include a bounded project-level environment preflight
summary when one has been cached from an earlier planner preflight, and SHALL
instruct the planner to copy or adapt that summary into the ticket's change
preflight using only targeted probes when inputs changed. After a planner
completion attaches a change preflight, the runner SHALL cache it at
`.unicron/environment-preflight.json` for subsequent planner prompts. Planner
prompts for PRD-created tickets SHALL include the bounded source excerpt stored
in intake. Planner operating rules SHALL direct agents to avoid scanning
sibling changes for style and avoid dumping the full PRD manifest or source.

#### Scenario: Second planner reuses the shared preflight

- **WHEN** a planner completed a change preflight for a project and a later
  planner step starts for another idea ticket in that project
- **THEN** the later planner prompt contains the shared preflight summary and
  direct targeted revalidation guidance instead of broad probing

#### Scenario: PRD essence is available without manifest reads

- **WHEN** a ticket promoted from a verified PRD discovery reaches the planner
- **THEN** its prompt contains the exact intent statement and bounded source
  excerpt from intake, and the step ask does not rely on reading the whole
  discovery manifest or source document

### Requirement: Change preflight takes precedence over the project cache in planner prompts

A planner task prompt SHALL include the linked change's canonical environment
preflight summary when one is present, taking precedence over the shared
project cache. The cached project preflight summary SHALL remain the fallback
when the linked change has no preflight yet. Prompt text SHALL identify whether
the summary came from the change or the shared project cache, and SHALL direct
the planner to copy or adapt the summary into the change preflight using only
targeted probes for missing or stale entries. Valid change preflights SHALL
continue to refresh the shared project cache.

#### Scenario: Existing change preflight wins over stale cache

- **WHEN** a planner step runs for a ticket whose linked change has a valid environment-preflight.json while the project cache records stale unavailable tools
- **THEN** the planner prompt uses the linked change preflight summary and does not replace it with the stale cache

#### Scenario: New change reuses project cache

- **WHEN** a planner step runs for a ticket whose linked change has no preflight yet and the project cache has a valid cached preflight
- **THEN** the prompt includes the cached project preflight summary as fallback guidance

### Requirement: Planner and gatekeeper prompts state the canonical preflight shape

The planner and gatekeeper step asks SHALL state the canonical
`environment-preflight.json` shape with `schema`, plain-string `environment`,
a `tools` array of entries carrying `name`, `available`, `path`, `version`,
`probe_command`, `exit_code`, and bounded output, and `missing_required`.
Prompts SHALL direct host-only tools to be probed through
`unicron host-exec <tool> ...` and recorded as host-bridge evidence, and SHALL
warn against unsupported probe wrappers or renamed tool-list keys.

#### Scenario: Planner prompt contains canonical preflight shape

- **WHEN** a planner task prompt is built for an idea ticket
- **THEN** the step ask contains the canonical preflight JSON field names and host-bridge probe guidance

#### Scenario: Gatekeeper remediation prompt contains canonical preflight shape

- **WHEN** a gatekeeper remediation prompt is built for a refused ready ticket
- **THEN** the prompt includes the refusal criteria, the canonical preflight shape, and instructions to repair verification-plan.json or environment-preflight.json within the recorded environment

### Requirement: Gatekeeper failed verdict at Proposed is a review refusal

When a gatekeeper step in the `proposed` status ends with
`unicron-verdict: failed: <summary>`, the runner SHALL treat it as a review
refusal rather than an ordinary failed step: it SHALL record the failed agent
action for audit, record a refused Proposal gate result whose unmet criterion
names the review summary, emit the gate-failed event, and leave the ticket in
`proposed`, without incrementing the consecutive-failure counter or invoking
the repeated-failure block. A gatekeeper retry prompt SHALL include the latest
Proposed review refusal summary. A `contradictory-requirements` verdict SHALL
still escalate immediately to blocked.

#### Scenario: Repeated Proposed review refusals do not block by failure loop

- **WHEN** a proposed ticket receives gatekeeper `failed:` verdicts more times than the configured failure threshold
- **THEN** the ticket remains proposed with recorded review refusals and zero added consecutive failures, not blocked as a repeatedly-failing loop

#### Scenario: Retry prompt carries review refusal

- **WHEN** a gatekeeper step is retried at Proposed after a review refusal
- **THEN** its task prompt includes the latest review refusal summary so it can correct the proposal or verification plan

#### Scenario: Contradictory requirements still blocks immediately

- **WHEN** a proposed ticket receives a gatekeeper `contradictory-requirements:` verdict
- **THEN** the ticket escalates immediately to blocked with the contradictory-requirements case

### Requirement: Verification progression requires a successful implementation checkpoint

The runner SHALL invoke the project lifecycle checkpoint port after a
completed pre-verification implementation role step and before applying or
delegating the outcome that advances toward verification. A checkpoint error
SHALL convert the step outcome into a failed outcome with the checkpoint error
as failure context, so the failure escalation rules bound retries and the
ticket does not advance with uncommitted implementation work.

#### Scenario: Checkpoint runs after implementer completes

- **WHEN** an implementer step completes before verification
- **THEN** the lifecycle checkpoint port is called once for the ticket's project root before the next status trigger is published

#### Scenario: Checkpoint failure becomes a failed step

- **WHEN** the checkpoint port returns an error for a completed implementation step
- **THEN** the step outcome is failed, the ticket records the checkpoint failure, and the step does not advance toward verification

### Requirement: Typed 404 transcript and session closure is handled gracefully

When OpenCode returns a typed HTTP 404 for a session's transcript or session
close, the system SHALL treat the remote session as already gone rather than a
retryable snapshot failure. Session finalization SHALL close the persisted
session record on a typed 404 snapshot failure even without a prior
`snapshot_saved` marker, while preserving any durable transcript rows already
stored. Non-404 snapshot failures SHALL retain the existing retryable
open-session behavior.

#### Scenario: Typed 404 snapshot closes session cleanly

- **WHEN** terminal ticket finalization snapshots a session whose remote OpenCode transcript returns HTTP 404
- **THEN** the session record is recorded closed and no warning leaves it open for repeated retries

#### Scenario: Transient snapshot failure still retries

- **WHEN** the transcript fetch fails with a non-404 error or cannot replace durable rows with empty output
- **THEN** the session stays open, the failure warning is logged, and a later finalization retries the snapshot

### Requirement: Tickets execute in strict project work order

Only the earliest unfinished ticket in a project's persisted work order SHALL
be eligible for agent work. `done` SHALL be the only finished status; a
`blocked` earliest ticket SHALL count as unfinished and pause every later
ticket until a human resolves it. The system SHALL enforce this both when
publishing status triggers and at work admission: the server work gate SHALL
hold the project binding lock, refuse any non-earliest ticket with
`out_of_order`, and refuse a duplicate step with `step_in_flight` when an open,
not-closing session for the ticket has a step marker after the ticket's last
save. In ticket-scoped mode the duplicate check SHALL be ticket-wide across
roles; in role-scoped mode it SHALL remain restricted to the ticket's eligible
status roles. Runner delegation and retry trigger publications SHALL remain
subject to the admission gate. Manual session opening on a ticket SHALL also
refuse out-of-order tickets and SHALL reuse the ticket's open shared session in
ticket-scoped mode unless an explicit fresh session is requested. After a human
resumes a blocked earliest ticket, its resumed status trigger SHALL publish
only if it remains the earliest unfinished ticket.

#### Scenario: Later ticket trigger is refused at admission
- **WHEN** a role runner receives a trigger for a ticket that is not earliest unfinished in its project
- **THEN** the work gate refuses with `out_of_order`, no session opens, and the trigger is consumed without modifying the ticket

#### Scenario: Duplicate trigger for the earliest ticket cannot start a second step
- **WHEN** an open session for the ticket has a step marker after the ticket's last save
- **THEN** the work gate refuses the duplicate with `step_in_flight` and no second session opens

#### Scenario: Runner delegation stays ordered
- **WHEN** the earliest ticket advances to its next role status and the runner publishes the next trigger directly to the queue
- **THEN** the admission gate still verifies the ticket is earliest before opening the next session

#### Scenario: Blocked earliest ticket pauses the queue
- **WHEN** the earliest unfinished ticket is `blocked`
- **THEN** no later ticket is triggered, admitted, or reconciled until the human resumes the blocked ticket

#### Scenario: Manual session for a later ticket refused
- **WHEN** an operator requests a session for a ticket that is not earliest unfinished in its project
- **THEN** the request is refused with `out_of_order` and no session opens

#### Scenario: Manual session reuses the shared session
- **WHEN** an operator requests a session for a ticket that already has an open shared session in ticket-scoped mode
- **THEN** the existing session is reused (switching agent/model when needed) unless a fresh session is explicitly requested

#### Scenario: Resumed earliest ticket resumes work
- **WHEN** a human resumes the blocked earliest ticket
- **THEN** its prior status trigger is published and the work order continues from that ticket

### Requirement: Reconcile automatically promotes verified PRD discoveries

At the end of each reconcile pass, the server SHALL attempt controlled automatic
promotion of verified PRD discovery candidates as specified by
`prd-discovery`, without requiring operator selection, and SHALL leave the
active project ticket and queue state bounded by the configured batch and
backlog admission limits.

#### Scenario: Reconcile pass triggers automatic promotion
- **WHEN** a reconcile pass finds a verified discovery with unpromoted candidates and admission capacity available
- **THEN** it promotes the next evaluated batch and only the earliest resulting ticket is triggered

### Requirement: Role sessions are reused per ticket and role

The runner SHALL reuse the latest open OpenCode session for the ticket across
retries and status transitions when ticket-scoped mode is active (the
default), switching the session's agent and model to the role's agent
definition and configured task model before the needfulness prompt when they
differ. A reused session SHALL be claimed with a per-step activity marker used
for ticket-wide in-flight checks. When no reusable session exists, or the
session is closed, closing, in a different known project directory, or missing
remotely, the runner SHALL open a fresh session. Agent/model switch failures
SHALL fail the step with a named stage, except a typed remote-gone session
which closes the ledger row and opens one fresh session. When role-scoped mode
is configured via `UNICRON_SESSION_SCOPE=role`, the previous `(ticket_id,
role)` reuse behavior and model-match rule apply. Each role step SHALL snapshot
the session transcript, and terminal `done` or `blocked` finalization SHALL
close and snapshot each reused session once.

#### Scenario: Retry reuses the open ticket session

- **WHEN** a role step fails and is retried for the same ticket while its shared session remains open
- **THEN** the runner reuses that session id and updates its step marker instead of creating a new session

#### Scenario: Advancing to a new role switches the shared session

- **WHEN** the ticket advances to a new status role and reuses the open ticket session
- **THEN** the runner switches the session agent and configured model before the needfulness prompt and records the switch and current role/model in the ledger

#### Scenario: Closed or remote-gone session opens fresh

- **WHEN** the latest session for the ticket is closed, closing, in a different known directory, missing remotely, or an agent/model switch reports the session gone
- **THEN** the runner closes any stale ledger row and opens a fresh OpenCode session for the ticket

#### Scenario: Switch failures fail the step

- **WHEN** an agent or model switch on a reused session fails for a reason other than the session being gone
- **THEN** the step fails with the named switch stage and no fresh session opens

#### Scenario: Reused session finalizes once

- **WHEN** a ticket reaches done or blocked after reusing a shared session across multiple steps
- **THEN** finalization snapshots and closes that session once and retains all step evidence in the durable transcript

#### Scenario: Role-scoped fallback preserves previous reuse

- **WHEN** `UNICRON_SESSION_SCOPE=role` is configured
- **THEN** sessions are reused only for the same ticket and role with matching model, and mismatches open a fresh session

### Requirement: Verifier-reported failures return to the implementer for rework

When a verifier step in `verifying` ends with an explicit agent-reported
`unicron-verdict: failed:` outcome and the recorded failure does not yet
trigger the consecutive-failure escalation (the failure-loop threshold has not
been exceeded), the runner SHALL return the ticket from `verifying` to
`implementing`, record the status change, and delegate a fresh `implementing`
trigger to the implementer role. The implementer prompt SHALL carry the latest
recorded verification failure summary as previous-attempt context. The failure
SHALL remain recorded and counted toward the
consecutive-failure threshold, so repeated failed verification cycles still
escalate the ticket to `blocked` with the repeatedly-failing-loop case once
the threshold is exceeded. Runtime/protocol failures without an explicit
agent-reported failed verdict, failing-test verdicts, and contradictory-
requirement verdicts SHALL keep their existing escalation or retry paths.

#### Scenario: Verifier failed verdict routes back to implementing

- **WHEN** a verifier step in `verifying` reports an explicit `unicron-verdict: failed:` within the consecutive-failure threshold
- **THEN** the ticket moves from `verifying` to `implementing`, a status-change event is recorded, and a fresh implementing trigger is delegated to the implementer role

#### Scenario: Implementer receives the verification failure context

- **WHEN** the implementer runs after a verifier-reported failure returned the ticket to `implementing`
- **THEN** the implementer task prompt includes the latest verification failure summary as previous-attempt failure context

#### Scenario: Repeated failed verification cycles still block

- **WHEN** verifier-reported failures return the ticket to `implementing` repeatedly and the consecutive-failure count exceeds the configured threshold
- **THEN** the ticket moves to `blocked` with the repeatedly-failing-loop escalation and no further rework trigger is delegated

#### Scenario: Verifier retry path remains for non-verdict failures

- **WHEN** a verifier step fails because of a runtime, protocol, or session failure without an explicit agent-reported failed verdict
- **THEN** the ticket stays in `verifying` and follows the existing verifier retry path
