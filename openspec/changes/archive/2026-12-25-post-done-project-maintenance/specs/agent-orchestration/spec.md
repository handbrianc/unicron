# Spec Delta

## MODIFIED Requirements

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

The project lifecycle finalizer SHALL run these steps in order: clean verified
ELF core dumps; archive the ticket's linked OpenSpec change under
implementation and verify its synced specs; run every Lean intent proof in the
project; update the project's CodeGraph index; update the project's `AGENTS.md`
through an OpenCode `/init` call while preserving and refreshing the managed
implemented-changes block; and commit the resulting repository state with the
Unicron identity. Running every project Lean proof SHALL cover active changes
and dated archived changes that carry intent-proof artifacts, SHALL run all
discovered proofs before reporting failure, and SHALL fail the lifecycle with a
reason naming each failed change when any proof fails. The CodeGraph update
SHALL sync the existing index or initialize one when absent, and SHALL fail the
lifecycle when the update cannot complete. The OpenCode `/init` call SHALL run
against the ticket's project root and SHALL fail the lifecycle when the call
cannot complete or leaves `AGENTS.md` missing. The lifecycle report SHALL
record the change ids whose proofs verified and whether CodeGraph and guidance
were updated.

#### Scenario: Successful lifecycle recorded before done
- **WHEN** the verifier completes with all other DoD inputs satisfied and the lifecycle finalizer succeeds
- **THEN** the runner records the completed lifecycle report on the ticket before the gate evaluates done

#### Scenario: Lifecycle failure blocks done
- **WHEN** the lifecycle finalizer returns an error or a failed report
- **THEN** the ticket does not advance to done, the refusal names the lifecycle failure, and the verifier step is recorded as failed for escalation

#### Scenario: Non-verifier steps never run lifecycle
- **WHEN** a planner, implementer, or gatekeeper step completes or fails
- **THEN** the runner does not invoke the project lifecycle finalizer

#### Scenario: All project Lean proofs run before done
- **WHEN** the lifecycle finalizer runs for a ticket and the project contains intent-proof artifacts for active and archived changes
- **THEN** every discovered change's Lean intent proof is verified against the ticket's project root and the report lists each verified change id

#### Scenario: Any project Lean proof failure refuses done
- **WHEN** one or more discovered project Lean proofs fail verification
- **THEN** all discovered proofs are still attempted, the lifecycle report fails naming each failed change and reason, and the ticket does not advance to done

#### Scenario: AGENTS.md is refreshed through OpenCode /init
- **WHEN** the lifecycle finalizer reaches the guidance step
- **THEN** it runs OpenCode `/init` against the ticket's project root, ensures the project `AGENTS.md` exists, and preserves and updates the managed lifecycle block entries

#### Scenario: CodeGraph index is updated before commit
- **WHEN** the lifecycle finalizer runs after archiving and proof verification
- **THEN** it updates the project's CodeGraph index and records the update state in the lifecycle report before committing repository state

#### Scenario: Guidance or CodeGraph update failure refuses done
- **WHEN** OpenCode `/init` fails or the CodeGraph index update fails
- **THEN** the lifecycle report fails with a reason naming the failed step and the ticket does not advance to done
