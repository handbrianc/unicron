## ADDED Requirements

### Requirement: Verification results reach the Definition of Done gate

When the verifier completes its step, the runner SHALL attach the suite
results the verifier recorded in the change directory
(`openspec/changes/<change-id>/test-results.json`, in the ticket's
`TestResults` shape) to the ticket before the advance attempt, so the
Definition of Done gate evaluates recorded results on the same completion
flow that records the verdict. A missing or malformed results file SHALL
attach nothing — the advance is then refused as today and the refusal is
recorded on the ticket.

#### Scenario: Results file present and valid

- **WHEN** the verifier completes with `ok` and the linked change directory
  holds a valid `test-results.json`
- **THEN** the runner attaches the results before the advance attempt, and
  the ticket reaches `done` when the gate's required suites are recorded and
  passing

#### Scenario: Results file missing or malformed

- **WHEN** the verifier completes but the change directory holds no
  `test-results.json`, or one that does not parse
- **THEN** nothing is attached, the advance to `done` is refused, and the
  refusal with its unmet criteria is recorded on the ticket

### Requirement: A refused Definition of Done after a verifier's ok fails the step

When the verifier reports `ok` but the Definition of Done gate refuses the
advance to `done`, the runner SHALL record the step as failed with the
gate's unmet criteria as the summary. The failure SHALL count toward the
consecutive-failure threshold (escalation as for any failed step), and the
gate refusal SHALL stay recorded on the ticket.

#### Scenario: ok without passing results escalates

- **WHEN** the verifier's step completes with `ok` and the DoD gate refuses
  the advance (for example the results file is missing)
- **THEN** the step is recorded as failed with the gate's unmet criteria, the
  failure counts toward the threshold, and repeated occurrences block the
  ticket for a human

#### Scenario: Resume after the gate passes

- **WHEN** a human resumes the ticket and the verifier's new step records
  passing results
- **THEN** the results are attached, the DoD gate passes, and the ticket
  reaches `done`
