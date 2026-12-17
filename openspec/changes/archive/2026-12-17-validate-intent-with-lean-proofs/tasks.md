# Tasks

## 1. Core: Lean library and intent proof module

- [x] 1.1 Add `crates/core/lean/Unicron/Intent.lean` (ArtifactKind, Binding,
  SuiteResult, Evidence with hashing/suite predicates, Claim with
  `Decidable` holds) and embed it via `include_str!`; add `sha2`/`hex`
  workspace dependencies.
- [x] 1.2 Implement `crates/core/src/intent_proof.rs` manifest types,
  validation, path safety, SHA-256 evidence generation, Lean string
  escaping, temp-module generation, Lean compile/check execution, axiom
  check output parsing, and `IntentProofResult`; unit tests cover validation
  and deterministic evidence. Verify with `cargo test -p unicron-core`.
- [x] 1.3 Add real-Lean tests (skipped with notice when no Lean binary) in
  the module: valid proof verifies; `sorry`/custom axiom rejected; wrong
  claim id/statement/theorem rejected; missing/malformed manifest, missing
  artifact, unsafe path, and missing test-results fail closed; run with
  `PATH=/tmp/opencode/elan-home/bin:$PATH` during local verification.

## 2. Domain: ticket field, persistence, DoD gate

- [x] 2.1 Add `Ticket.intent_proof: Option<IntentProofResult>`,
  `attach_intent_proof`, migration `0005_ticket_intent_proof.sql`, and
  ticket repository query/row/reassemble updates; regenerate the `.sqlx/`
  cache and test Postgres round-trip (`cargo test -p unicron-core --features
  postgres`).
- [x] 2.2 Extend `check_definition_of_done` with the verified intent proof
  criterion and update gate tests/fixtures; verify `cargo test -p
  unicron-core`.

## 3. Runner: verifier proof verification, prompt, seam

- [x] 3.1 Extend `RunnerOptions`/`RoleRunner` with `lean_bin` and the test
  proof hook; in `apply_step_outcome` verify and attach the intent proof on
  verifier completions before the advance attempt and clear stale proof
  results on failure/missing link/root; non-verifier steps never attach.
  Update/add runner unit tests covering attach, refusal/escalation, stale
  clearing, stamped project resolution, and non-verifier no-op.
- [x] 3.2 Update verifier prompt to name `intent-proof.json`,
  `proofs/IntentProofs.lean`, artifact kinds, theorem contract, `by decide`,
  and the rejection of `sorry`/extra axioms; update prompt assertions; verify
  `cargo test -p unicron-orchestrator`.

## 4. Server: Lean binary wiring, DTO, drill-down

- [x] 4.1 Resolve `UNICRON_LEAN_BIN` (default `lean`) in `real.rs` into
  `RunnerOptions.lean_bin`; update any explicit `RunnerOptions` literals
  (including orchestrator integration tests) with a default-compatible field.
- [x] 4.2 Add `IntentProofDto`/claim/artifact wire types, map from core in
  `TicketDetail`/state, and render the "Intent proof" section in
  `app/board.rs`; add server integration test coverage for presence/absence
  and verify `cargo test -p unicron-server`.
- [x] 4.3 Update the in-memory server create/attach paths if needed for the
  new field; verify API/DTO tests and clippy.

## 5. Stub, fixtures, Docker, E2E

- [x] 5.1 Extend `stub_opencode.rs` to write `intent-proof.json` and
  `proofs/IntentProofs.lean` with the fixture evidence paths and suites; add
  fixture built/test evidence files under
  `e2e/fixtures/compose/demo-change/evidence/`.
- [x] 5.2 Install pinned Lean 4.37.0 in the `Dockerfile` runtime image
  (elan under `/opt/elan`, PATH) and document `UNICRON_LEAN_BIN` in the
  Compose/README/context surfaces as appropriate.
- [x] 5.3 Extend `e2e/tests/full-flow.spec.ts` assertions for the verified
  intent proof on the done ticket, drill-down intent proof section, and the
  no-results failure path; run Playwright e2e against the Compose stack if
  Docker/Lean image build permits, otherwise validate the stub/runner path
  with local tests and report.

## 6. Integration, docs, validation

- [x] 6.1 Run full gates: `cargo fmt --check`, `cargo clippy --workspace
  --all-targets -- -D warnings`, `cargo test --workspace` (with and without
  Lean available), `openspec validate --changes --strict`.
- [x] 6.2 Update `openspec/config.yaml` context with the intent-proof
  baseline decision and update README/config docs as applicable; verify
  documented commands/behavior.
- [x] 6.3 Complete apply/archive lifecycle: sync specs into
  `openspec/specs/` and archive the change per repo workflow (kept on the
  change branch, ready for PR).
