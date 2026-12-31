## Why

PRD discovery refused a real submission with `PRD discovery extracted too many
document intents: 1809 exceeds the limit of 500`. The extractor treated every
visual line, table separator, fenced code sample, and wrapped continuation as
an independent intent, so large documents inflated far past their actual
requirement count. At the same time, the 500-intent bound was not usable for
larger verified discoveries: the generated Lean coverage theorem compared
strings quadratically under `by decide` and exceeded Lean's heartbeat limit well
below 500 intents.

## What Changes

- Reconstruct logical blocks in line-based extraction instead of emitting one
  intent per visual line: join wrapped paragraph and list-item continuation
  lines, preserve blank-line paragraph boundaries, and skip Markdown fenced
  code blocks, table delimiter rows, horizontal rules, and headings.
- Recognize common Unicode bullet markers, detect Markdown setext headings, and
  carry HTML heading markers and Word heading paragraph styles so section titles
  are not extracted as requirement intents.
- Raise the extracted-intent upload bound from 500 to 2000 while keeping the
  other bounded-input limits unchanged (20 files, 20 MiB per file, 64 MiB
  total).
- Make the Lean PRD coverage proof scale linearly with intent/covers count by
  resolving cover ids to intent indices once in the generated evidence and
  checking coverage with a numeric index scan instead of quadratic string
  scans, while preserving the six existing theorem names and the deterministic
  coverage predicate.
- Update the PRD discovery spec, configuration context, README, and tests for
  the new bound and extraction behavior.

## Capabilities

### Modified Capabilities

- `prd-discovery`: intent extraction preserves logical statements and ignores
  structural/noise lines; the bounded-input intent limit becomes 2000; Lean
  coverage verification verifies discoveries at the supported bound within the
  verifier deadline.

## Impact

- `crates/core/src/prd_discovery.rs`: extraction, atomization, and intent bound.
- `crates/core/lean/Unicron/PrdDiscovery.lean`: linear numeric coverage
  predicates over the trusted evidence representation.
- Tests in `crates/core/src/prd_discovery.rs` and server PRD discovery tests.
- Documentation/spec references in `openspec/specs/prd-discovery/spec.md`,
  `openspec/config.yaml`, and `README.md`.
