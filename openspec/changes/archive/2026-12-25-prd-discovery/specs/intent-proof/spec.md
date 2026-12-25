## MODIFIED Requirements

### Requirement: Lean kernel checks each claim without forbidden axioms

Intent proof verification SHALL compile the shared `Unicron.Intent` Lean
library, generated evidence and claim definitions, authored proof module, and
generated checker in a dedicated verifier container with no network access, a
read-only project mount, and bounded resources. Authored Lean SHALL run as an
unprivileged UID. Trusted checker inputs SHALL be root-owned and not writable
by authored Lean code. Verification SHALL accept success only when the trusted
checker invocation reports success. A missing or unavailable verifier service
or Lean toolchain SHALL fail closed with a named reason. The entire
verification SHALL have a finite deadline; expiry SHALL terminate and reap the
subprocess and fail verification.

The verifier socket protocol SHALL also accept `prd_discovery` requests
carrying a project root and discovery id, verify the discovery manifest
against the actual stored source documents using the embedded
`Unicron.PrdDiscovery` library and generated checker under the same isolation
and axiom rules, and return a `PrdDiscoveryProofResult`. Requests without a
`kind` (or with the existing intent-proof kind) SHALL preserve the existing
change intent-proof behavior. A `prd_discovery` request SHALL be confined to
the verifier's allowed project roots and SHALL fail closed on any request
shape or path violation.

For every claim the checker SHALL verify that the authored theorem proves
that the generated claim's literal id, outcome id, and statement match the
manifest, that it has the claimed proposition over the generated evidence,
and that no theorem in the proof depends on an axiom outside the Lean
standard axioms (`propext`, `Quot.sound`, `Classical.choice`).

#### Scenario: Valid Lean proof accepted
- **WHEN** each authored theorem proves its generated claim over the
  generated evidence and depends only on allowed axioms
- **THEN** the checker exits successfully, reports the verified change, and
  the verification result lists every verified claim with its theorem,
  artifacts, digests, and required suites

#### Scenario: Unproven or `sorry` proof rejected
- **WHEN** an authored proof uses `sorry`, introduces an unproved axiom, or
  fails to prove the claimed proposition
- **THEN** the Lean checker rejects the proof, verification fails closed, and
  the result names the failure

#### Scenario: Claim id or statement mismatch rejected
- **WHEN** a claim id, outcome id, statement, or theorem name in the manifest
  does not match what the Lean proof/checker proves
- **THEN** the checker rejects the proof and verification fails closed

#### Scenario: Lean unavailable
- **WHEN** the configured Lean binary cannot be started, the verifier
  service is unavailable, or the proof check fails to compile
- **THEN** verification fails closed with a named reason and the Definition
  of Done cannot pass

#### Scenario: Authored proof cannot modify trusted checker inputs
- **WHEN** authored Lean attempts to overwrite the generated checker or
  evidence module
- **THEN** the write is denied and authored output cannot cause verification
  to succeed

#### Scenario: Lean exceeds verification deadline
- **WHEN** a Lean subprocess does not complete within the verification
  deadline
- **THEN** the subprocess is terminated and reaped, verification fails with
  a timeout reason, and subsequent verifier work can proceed

#### Scenario: Verifier dispatches PRD discovery proof requests
- **WHEN** the verifier worker receives a `prd_discovery` request for an
  allowed project root and a stored discovery
- **THEN** it verifies the discovery with the embedded PRD proof library and
  returns the deterministic proof result, while existing intent-proof requests
  continue to verify as before
