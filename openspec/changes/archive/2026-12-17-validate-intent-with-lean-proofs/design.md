# Design

## Context

See proposal.md — Why. Code facts (observed on branch
`change/validate-intent-with-lean-proofs` from `a2f8f42`):

- The Definition of Done gate (`check_definition_of_done`,
  `crates/core/src/gate.rs`) requires recorded passing unit + integration
  suites — e2e additionally when `dashboard_facing` — from
  `ticket.test_results`.
- The verifier writes `openspec/changes/<change-id>/test-results.json`; the
  runner's `apply_step_outcome` (crates/orchestrator/src/runner.rs, verifier
  role block) attaches it before `machine::advance`, and a refused DoD after
  a verifier `ok` is already converted into a failed step + escalation
  outcome (record-test-results D3/D6).
- `Ticket` (`crates/core/src/ticket.rs`) persists `test_results` as a JSONB
  column; the ticket repository uses sqlx compile-time queries with a
  committed `.sqlx/` cache, and migrations live in
  `crates/core/migrations/` (latest `0004_project_binding.sql`).
- A Lean 4.37.0 toolchain has been validated locally against this design:
  compiled `Unicron.Intent`, generated evidence/claims, authored proof, and
  generated checker modules; `by decide` proves `Claim.holds` when the
  claim has a `Decidable` instance; `collectAxioms` detects `sorryAx` and
  custom axioms; claim-id mismatch fails; Lean string escapes support
  `\uXXXX`, `\xNN`, and raw UTF-8.
- The Docker runtime stage (`Dockerfile`) is `debian:trixie-slim` and does
  not yet ship Lean; the e2e Compose stack shares the factory directory
  between the stub OpenCode and the app's runner.

## Goals / Non-Goals

**Goals:**

- Deterministically prove that a proposal's formalized outcomes hold for the
  actual built code, test code, and recorded test results of a change.
- Make the proof a first-class, persisted Definition of Done gate input with
  a visible result in the ticket drill-down.
- Fail closed on missing/malformed artifacts, missing Lean, proof errors,
  forbidden axioms, and mismatched claim metadata.
- Keep the shipped full-flow path (stub + Compose + E2E) working with real
  Lean verification in the runtime image.

**Non-Goals:**

- No natural-language theorem prover: the manifest is the explicit,
  structured formalization of proposal outcomes; agents/verifiers author the
  claims and Lean proof theorems.
- No new server/API/CLI mutation surface for recording proof results (same
  trust pattern as `test-results.json`: the verifier writes artifacts, the
  runner verifies and attaches).
- No Lean proof of the Rust or OpenCode implementation itself; the Lean
  kernel checks claims over generated evidence that binds digests and suite
  results, not source semantics via a parser.
- No migration of existing `test_results` rows into proof results.

## Decisions

### D1 — Change-level artifact layout and manifest schema

A change carries:

- `openspec/changes/<change-id>/intent-proof.json` — claims manifest;
- `openspec/changes/<change-id>/proofs/IntentProofs.lean` — authored Lean
  proof module in namespace `UnicronProofs`;
- the existing `test-results.json`.

Manifest schema (serde `deny_unknown_fields` is not required; required
fields are validated):

```json
{
  "change_id": "demo-change",
  "claims": [
    {
      "id": "demo-outcome",
      "outcome_id": "outcome-1",
      "statement": "The built implementation and test code realize outcome 1.",
      "theorem": "demo_outcome",
      "artifacts": [
        { "path": "openspec/changes/demo-change/proposal.md", "kind": "proposal" },
        { "path": "openspec/changes/demo-change/evidence/built_code.rs", "kind": "built_code" },
        { "path": "openspec/changes/demo-change/evidence/test_code.rs", "kind": "test_code" }
      ],
      "required_suites": ["unit", "integration"]
    }
  ]
}
```

Claim id, outcome id, statement, and theorem name are non-empty; `id`,
`outcome_id`, and `theorem` are unique within the manifest; theorem names
match `[A-Za-z_][A-Za-z0-9_']*`. Claim ids are mapped to Lean identifiers by
the deterministic `safe_claim_id` transform: every character outside ASCII
alphanumeric/`_` becomes `_`, and a leading digit is prefixed with `c_`.
Artifact kinds are `proposal`, `built_code`, `test_code`; every claim
declares at least one of each. Required suites are non-empty and drawn from
`unit`, `integration`, `e2e`. Artifact paths are normalized relative paths
(no root, no `..`, no path escaping the project).

### D2 — Deterministic evidence generation

`crates/core/src/intent_proof.rs` owns the manifest types, validation,
evidence generation, and Lean execution. `verify_intent_proof(project_root,
change_id, lean_bin)`:

1. Rejects invalid change ids, missing/malformed manifest, manifest
   `change_id` mismatch, schema violations, unsafe paths, missing artifacts,
   and missing/malformed `test-results.json` with a failed
   `IntentProofResult` naming the reason.
2. Computes SHA-256 over each declared artifact's actual bytes (relative to
   `project_root`) using `sha2` + `hex`.
3. Builds a unique binding per `(path, kind)` in first-declared order; for a
   repeated `(path, kind)` it hashes once and reuses the digest.
4. Includes the proposal document's digest (`proposalSha256`) computed from
   `openspec/changes/<change-id>/proposal.md` and all recorded suite
   outcomes (`unit`, `integration`, `e2e`, with their summary and passed
   flag).
5. Creates a temporary work directory, writes inline Lean sources:
   - `Unicron/Intent.lean` — canonical library embedded in the binary via
     `include_str!` from `crates/core/lean/Unicron/Intent.lean`;
   - `UnicronGenerated.lean` — `namespace UnicronGenerated`, `evidence`,
     and one `claim_<safe>` definition per manifest claim whose proposition
     conjoins `hasBinding path kind sha256` for every declared artifact and
     `hasPassingSuite` for every required suite;
   - a copy of the change's `proofs/IntentProofs.lean`;
   - `UnicronCheck.lean` — generated checker (D3).
6. Runs `lean` steps in the temp directory with `LEAN_PATH` set to include
   that directory: compile `Unicron.Intent`, `UnicronGenerated`, the proof
   module (`.olean` outputs), then elaborate `UnicronCheck.lean` without
   needing to recompile imports. Command is the configured `lean_bin`
   (`RunnerOptions.lean_bin`, server resolves `UNICRON_LEAN_BIN` defaulting
   to `lean`; core takes the binary as a parameter and reads no
   environment).
7. Parses the checker's success marker
   (`UNICRON_PROOF_VERIFIED <change_id>`) and returns a verified result
   with the claim metadata and computed bindings; any non-zero exit or
   missing marker returns a failed result carrying captured stderr/stdout
   (truncated) and the verification reason. Temp directory is removed on
   all paths.

Lean string literals are emitted with a helper escaping `\`, `"`, `\n`,
`\r`, `\t`, and control characters as `\uXXXX`; other UTF-8 is emitted
directly.

### D3 — Lean library, generated claims, and checker contract

`crates/core/lean/Unicron/Intent.lean` defines:

- `ArtifactKind` (`proposal`, `builtCode`, `testCode`);
- `Binding { path, kind, sha256 }`;
- `SuiteResult { name, passed, summary }`;
- `Evidence { changeId, proposalSha256, bindings, suites }` with
  `hasBinding e path kind sha256` and `hasPassingSuite e name` (both Bool);
- `Claim { outcomeId, statement, proposition : Evidence → Bool }` with
  `Claim.holds c e : Prop := c.proposition e = true` and a `Decidable`
  instance so proofs close with `by decide`.

`proofs/IntentProofs.lean` imports `Unicron.Intent` and
`UnicronGenerated`, opens `Unicron.Intent`, and in `namespace UnicronProofs`
defines, for each claim's `theorem`, a theorem that conjoins the claim's
outcome id and statement metadata with its holds proposition:

```lean
theorem <theorem> :
  (UnicronGenerated.claim_<safe>).outcomeId = "<outcome-id>" ∧
  (UnicronGenerated.claim_<safe>).statement = "<statement>" ∧
  (UnicronGenerated.claim_<safe>).holds UnicronGenerated.evidence := by decide
```

The proof source independently restates the expected metadata, so a manifest
outcome-id or statement that disagrees with what the proof asserts fails
decidability/type checking; a changed claim id or theorem name breaks the
generated `claim_<safe>`/theorem reference.

`UnicronCheck.lean` imports `Unicron.Intent`, `UnicronGenerated`,
`IntentProofs`, `Lean`, and `Lean.Elab.Command`. In `namespace UnicronCheck`
it generates, per claim, theorems asserting by `decide` that the generated
claim's `outcomeId` and `statement` equal the manifest strings, plus
`claim_<safe>_holds` with the metadata-conjoined proposition over
`UnicronGenerated.evidence := UnicronProofs.<theorem>`. Because the check
theorem's type is built from the manifest literals while the authored
theorem's type comes from the proof source, a mismatch between the two fails
Lean elaboration. A final `run_cmd`
uses `collectAxioms` on every generated check theorem and `claim_<safe>_holds`;
it throws if any axiom is outside `[propext, Quot.sound, Classical.choice]`
(which catches `sorryAx` and custom `axiom`s), then logs
`UNICRON_PROOF_VERIFIED <change_id>`. Type-checking the `_holds` theorem
against the authored theorem enforces the theorem contract; the id/statement
theorems enforce claim metadata; missing theorem names or wrong types fail
Lean compilation.

### D4 — Core result model and error semantics

`IntentProofResult` (serde-equivalent in core; wire mirror in server DTO):

```rust
pub struct IntentProofResult {
    pub verified: bool,
    pub change_id: String,
    pub claims: Vec<VerifiedClaim>,
    pub proposal_sha256: Option<String>,
    pub error: Option<String>,
    pub lean_version: Option<String>,
    pub output: Option<String>,
}
pub struct VerifiedClaim {
    pub id: String,
    pub outcome_id: String,
    pub statement: String,
    pub theorem: String,
    pub artifacts: Vec<ProofArtifactBinding>,
    pub required_suites: Vec<String>,
}
pub struct ProofArtifactBinding {
    pub path: String,
    pub kind: String, // "proposal" | "built_code" | "test_code"
    pub sha256: String,
}
```

`lean_version` comes from `lean --version` (best effort, only on successful
start); `output` carries a concise tail of checker output when useful.
Failed verification always sets `verified: false` and a non-empty `error`.
`claims` is populated for parsed manifests even when later verification
fails so the drill-down can show what was claimed and why it failed.

### D5 — Persist the proof result on the ticket

Add `Ticket.intent_proof: Option<IntentProofResult>` with
`#[serde(default)]`, `Ticket::attach_intent_proof` and clearing semantics
matching `test_results`. Add migration
`crates/core/migrations/0005_ticket_intent_proof.sql`:

```sql
ALTER TABLE tickets ADD COLUMN intent_proof JSONB NULL;
```

Update `crates/core/src/pg/ticket_repo.rs` insert/update/select/row
mapping/reassemble plus the committed `.sqlx/` query cache (via
`cargo sqlx prepare` against the running Postgres). Gate refusal without
attached result is backward-compatible before any proof exists.

### D6 — Definition of Done criterion

`check_definition_of_done` keeps its existing suite criteria and adds:

- missing `intent_proof`: unmet `"the Lean intent proof is verified"`;
- present but `!verified`: unmet `"the Lean intent proof verifies"` plus the
  failure reason when recorded (e.g. `"the Lean intent proof verifies (…)"`);
- present and verified: criterion met.

The gate remains a pure function over ticket state; no filesystem or Lean
call inside the gate.

### D7 — Runner integration and prompt

`RunnerOptions` gains `lean_bin: PathBuf` (default `lean`) plus a
`#[doc(hidden)]` test hook `proof_verifier: Option<fn(&Path, &str, &Path) ->
IntentProofResult>` so in-memory runner unit tests can exercise the
attach/gate/refusal flow without requiring Lean on the host, while dedicated
core/orchestrator tests with real Lean are gated on toolchain availability.
`RoleRunner` stores the options or needed fields. In `apply_step_outcome`'s
verifier block, alongside the existing `test-results.json` attach:

- when role is verifier, link exists, and `root_for(ticket)` is `Some(root)`:
  call `verify_intent_proof(&root, &link.change_id, &lean_bin)` (or test
  hook) and `ticket.attach_intent_proof(result)`; if verification cannot run,
  attach a failed `IntentProofResult` so the DoD refusal carries the named
  reason and clears stale verified results;
- when verifier role but link/root missing, clear any stale
  `ticket.intent_proof = None`.

Non-verifier completions never touch the proof field. The existing DoD
refusal-after-verifier-`ok` mapping in the advance block stays unchanged and
thus carries the proof unmet criteria into failure evidence and escalation.

The verifier prompt (`step_ask`/`build_prompt`) instructs the verifier to
write `test-results.json`, `intent-proof.json`, and
`proofs/IntentProofs.lean`, explains the artifact kinds and theorem contract
(including `by decide`), and states that Unicron runs Lean against the
project files and rejects `sorry`/extra axioms; existing suite/e2e
instructions stay.

### D8 — Server wiring, DTO, drill-down

`real.rs` resolves `UNICRON_LEAN_BIN` (non-empty default `lean`) into
`RunnerOptions.lean_bin`. `dto.rs` adds `IntentProofDto`, `IntentClaimDto`,
`ProofArtifactDto` (wire mirror); `TicketDetail.intent_proof` carries it;
`state/mapping.rs` maps core types; `state::ticket_detail` populates it.
`app/board.rs` renders an "Intent proof" detail section near "Test results":
verified/failed chip, claims with outcome id/statement/theorem, artifact
paths/kinds/short digests, required suites, and error text when failed.
Styling reuses existing chip/section classes; no new mutation controls.

### D9 — Stub, fixtures, Docker runtime

- `Dockerfile` runtime stage installs a pinned Lean 4.37.0 toolchain via
  elan under `/opt/elan` (`ENV ELAN_HOME=/opt/elan
  PATH=/opt/elan/bin:$PATH`, non-interactive elan-init, toolchain 4.37.0)
  so `lean` is on PATH for the app runner.
- `stub_opencode.rs` verifier writes `intent-proof.json` and
  `proofs/IntentProofs.lean` (in addition to `test-results.json`) into the
  change directory using fixture evidence files; the no-results marker skips
  these writes as today.
- Demo fixtures add small `evidence/built_code.rs` and
  `evidence/test_code.rs` files referenced by the stub's manifest; manifest
  claims bind the fixture's proposal/design as proposal artifact, built code
  and test code files, and require `unit` + `integration` suites.
- Compose e2e remains shared-factory, app read-only on factory, runner runs
  Lean in the image. E2E assertions extend to intent proof visibility.

### D10 — Tests and offline behavior

- Core unit tests cover manifest validation, path safety, digest/evidence
  generation, result/gate behavior, and reader/missing cases.
- Core real-Lean tests construct a temp project with proposal, built/test
  files, `test-results.json`, manifest, and proof module, then call
  `verify_intent_proof` with a Lean binary resolved from `UNICRON_LEAN_BIN`
  or PATH; when unavailable these tests print a skip notice and return (the
  local verification run sets the toolchain path to execute them). They
  assert verified success, `sorry` rejection, wrong claim id/statement
  rejection, bad theorem type rejection, missing artifact/test-results
  failure, and forbidden-axiom rejection.
- Runner unit tests use the proof hook to cover attach-on-verifier, stale
  clearing, non-verifier no-op, and DoD refusal/escalation; integration
  tests (orchestrator e2e) run real Lean when available and skip otherwise.
- Gate fixtures (`test_support`) attach a passing `IntentProofResult` where
  they represent a done-capable ticket; gate tests cover the new criterion.
- Server API/detail tests cover DTO mapping and drill-down presence; E2E
  full-flow covers done + proof section and no-results/refusal path.
- `cargo test --workspace` remains green on fresh clones with no Lean
  installed: tests either use the hook/precomputed results or skip real-Lean
  assertions with a notice.

## Risks / Trade-offs

- **Manifest is the formalization boundary:** the proof is only as faithful
  as the claims and their artifact/suite declarations. The manifest is
  auditable, bound to actual digests, and reviewed with the change; stronger
  language-level formalization can follow later.
- **Generated evidence is trusted Rust code:** the checker binds whatever
  actual bytes the generator hashed at verification time; the generated
  module is ephemeral and never read from the repository, so an agent cannot
  forge evidence.
- **Lean toolchain availability:** the gate fails closed when Lean is
  absent; the Docker image pins 4.37.0; host tests skip real-Lean cases when
  the binary is unavailable. `UNICRON_LEAN_BIN` lets deployments point at a
  specific toolchain.
- **sqlx offline cache change:** adding a column requires regenerating the
  `.sqlx/` cache and running migrations in tests/Compose; CI uses
  `SQLX_OFFLINE=true` with the committed cache.
- **External process cost:** each verifier completion compiles a few small
  Lean modules; acceptable at verification cadence, and failures are cached
  only as results, not retried inside the runner.

## Open Questions

(none — the manifest schema and theorem contract are recorded as decisions
above.)
