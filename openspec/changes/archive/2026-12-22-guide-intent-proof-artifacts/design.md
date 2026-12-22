# Design

## Context

See `proposal.md` — Why. The last HelloWorld ticket
(`01a29c9f-ef51-714a-b691-ee2e3d59ebe9`) needed three verifier sessions.
Attempt 1 wrote namespace-qualified theorem names in `intent-proof.json`
(`UnicronProofs.claim_HW_1`); `valid_lean_identifier` in
`crates/core/src/intent_proof.rs` accepts only bare ASCII Lean identifiers and
rejected the manifest before Lean ran. Attempt 2 fixed the names, and Lean
then rejected `claim_HW_2`'s `by decide` proof with
`maximum recursion depth has been reached`. Attempt 3 added
`set_option maxRecDepth 100000` and verified. All Maven tests and jar smoke
checks passed throughout; the retries were purely proof-artifact issues.

The current verifier prompt in `build_task_prompt` (`crates/orchestrator/src/runner.rs`)
names the manifest `theorem` field without saying it is unqualified, and asks
for `by decide` proofs without mentioning Lean's recursion-depth option.

## Goals / Non-Goals

**Goals:**
- Make the manifest theorem-name contract unambiguous before the agent writes
  files: bare identifier stored in `intent-proof.json`; declaration lives in
  `namespace UnicronProofs`.
- Direct the agent to set `set_option maxRecDepth 100000` in the proof module
  so long `by decide` propositions do not cause avoidable gate refusals.
- Name the expected form in the validator error when a theorem field is not a
  bare identifier.
- Lock both prompt instructions and validator guidance into tests.

**Non-Goals:**
- Do not relax manifest validation or normalize namespace-prefixed theorem
  names implicitly; exact theorem matching and strict identifier validation
  stay unchanged.
- Do not change Lean command execution, proof rules, allowed axioms, gates,
  test-results format, or orchestration retry/session behavior.
- Do not add container utilities or a verifier self-check command.

## Decisions

### D1 — Prompt states the bare theorem-name contract with a concrete example

Change the verifier prompt to say each claim's `theorem` field holds only the
bare Lean identifier declared inside `namespace UnicronProofs`, for example
`claim_demo_outcome`, never `UnicronProofs.claim_demo_outcome`, and state the
allowed identifier characters. This directly addresses the first observed
failure, where the model reasonably copied the qualified name from the
namespace instruction.

Alternative considered: accept and strip a `UnicronProofs.` prefix in the
validator. Rejected for this change because the manifest is a reference to an
authored theorem name and strict validation catches mismatches earlier;
making the prompt and error explicit is lower-risk.

### D2 — Prompt directs `set_option maxRecDepth 100000` before the namespace

Add to the verifier prompt: in `proofs/IntentProofs.lean`, after imports and
before `namespace UnicronProofs`, set `set_option maxRecDepth 100000`, because
`by decide` over long statements/generated evidence can exceed Lean's default
recursion depth. Also state that the manifest `theorem` field must match the
authored theorem name exactly.

Alternative considered: injecting the option in the verifier service. The
authored proof module is compiled directly by Lean and the option needs to be
in effect during that module's elaboration; prompt guidance plus the existing
prompt test is the smallest change that avoids altering the isolated proof
runner.

### D3 — Actionable validator error while keeping strict checks

Extend the `valid_lean_identifier` failure message in
`crates/core/src/intent_proof.rs` to say the theorem must be a bare Lean
identifier declared inside namespace `UnicronProofs`, with a concrete example
and the namespace-qualified counterexample. Keep `valid_lean_identifier`
semantics unchanged.

### D4 — Tests and docs

- Extend the verifier prompt test in `runner.rs` to assert the bare-name
  example, the no-`UnicronProofs.` qualification instruction, and the
  `set_option maxRecDepth 100000` placement guidance, and to check other roles
  do not receive them.
- Extend the manifest validation test in `intent_proof.rs` to assert the
  qualified-name error guidance, and include the recommended `set_option` line
  in the sample proof fixture exercised by the real-Lean test when Lean is
  available.
- Update `README.md` and `openspec/config.yaml` baseline notes to describe the
  revised verifier artifact guidance.

## Risks / Trade-offs

- Prompt length increases slightly; mitigation: keep additions to the existing
  verifier ask compact and test the exact strings.
- A model could still omit `set_option maxRecDepth` or choose another value;
  the prompt cannot force compliance, but the retry context still carries the
  Lean error and the guidance is now explicit.
- Adding the option to the shared test fixture means real-Lean verification
  exercises the recommended form; test Lean binary remains optional in local
  runs, with unit prompt/validator tests always running.

## Migration Plan

No schema, storage, or configuration migration. Existing artifacts remain
valid; changes are prompt, error-message, test, and documentation updates.
