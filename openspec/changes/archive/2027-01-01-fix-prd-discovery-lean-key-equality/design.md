## Context

The generated `PrdDiscoveryProofs.lean` proves the six coverage theorems with
`by decide` over the trusted evidence module. After earlier linear coverage
work, `all_idea_intents_match_documents` still compared
`doc.statementKey == ideaStatementKey` as Lean `String`s. In Lean 4.37,
`String` wraps `ByteArray` and kernel `String` equality reduces through
byte-level equality with a large cost per character; the existing 460-intent
PRD timed out at the default 200000 heartbeat budget, and the same proof with
an unlimited budget exceeded 120 seconds and was killed under the verifier's
1 GB memory limit.

## Goals

- Keep exact canonical statement-key equality in the kernel proof; numeric
  statement ids remain indexed bindings and do not replace statement equality.
- Restore linear, low-memory kernel checking within the default heartbeat
  budget and 120-second verifier deadline for discoveries up to 2000 intents
  and 512 idea candidates.
- Keep theorem names, checker contract, and evidence semantics unchanged.

## Decisions

### Injective `Nat` encoding for canonical keys

Add a Rust helper that serializes the complete UTF-8 bytes of a non-empty
canonical statement key as a Lean hex `Nat` literal prefixed with sentinel byte
`0x01` (for example key `"ab"` becomes `0x016162`); an empty key is `0`.
Fixed-width hex bytes plus the leading sentinel make the encoding injective for
all byte strings and preserve leading zero bytes, so numeric equality is
exactly equivalent to canonical-string equality with no hashing or collisions.

In `Unicron.PrdDiscovery`, `DocumentIntent.statementKey` and
`IdeaIntent.intentKey` become `Nat`; non-empty checks compare against `0`.
`scanCoverBindings` keeps comparing the document key to the idea key, now as
`Nat` equality that Lean's kernel evaluates via native big-integer equality
instead of byte-by-byte string equality.

### Validation

- Core unit test covers the encoder for empty input, exact hex output, UTF-8
  bytes, and leading-zero injectivity.
- Existing structural/evidence tests assert the generated numeric key literal.
- The fabricated mismatched-statement real-Lean test uses distinct numeric
  keys with matching statement ids and must still fail verification.
- Add a real-Lean test with a large long-statement discovery (hundreds of unique
  long requirements) that previously exceeded the heartbeat limit; it must
  verify within the default proof options.

## Risks / Trade-offs

- Evidence source grows modestly because a hex byte is two characters versus
  the original ASCII token key; for real 460-intent evidence the generated
  module grew from ~1.24 MB to ~1.87 MB and still compiled in ~2 seconds.
- The encoded key is less readable in generated evidence, but keys are internal
  proof bindings and all six theorem names and result metadata are unchanged.
- Lean's numeric literal comparison is fast but still exact for arbitrary
  Unicode canonical keys; no trust is placed in the Rust encoding beyond
  emitting the literal.
