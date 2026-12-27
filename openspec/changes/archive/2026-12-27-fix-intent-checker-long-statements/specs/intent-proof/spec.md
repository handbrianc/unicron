# intent-proof Delta

## MODIFIED Requirements

### Requirement: Lean kernel checks each claim without forbidden axioms

Intent proof verification SHALL compile the shared `Unicron.Intent` Lean
library, generated evidence and claim definitions, authored proof module, and
generated checker in a dedicated verifier service with no network access, a
read-only project mount, and bounded resources. Authored Lean SHALL run as an
unprivileged UID. Trusted checker inputs SHALL be root-owned and not writable
by authored Lean code. The generated checker SHALL be compiled by Lean and
SHALL report each checked theorem's axiom dependencies via `#print axioms`;
the trusted verifier SHALL validate those reports, reject missing, duplicate,
malformed, or unrecognized reports, reject any axiom outside the Lean
standard axioms (`propext`, `Quot.sound`, `Classical.choice`), parse reports
whose axiom list wraps across formatter continuation lines, and emit success
only after the reports pass. A missing or unavailable verifier service or
Lean toolchain SHALL fail closed with a named reason. The entire verification
SHALL have a finite deadline; expiry SHALL terminate and reap the subprocess
and fail verification.

Authored proof modules SHALL be compiled in Lean module mode and imported
privately by the trusted checker module, and axiom reporting SHALL run in a
separate trusted module whose import search path excludes the authored proof
module so authored macros, syntax extensions, or notation cannot override or
forge `#print axioms` output. Authored proof sources that declare macros,
syntax extensions, meta commands, or module/prelude headers SHALL be rejected
before Lean compilation.

The verifier's PRD discovery checker SHALL use the same module-isolated axiom
reporting boundary and report parsing.

The verifier's Lean runtime SHALL be pruned to the minimal Init module closure
required by the embedded Lean libraries and checker (full Lean/Std libraries
and `.ilean` files are not required; only the minimal closure `.ir`/`.ir.sig`
files needed to compile the embedded libraries are retained), and authored
proofs SHALL not depend on importing the full `Lean` meta library for
verification to succeed.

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
standard axioms (`propext`, `Quot.sound`, `Classical.choice`). The generated
checker SHALL prove those literal metadata bindings by definitional equality
(`rfl`) rather than recursive `decide` evaluation, so claim metadata of any
length cannot fail because of Lean's default recursion-depth limit, while
mismatched literals still fail closed.

#### Scenario: Valid Lean proof accepted
- **WHEN** each authored theorem proves its generated claim over the
  generated evidence and depends only on allowed axioms
- **THEN** the checker exits successfully, reports the verified change, and
  the verification result lists every verified claim with its theorem,
  artifacts, digests, and required suites

#### Scenario: Long claim statement verifies without recursion failure
- **WHEN** a valid manifest contains a long claim statement that exceeds
  Lean's default `decide` recursion budget
- **THEN** the generated checker closes the literal metadata bindings by
  definitional equality, the authored proof and axiom reports verify, and
  verification succeeds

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

#### Scenario: Authored macro override cannot forge axiom reports
- **WHEN** an authored proof declares a `macro_rules` override for
  `#print axioms` alongside an unproved (`sorry`) theorem
- **THEN** verification fails closed before acceptance, the authored proof is
  rejected by the source guard, and no forged axiom report or success marker
  is accepted

#### Scenario: Wrapped axiom report remains valid
- **WHEN** Lean's formatter wraps a valid axiom list across continuation
  lines
- **THEN** the trusted validator parses the complete wrapped list and accepts
  the proof only if every listed axiom is allowed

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

#### Scenario: Pruned Lean runtime verifies project-agnostic proofs
- **WHEN** a valid proof is verified using the image's pruned Lean runtime
- **THEN** the minimal Init closure (including its retained closure `.ir`
  files) compiles the embedded libraries, generated evidence, authored
  `by decide` proof, and checker, and the verifier emits success only after
  validating the reported allowed axioms
