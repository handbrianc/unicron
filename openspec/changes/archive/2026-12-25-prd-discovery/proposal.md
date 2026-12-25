# Proposal

## Why

An idea currently enters the board only after a human turns a requirement into
a title or guided intake. When the actual input is a Product Requirements
Document (PRD) set — Markdown, PDF, Word, PowerPoint, Excel, draw.io, web
pages, or XML — there is no repeatable intake that extracts the document's
requirement intents, decomposes them into atomic ideas, and proves the ideas
cover what the documents ask for. Ideas drafted from documents can miss
requirements or invent scope, and an unverified idea should not reach the
planner that turns it into an OpenSpec proposal.

This change introduces the PRD discovery process: document ingestion and
deterministic intent extraction, bestpractices-guided atomic idea drafting,
and a deterministic Lean 4 coverage proof as the quality gate that promotes
proven candidates to `idea` status tickets.

## What Changes

- Add a `prd-discovery` capability that accepts uploaded PRD documents in
  Markdown, PDF, Word (`.docx`), PowerPoint (`.pptx`), Excel (`.xlsx`),
  draw.io (`.drawio`), web (`.html`/`.htm`/`.xhtml`), and XML (`.xml`) formats,
  extracts normalised text and stable atomic requirement intents
  deterministically, and fails closed on unsupported, empty, corrupt, or
  oversized input.
- Add bestpractices-guided discovery drafting: the bestpractices
  requirements-to-epics and story-mapping volumes supply the guidance recorded
  in the discovery manifest, and the discovery process builds atomic idea
  candidates that partition the document intents.
- Add a deterministic Lean 4 quality gate over actual source-document
  SHA-256 digests, re-extracted document intents, and idea candidates. The
  embedded `Unicron.PrdDiscovery` library and generated checker prove, via
  kernel-checked `by decide` theorems, that every document intent is covered
  exactly once, every idea maps only to declared document intents, every idea
  is non-empty, and each idea's intent statement matches its covered document
  intents. Proofs outside the standard Lean axioms, `sorry`, malformed
  manifests, missing Lean, or timeout fail closed.
- Extend the Lean verifier worker socket to dispatch `prd_discovery` requests
  in addition to existing change intent proofs, and wire the server to require
  a verified result before promoting candidates.
- Only candidates whose discovery proof verifies become tickets in `idea`
  status, with the existing change-id reservation and planner flow so OpenSpec
  proposals can be created from them. A refused proof creates no idea tickets
  and exposes the unmet criteria.
- Add the dashboard PRD discovery panel (file upload accepting the supported
  formats, progress, proof result/theorem summary, created idea tickets) and
  full unit, integration, and Playwright E2E coverage.
- Update `README.md` and `openspec/config.yaml` with the new process, API,
  formats, proof semantics, and deployment constraints.

## Capabilities

### New Capabilities

- `prd-discovery`: PRD document intake, deterministic requirement-intent
  extraction, bestpractices-guided atomic idea drafting, Lean 4 coverage
  proof, and proof-gated promotion into `idea` status tickets.

### Modified Capabilities

- `ticket-management`: proven PRD discovery candidates become `idea` tickets
  with the idea's intent as goal, covered document intents as constraints, and
  acceptance criteria as intake; unproven candidates never enter `idea`.
- `kanban-board`: the dashboard renders a PRD discovery panel accepting the
  supported formats and shows proof outcome and created idea tickets.
- `intent-proof`: the Lean verifier socket protocol also accepts
  `prd_discovery` verification requests and returns the deterministic proof
  result.

## Impact

- Affected crates: `unicron-core` (PRD extraction, intent model, Lean proof
  generator/verifier, embedded `Unicron/PrdDiscovery.lean`), `unicron-server`
  (multipart API, discovery state/action, proof verifier socket client, DTOs,
  board UI), `unicron-orchestrator` (shared verifier socket helper if needed),
  and the `intent-proof-verifier` binary (request dispatch).
- New workspace dependencies: `zip`, `quick-xml`, `flate2`, `base64`, and
  `pdf-extract` in `unicron-core`; `axum` multipart feature in
  `unicron-server`.
- New public route: `POST /api/prd/discovery` (multipart upload) and
  `GET /api/prd/discovery/{id}` (stored result).
- New project-local artifacts under
  `openspec/prd-discovery/<discovery-id>/` (`manifest.json` plus stored source
  files); no database migration is required because idea tickets reuse the
  existing ticket aggregate and intake fields.
- Security: uploaded document content is parsed in-process with bounded size
  and intent counts; stored paths are confined under the ticket project;
  proof verification remains confined to the dedicated root verifier service.
