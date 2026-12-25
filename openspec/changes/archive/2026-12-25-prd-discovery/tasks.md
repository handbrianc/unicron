# Tasks

## 1. Core PRD extraction and intent model

- [x] 1.1 Add workspace dependencies for document parsing (`zip`, `quick-xml`, `flate2`, `base64`, `pdf-extract`) to `unicron-core` and create `crates/core/src/prd_discovery.rs` with source formats, deterministic extraction for Markdown, PDF, DOCX, PPTX, XLSX, draw.io (including compressed pages), HTML/XHTML, and XML, and bounded input validation; verify with unit tests for every format.
- [x] 1.2 Implement deterministic document intent atomization with stable ids and locators (XML requirement elements, draw.io node labels, normative statements/bullets/tables, paragraph fallback) and verify reproducibility tests.
- [x] 1.3 Implement atomic idea drafting from document intents (equivalent-statement grouping, covers partition, acceptance, title) and bestpractices guideline resolution/recording; verify coverage and atomicity unit tests.
- [x] 1.4 Implement manifest structures, coverage-gap computation, and strict manifest/source re-extraction validation for proof verification; verify tamper/re-extraction mismatch tests.

## 2. Lean 4 coverage proof and verifier protocol

- [x] 2.1 Add embedded `crates/core/lean/Unicron/PrdDiscovery.lean` defining sources, document intents, idea intents, evidence, and decidable completeness/soundness/atomicity/statement-match predicates.
- [x] 2.2 Implement deterministic evidence/proof/check module generation and `verify_prd_discovery`, reusing isolated Lean execution with allowed-axiom enforcement, marker check, timeout, and cleanup; verify generator and fail-closed unit tests.
- [x] 2.3 Extend `src/bin/intent-proof-verifier.rs` socket dispatch to handle `prd_discovery` requests with allowed-root confinement while preserving existing intent-proof requests; verify request parsing/dispatch tests.
- [x] 2.4 Add server `PrdProofVerifier` port with socket-backed real implementation and structural in-memory test verifier; wire `AppServices`/`real::start` and verify fail-closed behavior without a verifier.

## 3. Discovery service, API, and promotion gate

- [x] 3.1 Add discovery storage under `openspec/prd-discovery/<id>/`, project confinement/safe naming, manifest persistence, and `AppServices::prd_discovery` that extracts, drafts, proves, and promotes only verified candidates into `idea` tickets with intake goal/constraints/acceptance and reserved change ids; verify no tickets on refusal.
- [x] 3.2 Add multipart `POST /api/prd/discovery` (route body limit) and `GET /api/prd/discovery/{id}` endpoints, DTOs, and refusal mapping (supported formats, bounds, gate refusal with unmet criteria); verify API integration tests including supported formats, refusals, stored retrieval, and unsafe ids.
- [x] 3.3 Add PRD discovery DTOs to `crates/server/src/dto.rs` and wire result retrieval/detail without database migrations; verify serde compatibility tests.

## 4. Dashboard UI and E2E

- [x] 4.1 Add the board PRD discovery panel per design D6: multi-file input with the supported `accept` list, submit, progress, proof result/theorems/created idea tickets, refusal display, theme-token styling, accessible names; verify SSR markup/unit tests and hydrate clippy.
- [x] 4.2 Add Playwright E2E coverage uploading a Markdown PRD through the panel, asserting proof success and new idea cards, and asserting an unsupported-file refusal with no new cards; verify relevant Playwright tests pass.

## 5. Documentation, validation, and archive

- [x] 5.1 Update `README.md` and `openspec/config.yaml` project context with the PRD discovery process, formats, API, Lean gate, and test-harness/production verifier boundary; verify docs name the formats and endpoints.
- [x] 5.2 Run `cargo fmt --all -- --check`, workspace clippy, hydrate clippy, `cargo test --workspace`, strict OpenSpec validation, and relevant Playwright tests; fix all failures.
- [x] 5.3 Sync/archive the `prd-discovery` change into `openspec/specs/`, review the final diff against `main`, commit on the change branch, and open a pull request (no PR watcher).
