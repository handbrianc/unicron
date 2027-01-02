# intent-proof Specification

## Purpose
Deterministically validate an OpenSpec change proposal's stated outcomes
against the change's actual built code, test code, and recorded test results
using generated evidence and machine-checked Lean proofs.

## Requirements

### Requirement: Every verified change carries structured intent proof artifacts

A change's linked OpenSpec change directory SHALL carry a machine-readable
claims manifest at `openspec/changes/<change-id>/intent-proof.json` and a Lean
proof module at `openspec/changes/<change-id>/proofs/IntentProofs.lean`.
The manifest SHALL declare the change id and a non-empty list of claims; each
claim SHALL carry a unique claim id, a non-empty outcome id and statement, a
valid bare Lean theorem identifier (the theorem name declared inside namespace
`UnicronProofs`, without a namespace prefix or dotted qualification; only
ASCII letters, digits, underscores, or apostrophes, starting with a letter or
underscore), at least one `proposal` artifact, at least one `built_code`
artifact, at least one `test_code` artifact, and at least one required passing
suite. Multiple claims MAY share the same `outcome_id` when they prove distinct
aspects of that outcome and have unique claim ids and theorem names. Claim ids,
theorem names, and normalized safe claim ids SHALL remain unique within a
manifest. Artifact paths SHALL be relative paths inside the project and SHALL
NOT escape it. When a claim's theorem field is not a valid bare Lean identifier,
verification SHALL fail closed with a reason that names the expected bare
identifier form and the namespace convention.

#### Scenario: Valid manifest and proof artifacts

- **WHEN** the change directory carries a well-formed `intent-proof.json`
  whose claims name existing proposal, built-code, and test-code files and
  whose `proofs/IntentProofs.lean` defines the theorem for each claim
- **THEN** the manifest passes structural validation and the change is
  eligible for Lean intent proof verification

#### Scenario: Multiple claims share one outcome id

- **WHEN** two claims prove different aspects of the same `outcome_id` and
  have distinct claim ids, theorem names, statements, artifacts, and required
  suites
- **THEN** structural validation accepts the manifest and Lean verification
  checks each claim independently

#### Scenario: Missing or malformed manifest

- **WHEN** the change directory has no `intent-proof.json`, or the file does
  not parse, or a claim omits a required field or artifact kind
- **THEN** intent proof verification fails closed with a named reason and the
  Definition of Done cannot pass

#### Scenario: Unsafe or missing artifact path

- **WHEN** a claim names a path that is absolute, traverses outside the
  project, or does not exist in the project
- **THEN** intent proof verification fails closed without hashing outside
  the project or producing a passing proof

#### Scenario: Change id mismatch

- **WHEN** the manifest's declared change id differs from the change
  directory id being verified
- **THEN** intent proof verification fails closed and no proof is accepted

#### Scenario: Namespace-qualified theorem name is rejected with guidance

- **WHEN** a claim's `theorem` field is namespace-qualified or otherwise not
  a bare Lean identifier (for example `UnicronProofs.claim_HW_1`)
- **THEN** verification fails closed and the reason states that the theorem
  field must be a bare identifier declared inside namespace `UnicronProofs`,
  not a namespace-qualified name

### Requirement: Evidence deterministically binds actual code digests and test results

For each declared claim, verification SHALL generate Lean evidence from the
ticket's project files rather than trusting a precomputed evidence file: it
SHALL compute the SHA-256 digest of each declared artifact, read the
verifier's recorded `test-results.json` suite outcomes, and encode those
actual digests and suite results into a generated Lean module together with
the manifest's claims. The same inputs SHALL produce the same evidentiary
content.

#### Scenario: Evidence captures actual artifact digests and suites

- **WHEN** verification runs for a valid manifest over existing project files
  and recorded test results
- **THEN** the generated evidence module contains the SHA-256 digest of each
  declared proposal, built-code, and test-code artifact and the recorded
  suite pass/fail outcomes

#### Scenario: Missing test results

- **WHEN** the change directory has no valid `test-results.json` when intent
  proof verification runs
- **THEN** verification fails closed with a named reason and the Definition
  of Done cannot pass

#### Scenario: Artifact content changes

- **WHEN** a declared built-code or test-code file changes after a previous
  verification
- **THEN** the next verification computes the new digest and the proof is
  checked against the new evidence, so the recorded digest reflects the
  actual bytes verified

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

### Requirement: Verified intent proof is a persisted gate input and visible result

The runner SHALL verify the linked change's intent proof on verifier
completion using the ticket's project root and SHALL attach the resulting
`IntentProofResult` to the ticket before the advance attempt; stale proof
results SHALL be cleared when verification fails or no result is produced.
The Definition of Done gate SHALL require a verified intent proof result in
addition to the required passing suites, and the ticket drill-down SHALL
expose the result's verified status, claims, theorem names, referenced
artifacts with digests, required suites, or failure reason.

#### Scenario: Verified proof clears the Definition of Done with passing suites

- **WHEN** the verifier completes with `ok`, the recorded suites pass, and
  the linked change's Lean intent proof verifies against the ticket's project
- **THEN** the proof result attaches before the advance attempt and the
  ticket reaches `done`

#### Scenario: Failed or missing proof refuses the Definition of Done

- **WHEN** the verifier completes with `ok` but the intent proof is missing,
  malformed, or fails Lean verification
- **THEN** the Definition of Done refuses the advance with a named unmet
  criterion, the refused DoD is recorded as a failed step after the verifier
  `ok`, and repeated refusals escalate through the failure threshold

#### Scenario: Non-verifier steps never attach proof results

- **WHEN** a planner, implementer, or gatekeeper step completes or fails
- **THEN** the runner does not attach or refresh the ticket's intent proof
  result from files that role did not produce

#### Scenario: Proof result visible in the drill-down

- **WHEN** a user opens the drill-down of a ticket with an intent proof
  result
- **THEN** the dashboard shows whether verification passed, the verified
  claims and their artifact digests, or the failure reason when it did not
  verify

### Requirement: Lean verification is project-agnostic

Intent proof verification SHALL run for any project root accepted by the
dedicated verifier service regardless of the project's language, build
tooling, or absence of Lean. The verifier service SHALL provide its own Lean
toolchain and the embedded `Unicron.Intent` library plus generated
`UnicronGenerated` module from Unicron rather than requiring the project to
install Lean or carry Unicron Lean files.

#### Scenario: Project without Lean toolchain verifies

- **WHEN** intent proof verification runs against a project whose files do
  not include Lean or any Unicron Lean modules
- **THEN** the verifier service uses its own Lean toolchain and embedded
  `Unicron.Intent` library to compile the authored proof and generated checker
  against that project's actual artifacts

#### Scenario: Same verification works for any project root

- **WHEN** valid intent proof artifacts exist under a ticket's project root,
  whatever the project's stack
- **THEN** verification runs against that project root without project-specific
  Lean configuration

### Requirement: Verifier socket is owned by the app runtime user

The intent proof verifier SHALL keep its root start and read-only project
mount for isolated Lean execution, and SHALL make its private Unix socket
accessible to the non-root app runtime user. On startup the verifier SHALL
create the socket parent directory as root-owned mode `0711`, bind the socket
with mode `0600`, and chown the socket file to the UID/GID named by
`UNICRON_LEAN_VERIFIER_SOCKET_UID` and `UNICRON_LEAN_VERIFIER_SOCKET_GID`
(defaulting to `1000:1000`). The Compose deployment SHALL pass the same
configured runtime UID/GID to both verifier services and the app service.

#### Scenario: App can reach the verifier socket as non-root

- **WHEN** the app and Lean verifier containers share the socket volume and
  both are configured with the host runtime UID/GID
- **THEN** the socket file is owned by that UID/GID with mode `0600`, the app
  can connect to it, and the verifier's root process can still manage and
  rebind the socket across restarts

#### Scenario: Verifier keeps root isolation and read-only project access

- **WHEN** the Lean verifier verifies an intent proof
- **THEN** the verifier still starts as root, its project mount remains
  read-only, authored Lean still runs as the isolated unprivileged UID, and
  the verifier does not create or modify files in the project mount

### Requirement: Proof suites honor recorded execution status

Generated intent-proof evidence SHALL mark a suite as passing only when its
recorded `test-results.json` suite satisfies the Definition of Done suite
criterion: an `executed` suite that passed, or a justified `inapplicable` suite
with recorded residual risk. Suites recorded as `not_run`, `manual`, or without
a valid status SHALL be encoded as not passing, so a claim requiring that suite
fails Lean verification even when a legacy boolean-style placeholder was
present.

#### Scenario: Not-run suite does not satisfy a proof claim
- **WHEN** a claim requires the unit suite and `test-results.json` records unit as `not_run`
- **THEN** generated evidence marks the unit suite not passing and Lean verification refuses the claim

#### Scenario: Executed passing suite satisfies a proof claim
- **WHEN** a claim requires the integration suite and `test-results.json` records an executed passing integration suite with evidence
- **THEN** generated evidence marks the integration suite passing and the claim can verify when its artifacts and proof hold

#### Scenario: Inapplicable suite counts only when honestly justified
- **WHEN** a non-E2E required suite is recorded as `inapplicable` with justification and residual risk
- **THEN** the proof evidence counts that suite as satisfying the claim; without justification or residual risk the gate refuses the result before proof completion

### Requirement: Archived proof verification resolves the archive carrying the manifest

Intent proof verification SHALL resolve a change's proof artifacts from the
active directory when it carries proof artifacts and the matching archive does
not, otherwise from the unique dated archive when it carries the manifest. When
both the active directory and a dated archive for the same change carry proof
artifacts — either `intent-proof.json` or `proofs/IntentProofs.lean` —
verification SHALL fail closed naming the duplicate proof locations, including
when the active directory carries only `proofs/IntentProofs.lean` without the
manifest. A residual active directory containing only non-proof files SHALL NOT
cause verification to fail with a missing manifest while the archived proof is
intact. Ambiguous duplicate proof artifacts remain fail-closed.

#### Scenario: Archived proof verifies despite residual active directory

- **WHEN** `openspec/changes/<change-id>/` exists with only post-archive markdown or evidence files, while `openspec/changes/archive/YYYY-MM-DD-<change-id>/` contains `intent-proof.json` and `proofs/IntentProofs.lean`
- **THEN** proof verification resolves the archive directory, reads the archived manifest and proof, and verifies against the project artifacts

#### Scenario: Split active and archived proof artifacts fail closed

- **WHEN** a residual active directory carries `proofs/IntentProofs.lean` without a manifest while the dated archive carries `intent-proof.json` and `proofs/IntentProofs.lean`
- **THEN** proof verification rejects the duplicate proof-bearing active and archived locations and does not silently select the archived proof

#### Scenario: Ambiguous archive fails closed

- **WHEN** multiple dated archives carry intent-proof artifacts for the same change id
- **THEN** proof discovery and verification fail closed naming the ambiguity
