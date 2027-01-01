## 1. Lean proof representation

- [x] Change `Unicorn.PrdDiscovery` canonical key fields to `Nat` and update non-empty/key checks.
- [x] Add the Rust canonical-key `Nat` literal encoder and emit it in generated evidence.

## 2. Tests and docs

- [x] Update affected PRD discovery tests and fabricated evidence for numeric keys; add encoder unit test.
- [x] Add real-Lean regression coverage for a large long-statement discovery.
- [x] Update `openspec/config.yaml` context and sync/archive the `prd-discovery` spec delta.
- [x] Run formatting, clippy, workspace tests, real-Lean verification tests, and OpenSpec validation.
