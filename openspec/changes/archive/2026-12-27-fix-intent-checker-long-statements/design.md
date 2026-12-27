# Design: Fix intent checker recursion on long claim metadata

## Context

`generate_check_module` emits four theorem families per manifest claim:

- `claim_<id>_id`, `claim_<id>_outcome_id`, and
  `claim_<id>_statement` assert that the generated claim's literal metadata
  matches the manifest literal;
- `claim_<id>_holds` asserts the conjunction of those metadata equalities and
  the authored claim proposition, and is proved by applying the authored
  `UnicronProofs.<theorem>` term.

The generated metadata theorems currently end in `:= by decide`. For the
HelloWorld ticket, line 29 of `trusted/UnicronCheck.lean` was the 421-column
`claim_utc_timestamp_line_statement` equality. Lean failed at column 415
(`decide`) with `maximum recursion depth has been reached`. A minimal Lean
reproduction confirms `by decide` fails on the 305-character string at default
`maxRecDepth`, while both `rfl` and raising `maxRecDepth` succeed. The
authored proof module already carried `set_option maxRecDepth 100000`; the
trusted checker does not (and should not rely on an unbounded option set that
scales with claim size).

## Goals / Non-Goals

**Goals:**

- Make generated trusted metadata equality checks succeed for long claim
  statements without a recursion-depth failure or an arbitrary size limit.
- Preserve fail-closed rejection of mismatched claim ids, outcome ids,
  statements, and forbidden axioms.
- Add a regression test that reproduces a long-statement proof through the
  real isolated Lean verifier path.

**Non-Goals:**

- No change to manifest schema, proof naming conventions, verifier protocol,
  isolation boundaries, or axiom allowlist.
- No change to PRD discovery proof generation (its checker already sets an
  explicit `maxRecDepth` option and uses its own evidence predicates).
- No relaxation of kernel checking: the authored proof still proves the claim
  proposition over the generated evidence, and `#print axioms` validation
  remains unchanged.

## Decisions

### D1 — Use definitional equality for generated metadata theorems

Replace `:= by decide` on the generated id/outcome/statement equalities with
`:= rfl`. `UnicronGenerated.claim_<safe>` is generated with
`@[expose] public section`, so its structure fields reduce definitionally to
the exact same Lean string literal emitted in the checker. `rfl` closes these
equalities via the kernel's definitional-equality check without recursively
evaluating string decidable equality. A mismatch still fails kernel checking
because two distinct literals are not definitionally equal.

The `claim_<safe>_holds` theorem continues to be proved by the authored
theorem term, so the evidence proposition and all allowed-axiom checks are
unchanged.

### D2 — Regression coverage

Add a real-Lean regression test that builds a manifest with a claim statement
long enough to exceed the default `decide` recursion budget (mirroring the
HelloWorld UTC timestamp claim), writes a matching authored proof, runs
`verify_intent_proof` through the isolated runtime, and asserts verification
succeeds. Keep existing mismatch, `sorry`, macro-override, and axiom tests
unchanged.

## Risks / Trade-offs

- `rfl` depends on `@[expose]` keeping generated claim field definitions
  reducible across the module boundary. The existing real-Lean tests exercise
  the full generated module boundary and will catch any regression.
- Very long statements still increase source size and compile time, but no
  longer fail solely due to Lean's default recursion depth.
