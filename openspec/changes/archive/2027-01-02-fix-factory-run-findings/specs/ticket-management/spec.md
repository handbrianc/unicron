# ticket-management delta

## MODIFIED Requirements

### Requirement: Done requires completed project lifecycle hygiene

A ticket SHALL NOT reach done until its linked OpenSpec change has completed
the project lifecycle: the change is archived under implementation and its
specs synced under the project's `openspec/` tree, the ticket's linked change
Lean intent proof verifies, the project's CodeGraph index is updated, the
project's `AGENTS.md` is refreshed through OpenCode `/init` with its
implemented-changes block updated for the change, stray verified ELF core
dumps and temporary debris under the project root are removed without touching
proof/result artifacts, and the resulting repository state is committed with
git. The lifecycle SHALL attempt and record unrelated active/archived proof
verification results as advisory failures without blocking this ticket when its
linked change proof verifies. The lifecycle report SHALL record the baseline
commit sha and committed head sha. The lifecycle outcome SHALL be recorded on
the ticket as a gate input; a failed lifecycle step SHALL refuse the `done`
advance naming the failure and count as a failed verifier step through the
normal escalation path.

#### Scenario: Completed lifecycle lets done proceed
- **WHEN** every other Definition of Done criterion is met and the project lifecycle archived the change, verified the linked Lean proof, updated CodeGraph, refreshed guidance through OpenCode `/init`, cleaned stray artifacts, and committed the repository
- **THEN** the lifecycle report is recorded on the ticket and the ticket advances to done

#### Scenario: Archive or commit failure refuses done
- **WHEN** the project lifecycle cannot archive the OpenSpec change, verify the linked project Lean proof, update CodeGraph, refresh guidance through OpenCode `/init`, clean debris, or commit the repository
- **THEN** the Definition of Done refuses the advance with the lifecycle failure and the verifier step is recorded as failed for escalation

#### Scenario: Lifecycle is idempotent on retry
- **WHEN** a verifier step retries after a partially completed lifecycle
- **THEN** already archived changes, existing guidance entries, unchanged proof verifications, absent debris, and nothing-to-commit states are handled as successful no-ops rather than errors

#### Scenario: Archived project proofs must verify
- **WHEN** the ticket's linked change proof fails verification, or an unrelated project proof fails while the linked proof passes
- **THEN** a linked failure fails the lifecycle and blocks done naming the change; an unrelated failure is recorded on the lifecycle report without blocking this ticket

#### Scenario: Unrelated project proof failures are advisory
- **WHEN** an unrelated archived project proof fails while the ticket's linked change proof verifies
- **THEN** the failure is recorded on the lifecycle report as advisory and the ticket may still complete

#### Scenario: Manual done advance requires the same lifecycle
- **WHEN** a human advances a verifying ticket toward done
- **THEN** the Definition of Done gate still requires a completed lifecycle report covering archive, proofs, CodeGraph, `/init` guidance, cleanup, and commit

### Requirement: Definition of Done gates completion

The Definition of Done gate SHALL require passing recorded suites, a verified
evidence-binding Lean intent proof, and a completed project lifecycle report.
Before opening a final-status role session, the runner SHALL refresh on-disk
test-results and proof inputs and evaluate the non-lifecycle DoD prerequisites;
when they fail, the refusal and failed-step record SHALL be produced without
opening a privacy_compliance_engineer session. The final `privacy_compliance_engineer`
step SHALL be independently marked needed/skipped by its needfulness decision;
only a refused Definition of Done after the step fails the step.

#### Scenario: Failing tests block completion

- **WHEN** recorded unit or integration tests fail or required suites are missing
- **THEN** the Definition of Done gate refuses the advance to done

#### Scenario: Missing or failing intent proof blocks completion

- **WHEN** the linked change's intent proof is missing or fails verification
- **THEN** the Definition of Done gate refuses the advance to done and names the proof failure

#### Scenario: Final-status prerequisite failure opens no privacy session

- **WHEN** a ticket enters the final status with failing test-results or intent proof
- **THEN** the runner records the refusal and failed step without opening a privacy role session

#### Scenario: Done completes the OpenSpec change

- **WHEN** all Definition of Done criteria and the project lifecycle are satisfied
- **THEN** the ticket advances to done and its linked change is archived and committed

#### Scenario: Truncated transcript does not complete a step

- **WHEN** a role step's transcript snapshot is truncated or cannot be captured
- **THEN** the step does not complete successfully and the ticket does not advance

## ADDED Requirements

### Requirement: Tickets record changed-file and diff provenance

A ticket's lifecycle/checkpoint evidence SHALL record the repository baseline
commit sha before ticket changes and the committed head sha, and the ticket
detail API SHALL expose changed files and per-file line diffs for that ticket's
linked change. Paths SHALL be confined to the project repository, internal
directories excluded, and output bounded for file count, size, binary files,
and line count. Legacy completed tickets without stored baselines SHALL derive
their baseline from the first commit matching their linked change id.

#### Scenario: Completed ticket exposes baseline-to-head changed files

- **WHEN** a user opens a completed ticket whose change was checkpointed and committed
- **THEN** the ticket changes API lists files changed between the recorded baseline and head with status and addition/deletion counts

#### Scenario: Active ticket exposes uncommitted changes

- **WHEN** a ticket has a linked change with working-tree or untracked files before its first checkpoint
- **THEN** the changes API includes those files relative to the project baseline

#### Scenario: Diff endpoint returns bounded line-numbered hunks

- **WHEN** a user requests a file diff for a changed text file
- **THEN** the response contains line-numbered added/deleted/context lines suitable for side-by-side rendering, and binary or oversized files are marked rather than returning unbounded data

#### Scenario: Unsafe paths and internal directories are refused

- **WHEN** a requested diff path is absolute, traverses outside the project, is not in the ticket diff, or targets `.git`/`.unicron`
- **THEN** the server refuses without reading outside the project root

#### Scenario: Legacy ticket derives baseline from change commits

- **WHEN** a completed legacy ticket lacks a stored baseline sha but has checkpoint/complete commits naming its linked change id
- **THEN** the changes API derives the baseline from the first matching commit's parent
