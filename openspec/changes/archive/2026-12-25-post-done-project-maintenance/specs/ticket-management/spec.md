# Spec Delta

## MODIFIED Requirements

### Requirement: Done requires completed project lifecycle hygiene

A ticket SHALL NOT reach done until its linked OpenSpec change has completed
the project lifecycle: the change is archived under implementation and its
specs synced under the project's `openspec/` tree, every Lean intent proof in
the project verifies, the project's CodeGraph index is updated, the project's
`AGENTS.md` is refreshed through OpenCode `/init` with its implemented-changes
block updated for the change, stray verified ELF core dumps and temporary
debris under the project root are removed without touching proof/result
artifacts, and the resulting repository state is committed with git. The
lifecycle outcome SHALL be recorded on the ticket as a gate input; a failed
lifecycle step SHALL refuse the `done` advance naming the failure and count as
a failed verifier step through the normal escalation path.

#### Scenario: Completed lifecycle lets done proceed
- **WHEN** every other Definition of Done criterion is met and the project lifecycle archived the change, verified every project Lean proof, updated CodeGraph, refreshed guidance through OpenCode `/init`, cleaned stray artifacts, and committed the repository
- **THEN** the lifecycle report is recorded on the ticket and the ticket advances to done

#### Scenario: Archive or commit failure refuses done
- **WHEN** the project lifecycle cannot archive the OpenSpec change, verify every project Lean proof, update CodeGraph, refresh guidance through OpenCode `/init`, clean debris, or commit the repository
- **THEN** the Definition of Done refuses the advance with the lifecycle failure and the verifier step is recorded as failed for escalation

#### Scenario: Lifecycle is idempotent on retry
- **WHEN** a verifier step retries after a partially completed lifecycle
- **THEN** already archived changes, existing guidance entries, unchanged proof verifications, absent debris, and nothing-to-commit states are handled as successful no-ops rather than errors

#### Scenario: Archived project proofs must verify
- **WHEN** an archived OpenSpec change in the ticket's project carries intent-proof artifacts and its proof fails verification
- **THEN** the lifecycle fails, names the failing change, and the ticket does not advance to done

#### Scenario: Manual done advance requires the same lifecycle
- **WHEN** a human advances a verifying ticket toward done
- **THEN** the Definition of Done gate still requires a completed lifecycle report covering archive, proofs, CodeGraph, `/init` guidance, cleanup, and commit
