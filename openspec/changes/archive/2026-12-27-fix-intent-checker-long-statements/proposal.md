# Proposal: Fix intent checker recursion on long claim metadata

## Why

The generated trusted intent checker proves each claim's literal `id`,
`outcomeId`, and `statement` metadata equalities with `:= by decide`. Lean's
`decide` evaluates string equality recursively, so a valid claim whose
statement is long enough (for example the HelloWorld ticket
`add-date-and-time-to-greeting`, whose UTC timestamp statement is ~300
characters) exceeds Lean's default `maxRecDepth` while compiling
`trusted/UnicronCheck.lean`. The authored proof module raises `maxRecDepth`,
but the generated checker does not, so verification deterministically fails at
the metadata theorem before checking the authored proof. This blocked a real
HelloWorld ticket after three repeated loop failures even though the change's
Java tests, OpenSpec lifecycle, and authored Lean proof were otherwise
complete.

## What Changes

- Generate the trusted checker's claim metadata equalities (`id`,
  `outcomeId`, `statement`) as definitional checks (`rfl`) rather than
  recursive `by decide` tactic reductions, so long claim metadata verifies
  without depending on a recursion-depth budget.
- Keep rejecting manifest/proof mismatches (a mismatched literal cannot be
  closed by `rfl`) and keep delegating the claim proposition/evidence check to
  the authored proof theorem.
- Add a real-Lean regression test with a long claim statement that exercises
  the generated checker end to end and verifies the proof, while mismatch and
  axiom checks remain enforced.
- Update the `intent-proof` specification with the long-metadata requirement
  and scenario.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `intent-proof`: generated checker metadata bindings must handle arbitrarily
  long claim metadata without hitting Lean's default recursion-depth limit,
  while still failing closed on manifest/statement mismatches.

## Impact

- `crates/core/src/intent_proof.rs`: generated checker output and real-Lean
  regression coverage.
- `openspec/specs/intent-proof/spec.md`: synchronize the long-metadata
  requirement after archive.
