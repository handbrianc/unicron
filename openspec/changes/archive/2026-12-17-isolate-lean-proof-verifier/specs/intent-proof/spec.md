## MODIFIED Requirements

### Requirement: Lean kernel checks each claim without forbidden axioms

intent proof verification SHALL compile the shared `Unicron.Intent` Lean
library, generated evidence and claim definitions, authored proof module, and
generated checker in a dedicated verifier container with no network access,
a read-only project mount, bounded resources, and authored Lean running as
an unprivileged UID. Trusted checker inputs SHALL be root-owned and not
writable by authored Lean code. Verification SHALL accept success only
when the trusted checker invocation reports success. A missing or
unavailable verifier service or Lean toolchain SHALL fail closed with a named reason.
The entire verification SHALL have a finite deadline; expiry SHALL terminate
and reap the subprocess and fail verification.

For every claim the checker SHALL verify that the generated claim's outcome
id and statement match the manifest, that the authored theorem has the
claimed proposition over the generated evidence, and that no theorem in the
proof depends on an axiom outside the Lean standard axioms (`propext`,
`Quot.sound`, `Classical.choice`).

#### Scenario: Authored proof cannot modify trusted checker inputs

- **WHEN** authored Lean attempts to overwrite the generated checker or
  evidence module
- **THEN** the write is denied and authored output cannot cause verification
  to succeed

#### Scenario: Sandbox unavailable

- **WHEN** the verifier service or its privilege boundary is unavailable
- **THEN** verification fails closed with a named reason and the Definition
  of Done cannot pass

#### Scenario: Lean exceeds verification deadline

- **WHEN** a Lean subprocess does not complete within the verification
  deadline
- **THEN** the subprocess is terminated and reaped, verification fails with
  a timeout reason, and subsequent verifier work can proceed
