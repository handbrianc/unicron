# Design

## Context

Unicron's board pipeline starts at `idea`, where the planner drafts an
OpenSpec proposal into a reserved `openspec/changes/<id>/` directory. Tickets
already carry guided intake (`goal`, `constraints`, `acceptance`) that the
planner receives as context. Separately, the Lean verifier worker
(`src/bin/intent-proof-verifier.rs`) verifies per-change intent proofs over a
private Unix socket with a read-only project mount and unprivileged Lean
execution.

PRD discovery adds an upstream stage before `idea`: a user uploads the
provided PRD documents; Unicron extracts requirement intents, drafts atomic
idea candidates under bestpractices guidance, proves the idea/document intent
coverage with Lean 4, and only on success creates `idea` tickets so the
existing planner can draft OpenSpec proposals from them.

## Goals / Non-Goals

**Goals:**
- Accept Markdown, PDF, Word (`.docx`), PowerPoint (`.pptx`), Excel
  (`.xlsx`), draw.io (`.drawio`), web (`.html`/`.htm`/`.xhtml`), and XML
  (`.xml`) uploads.
- Deterministic extraction of normalised text and stable atomic document
  intent atoms with source locators; same bytes produce the same intents.
- Bestpractices-guided atomic idea candidates that partition document intents
  one-to-one (or one idea covering equivalent duplicate intent statements).
- Deterministic Lean 4 proof over actual document SHA-256 digests and
  re-extracted intents, as the quality gate for `idea` status.
- Refused proof creates no tickets and exposes unmet criteria; verified proof
  creates idea tickets through the existing change reservation and planner
  trigger path.
- Dashboard upload UI plus unit, integration, and Playwright coverage.

**Non-Goals:**
- Legacy binary Office formats (`.doc`, `.ppt`, `.xls`) and OCR of scanned
  image-only PDFs; these fail closed with a named unsupported/corrupt reason.
- LLM-authored free-form idea polishing: discovery drafts atomic candidates
  deterministically from extracted intents so the proof is reproducible. The
  bestpractices volumes are still loaded as the recorded guideline basis.
- New ticket statuses or database migrations.
- Replacing the existing per-change intent proof during a ticket's Done gate.
- Arbitrary URL fetching of web documents; uploads are the input surface.

## Decisions

### D1: Core PRD module and deterministic extraction

Add `crates/core/src/prd_discovery.rs` (framework-free, used by server and
verifier). Accepted extensions map to a `SourceFormat` enum:

| Extension | Format | Extraction |
|---|---|---|
| `.md`, `.markdown` | Markdown | UTF-8 text |
| `.pdf` | PDF | `pdf-extract` text extraction |
| `.docx` | Word | ZIP `word/document.xml` (+ headers/footers) `<w:p>`/`<w:t>` |
| `.pptx` | PowerPoint | ZIP slides/notes `<a:p>`/`<a:t>` in slide order |
| `.xlsx` | Excel | ZIP shared strings + worksheet cells in row/cell order |
| `.drawio` | draw.io | XML `<mxCell value/label>` and object labels; compressed diagram pages decoded (base64 + raw deflate) |
| `.html`, `.htm`, `.xhtml` | Web | Script/style-stripped text with block newlines and entity decoding |
| `.xml` | XML | Requirement/intent elements when present, else leaf text with element paths |

Extraction produces `ExtractedBlock { locator, text, explicit_requirement }`.
The atomizer first takes explicit requirement atoms (`<requirement>`,
`<intent>`, `<story>`, `<feature>`, `<capability>` XML elements; draw.io node
labels), then normative statements (containing `SHALL`, `MUST`, `SHOULD`,
`REQUIRED`, `MUST NOT`, `WILL` — case-insensitive), bullet/numbered/table
rows, and finally falls back to non-empty paragraphs/lines so no document
content is silently dropped. Each atom gets a stable id
`<source-id>-i<index>` and locator (`page`/`slide`/`sheet`/`line`/element
path). Identical inputs produce identical ids and statements.

Bounds: at most 20 files, 20 MiB per file, 64 MiB total, 500 document intents.
Unsupported extensions, empty files, corrupt archives/PDF/XML, and over-limit
inputs return a named refusal before any manifest or ticket is committed.
Uploaded filenames are sanitised to safe basenames under the discovery folder.

### D2: Bestpractices guidance and atomic idea drafting

The real server already loads the bestpractices sidecar into a
`SidecarLibrary`. `AppServices` carries that optional library; discovery
resolves `vol-16-requirements-to-epics` and `vol-17-story-mapping` (when
present) and records their ids/piece digests and the applied rules in the
manifest. When the library is absent (test harness), the same canonical
guideline ids and INVES/vertical-slice rules are recorded from built-in
constants.

Drafting is deterministic: group document intents by normalised statement;
each unique statement becomes one atomic idea candidate whose
`covers` list names every intent id with that statement. Thus every idea is
one independently deliverable outcome, every document intent is covered
exactly once, no idea claims unknown scope, and the idea's intent statement
equals its covered document statements. Each candidate derives a concise
title (first clause, bounded) and acceptance criteria from the covered source
references. This satisfies the bestpractices requirement for atomic,
value-sliced stories while keeping the proof reproducible from bytes.

### D3: Discovery manifest and files under the project

New directory `<project>/openspec/prd-discovery/<discovery-id>/`:

- `sources/<safe-name>` — raw uploaded bytes (sha256 computed from these
  actual bytes at verification time),
- `manifest.json` — `PrdDiscoveryManifest`:
  - `discovery_id`
  - `sources: [{id, filename, format, sha256}]`
  - `guideline_documents: [String]`
  - `document_intents: [{id, source_id, locator, statement}]`
  - `ideas: [{id, title, intent, covers, acceptance}]`
  - `proof: Option<PrdDiscoveryProofResult>`
  - `created_tickets: [{id, title}]`

Verification never trusts the manifest's digests or intents blindly: it
re-hashes each source file, re-extracts document intents from those bytes
using the same deterministic extractor, and requires exact equality with the
manifest's intents before generating Lean evidence. This also makes manifest
tampering fail closed.

### D4: Lean 4 coverage proof and verifier protocol

Embed `crates/core/lean/Unicron/PrdDiscovery.lean` defining
`SourceDoc`, `DocumentIntent`, `IdeaIntent`, `Evidence`, and decidable
predicates:

- `allDocumentIntentsCovered`: every document intent id is covered by at
  least one idea.
- `allDocumentIntentsCoveredExactlyOnce`: occurrence count across idea
  `covers` lists is exactly one (atomic partition; duplicates are captured by
  one idea covering all equivalent source intent ids).
- `allCoversKnown`: every id listed by an idea exists in the document intent
  set.
- `allIdeasAtomicNonempty`: every idea has non-empty intent text and at least
  one covered intent.
- `allIdeaIntentsMatchDocuments`: for every idea, each covered document
  intent's statement equals the idea's intent statement.
- `proofHolds`: conjunction of the above.

`verify_prd_discovery(project_root, discovery_id, lean_bin)` reads the
manifest under the project confinement root, validates it, recomputes source
digests and re-extracted intents, generates `UnicronPrdGenerated.lean`
(deterministic evidence with actual digests, source metadata, intents, and
ideas), a deterministic `PrdDiscoveryProofs.lean` module with kernel-checked
theorems (`all_intents_covered`, `all_ideas_sound`, `coverage_complete`)
proved `by decide`, and a trusted `PrdDiscoveryCheck.lean` checker that
verifies theorem types/metadata, rejects forbidden axioms outside
`propext`/`Quot.sound`/`Classical.choice`, and emits
`UNICRON_PRD_DISCOVERY_VERIFIED <discovery-id>`. Compilation uses the same
isolated verifier mechanism as change intent proofs (embedded library, root
worker, unprivileged authored Lean, 120s deadline, bounded output).

The verifier worker socket accepts requests with `"kind": "prd_discovery"`
and `discovery_id`; absent `kind` preserves the existing intent-proof
behavior. The server's `PrdProofVerifier` port talks to the socket in the
real stack and fails closed if the socket is missing or unreachable. The
in-memory test harness injects a structural verifier that applies the exact
same decidable coverage predicate so API/board tests exercise promotion
without Lean; production never uses it.

### D5: Proof gate and promotion into idea status

`AppServices::prd_discovery(files)`:

1. Refuse without a bound project, ensure project bootstrap.
2. Validate/store/extract documents and build manifest.
3. Run the proof verifier.
4. Persist the manifest with the proof result.
5. If `verified != true`, return `gate_refused` with gate
   `prd_discovery` and the coverage gaps as unmet criteria; create no tickets.
6. If verified, create one ticket per idea through the same internal
   creation path (`create_ticket` with derived change id reservation) with
   `intake.goal = idea.intent`, `constraints = covered source references`,
   `acceptance = idea.acceptance`. Each ticket starts in `idea` and triggers
   the planner, which drafts the OpenSpec proposal as before.
7. Return the stored sources/intents/ideas/proof/created ticket summaries.

API: `POST /api/prd/discovery` consumes `multipart/form-data` file fields
(`files`) with a route-scoped body limit; `GET /api/prd/discovery/{id}`
returns the stored result. Both are project-confined and reject unsafe ids.

### D6: Dashboard UI

Add a PRD discovery panel near the create-ticket controls, rendered only
when a project is bound. The panel contains a native multi-file input whose
`accept` attribute lists `.md,.markdown,.pdf,.docx,.pptx,.xlsx,.drawio,.html,.htm,.xhtml,.xml`,
a submit button, status/error area, and a result section showing sources,
intent count, proof theorem/verified status, and created idea tickets.
The browser posts `FormData` to `/api/prd/discovery` (server function or
plain JS bridge) and refetches the board on success so new idea cards appear
in the `idea` column. Styling uses the board's existing theme tokens and
remains accessible in light/dark appearances.

## Verification

- `cargo test -p unicron-core prd_discovery`: extraction per format,
  determinism, atomization, bounds, guideline/idea drafting, coverage gaps,
  Lean module generation, manifest re-extraction rejection.
- `cargo test -p unicron-server --test prd_discovery`: multipart uploads for
  md/xml/docx (and unsupported/corrupt/oversize refusals), verified promotion
  creating `idea` tickets with intake and reserved change ids, refused proof
  creating no tickets with unmet criteria, stored manifest/source checks, and
  `GET` retrieval.
- Unit tests for `PrdProofVerifier` structural predicate and verifier request
  dispatch; hydrate clippy stays warning-free.
- Playwright board spec: upload a Markdown PRD through the panel, assert the
  proof result and a new idea card in the `idea` column; unsupported file
  shows the named refusal.
- `cargo fmt --all --check`, workspace clippy, hydrate clippy,
  `cargo test --workspace`, `openspec validate --strict`.

## Risks / Trade-offs

- Extraction quality from PDF/Office formats is library-dependent; failures
  fail closed with a named reason and no tickets. Requirement intent
  granularity is heuristic but deterministic and fully proven against the
  extracted atom set; the manifest retains source locators for review.
- Adding document-parsing dependencies increases compile time/binary size;
  chosen crates are pure Rust and compatible with the static musl build.
- The in-memory test harness uses a structural verifier for speed; the real
  stack requires the dedicated Lean verifier socket and never silently
  degrades.
- Discovery writes files under the ticket's project; only the bound project
  root and sanitised names under `openspec/prd-discovery/<uuid>/` are touched.
