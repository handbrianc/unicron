## Why

A real PRD discovery with 460 unique intents and long requirement statements
failed the `prd_discovery` gate with Lean heartbeat timeouts in
`proof/PrdDiscoveryProofs.lean` at `all_ideas_atomic_nonempty` and
`all_idea_intents_match_documents`. The kernel coverage predicate still
compared full canonical statement-key `String`s in `scanCoverBindings`; in Lean
4.37 `String` is `ByteArray`-backed and kernel string equality is slow and
superlinear in key length, so real evidence exceeds the default heartbeat
budget (and can exhaust the verifier's memory limit) even though the manifest
is valid.

## What Changes

- Encode each canonical statement key as an injective, lossless Lean `Nat`
  literal (sentinel-prefixed hex of the complete canonical token key bytes)
  instead of a `String`, with the empty key mapped to `0`.
- Update the trusted `Unicorn.PrdDiscovery` Lean library to compare these
  canonical-key `Nat`s, and to check non-empty keys against `0`.
- Preserve all six proof theorem names, the canonical-token semantics, and
  exact statement equality; only the representation used for kernel equality
  changes, not the predicate strength.
- Add regression tests for key encoding and a real-Lean large-discovery case
  with long unique statements at the failing scale.
- Update the PRD discovery spec and configuration context for the numeric
  canonical-key proof representation.

## Capabilities

### Modified Capabilities

- `prd-discovery`: Lean discovery verification compares canonical statement
  keys through an exact numeric encoding that scales linearly with evidence
  size and verifies large, long-statement discoveries within the heartbeat and
  deadline bounds without weakening statement-equality checks.

## Impact

- `crates/core/lean/Unicron/PrdDiscovery.lean`: canonical key fields become
  `Nat`; non-empty and equality checks use numeric keys.
- `crates/core/src/prd_discovery.rs`: evidence generation emits canonical-key
  `Nat` hex literals; tests and fabricated evidence updated.
- `openspec/specs/prd-discovery/spec.md`, `openspec/config.yaml`.
