# prd-discovery Specification

## Purpose
Turn provided PRD documents in common office, web, Markdown, draw.io, PDF, and
XML formats into a verified preview of atomic idea candidates, from which a
human selects candidates to promote into idea tickets whose intent coverage is
deterministically proven in Lean 4 before the ideas can enter `idea` status and
become OpenSpec proposals.

## Requirements

### Requirement: PRD discovery intake accepts the supported document formats

The system SHALL accept uploaded PRD documents in Markdown (`.md`, `.markdown`),
PDF (`.pdf`), Word (`.docx`), PowerPoint (`.pptx`), Excel (`.xlsx`), draw.io
(`.drawio`), web (`.html`, `.htm`, `.xhtml`), and XML (`.xml`) formats,
SHALL extract normalised text from each accepted document, and SHALL record
the original filename, detected format, and SHA-256 digest of the actual
uploaded bytes. The system SHALL reject an empty upload, an unsupported
extension, an empty file, an over-limit file set (more than 20 files, more
than 20 MiB per file, more than 64 MiB total, more than 2000 extracted
intents, or more than 512 drafted idea candidates), or a corrupt/unreadable
document with a named refusal, before storing any manifest or creating any
idea ticket.

#### Scenario: Accepted formats are ingested and recorded
- **WHEN** a user uploads a Markdown, PDF, DOCX, PPTX, XLSX, draw.io, HTML, and XML PRD document
- **THEN** each document is stored under the discovery directory with its
  filename, format, and recomputable SHA-256 digest recorded in the manifest

#### Scenario: Unsupported or legacy format refused
- **WHEN** a user uploads a file with an unsupported extension such as `.exe` or a legacy binary Office format
- **THEN** discovery refuses with a named reason stating the supported formats and creates no discovery tickets

#### Scenario: Corrupt or empty document refused
- **WHEN** an uploaded PDF, Office archive, draw.io, HTML, or XML document is empty or cannot be parsed
- **THEN** discovery refuses with a named reason and leaves no manifest or idea tickets

#### Scenario: Upload bounds refuse safely
- **WHEN** an upload exceeds the file count, per-file size, total size, or extracted-intent limit
- **THEN** discovery refuses with a named bounded-input reason before promoting any idea

#### Scenario: Large discovery within bounds previews
- **WHEN** an upload extracts 1809 document intents (within the 2000-intent limit) and drafts at most 512 distinct idea candidates
- **THEN** discovery accepts the upload as a preview and verifies the coverage proof without creating any tickets

#### Scenario: Too many idea candidates refused
- **WHEN** an upload drafts more than 512 distinct idea candidates
- **THEN** discovery refuses with a named limit reason and stores no manifest, proof, or tickets

### Requirement: Document requirement intents are extracted deterministically

The system SHALL extract atomic document intents from each uploaded PRD,
each carrying a stable id, source document id, source locator, and statement,
and SHALL retain only intents that would result in a tangible outcome
(application code, test code, documentation, application assets, or concrete
configuration/schema/API/UI/data artifacts). Metadata, navigation, table
headers, document-meta prose, narrative/descriptive statements, and purely
aspirational or experiential statements with no concrete deliverable SHALL be
excluded. Non-deliverable Markdown table rows — definitions, glossary rows,
test-case rows (`TC-…` in the first cell), and rows without an uppercase
normative modal (`MUST`, `MUST NOT`, `SHALL`, `SHALL NOT`, `SHOULD`,
`SHOULD NOT`, `MAY`) — and acceptance-test scenario fragments beginning
`Scenario:`, `Given `, `When `, or `Then ` SHALL be excluded. XML
requirement/intent/story/feature/capability elements SHALL drive the XML
intent set when present; draw.io node labels SHALL be intents.
Markdown and extracted office/web/PDF text SHALL be reconstructed into logical
blocks before atomization: wrapped paragraph and list-continuation lines SHALL
join into one statement, blank lines SHALL keep paragraphs separate, Markdown
fences, table delimiter rows, horizontal rules, and document headings SHALL
NOT become intents, and atomization SHALL select normative statements,
list/table rows, and non-empty paragraphs while recognising common bullet
markers. The same bytes and filenames SHALL produce the same intent ids,
locators, and statements. If no uploaded document yields a tangible-outcome
intent, discovery SHALL refuse with a named reason before creating any
manifest or idea ticket.

#### Scenario: Same bytes produce identical intents
- **WHEN** the same PRD documents are extracted twice
- **THEN** both runs produce byte-identical document intent lists

#### Scenario: XML requirement elements drive intents
- **WHEN** an XML PRD contains `<requirement>` elements
- **THEN** each tangible requirement element becomes a document intent with its element locator and statement

#### Scenario: Wrapped prose is one intent
- **WHEN** a Markdown requirement is hard-wrapped across multiple lines
- **THEN** the lines join into one atomic document intent rather than one intent per visual line

#### Scenario: Structural noise is excluded
- **WHEN** a Markdown PRD contains fenced code blocks, table delimiter rows, horizontal rules, and headings
- **THEN** those structural lines do not become document intents while surrounding requirement text is preserved

#### Scenario: Non-tangible statements do not become intents or idea tickets
- **WHEN** a PRD contains metadata rows, document overview prose, narrative
  descriptions, or aspirational/experiential statements such as "The game
  MUST be fun"
- **THEN** those statements are excluded from document intents and create no
  idea tickets, while tangible requirements such as code behavior, tests,
  documentation, assets, configuration, APIs, or UI deliverables are retained

#### Scenario: Non-deliverable table and scenario fragments are excluded
- **WHEN** a Markdown PRD contains glossary/definition rows, test-case `TC-…`
  rows, or `Scenario:`/`Given`/`When`/`Then` fragments
- **THEN** those fragments are excluded from document intents while normative
  requirement rows carrying uppercase modal tokens are retained

#### Scenario: No tangible outcome in the upload refuses
- **WHEN** every extracted statement in the uploaded PRD documents is
  non-tangible
- **THEN** discovery refuses with a named reason and creates no manifest or
  idea ticket

### Requirement: Discovery drafts atomic idea candidates under bestpractices guidance

The discovery process SHALL apply the bestpractices requirements-to-epics and
story-mapping guidance and SHALL build atomic idea candidates that cover the
retained tangible document intents: each candidate SHALL represent one
independently deliverable outcome with non-empty intent text, SHALL map only
to declared document intent ids, SHALL have a non-empty covered intent set, and
SHALL carry an intent statement canonically equal to every covered document
intent statement (case, punctuation, and whitespace variants deduplicate to one
candidate while its covered intent set lists every matching intent id). Every
retained document intent SHALL be covered by exactly one idea candidate, and a
discovery SHALL draft at most 512 idea candidates. The manifest SHALL record
the applied bestpractices guideline
document ids. Each idea candidate SHALL have a deterministic summarized title
derived from its statement: Markdown table syntax, links, emphasis, code
ticks, ID/priority columns, and normative boilerplate SHALL NOT make the title
unintelligible, and the title SHALL be a concise human-readable phrase bounded
to at most 72 characters. Idea candidates SHALL be ordered deterministically by
their evaluated work order: explicit phase/step/milestone labels take
precedence when present, otherwise dependency stage orders foundation and
legal/constraint work before core simulation and mechanics, then
presentation/content, platform delivery, verification, and documentation
artifacts, with source order of covered document intents breaking ties within
a stage. Candidate ids SHALL be assigned after ordering so `idea-1` is the
first evaluated candidate.

#### Scenario: Every document intent has an atomic idea
- **WHEN** discovery drafts ideas from extracted tangible document intents
- **THEN** every retained tangible document intent is covered by exactly one atomic idea candidate whose intent equals that document intent's statement

#### Scenario: Equivalent duplicate intents share one idea
- **WHEN** two source documents state the same requirement intent, including
  case/punctuation/whitespace variants such as `The system MUST X.` and
  `the system must x`
- **THEN** one idea candidate covers both intent ids and its canonical intent
  statement matches both

#### Scenario: PRD idea titles summarize their statements
- **WHEN** a requirement statement is a Markdown table row containing an ID column and a priority column or a long normative sentence
- **THEN** the drafted idea title is a concise human-readable summary without raw table pipes or truncation fragments

#### Scenario: PRD ideas are ordered by implementation sequence
- **WHEN** a PRD mixes foundational/legal setup, core mechanics, presentation/content, platform delivery, verification, and documentation statements
- **THEN** drafted idea candidates and their promoted tickets are ordered foundation/core before presentation, delivery, verification, and documentation, preserving source order within the same stage

#### Scenario: Explicit phase labels take precedence
- **WHEN** statements carry explicit leading phase, step, or milestone labels
- **THEN** candidates sort by that phase/step/milestone number before stage and source-order tie-breaks

### Requirement: Lean 4 deterministically proves idea intents completely meet document intents

Before any candidate becomes an idea ticket, the system SHALL verify the
discovery against the actual stored source documents using Lean 4. Verification
SHALL recompute the SHA-256 digest of each stored source file, re-extract the
tangible document intents from those actual bytes, and fail closed unless the
re-extraction matches the manifest. Verification SHALL generate a trusted
evidence module binding those actual digests, retained tangible document
intents, and idea candidates, and SHALL kernel-check theorems over that
evidence proving: every retained document intent is covered exactly once,
every idea covers only declared document intents, every idea is non-empty, and
every idea's intent statement canonically matches all document intents it
covers (case/punctuation/whitespace-insensitive token sequence). Canonical
statement-key equality SHALL be checked over an injective, lossless encoding of
the complete canonical token key (not a hash or shortened digest) so benchmarked
kernel reduction stays within the default heartbeat budget. Verification SHALL
also fail closed when a manifest declares more than 512 idea candidates.
Verification SHALL accept success only when the checker emits the discovery
verification marker and every checked theorem depends only on Lean's standard
axioms (`propext`, `Quot.sound`, `Classical.choice`); `sorry`, custom axioms,
mismatches, missing Lean, or timeout SHALL fail closed with a named reason.
Coverage checking SHALL scale linearly with the number of intents and covered
references so discoveries up to the supported intent limit verify within the
verifier deadline.

#### Scenario: Complete coverage proves
- **WHEN** the idea candidates exactly partition the retained tangible document intents and every idea intent matches its covered document statements
- **THEN** Lean kernel-checks every theorem, rejects no axiom, and returns a verified proof result naming the theorems

#### Scenario: Large long-statement discovery verifies without timeout
- **WHEN** a within-bounds discovery has many unique intents with long requirement statements
- **THEN** the generated coverage proof kernel-checks within the default heartbeat budget and verifier deadline without weakening exact canonical statement comparison

#### Scenario: Missing requirement fails proof
- **WHEN** an idea candidate is missing so a retained document intent is uncovered
- **THEN** Lean verification fails closed and the refusal names the uncovered intent

#### Scenario: Invented scope fails proof
- **WHEN** an idea covers an id that is not a declared document intent or its intent statement differs from the covered document intent
- **THEN** Lean verification fails closed and the refusal names the invalid idea or statement mismatch

#### Scenario: Source document tampering fails proof
- **WHEN** a stored source document changes so its digest or re-extracted tangible intents differ from the manifest
- **THEN** verification fails closed before accepting any theorem

#### Scenario: Lean unavailable fails closed
- **WHEN** the configured Lean binary or verifier service is unavailable or exceeds the verification deadline
- **THEN** verification fails closed with a named reason and no idea tickets are created

### Requirement: Verified proof gates human-selected promotion into idea status

The system SHALL store a verified PRD discovery upload as a preview that creates
no idea tickets and no planner triggers synchronously in the upload request.
Atomic idea candidates and their Lean coverage proof SHALL remain the proof
layer; the system SHALL derive deterministic broader ticket groups over those
atomic ideas for promotion. A group SHALL cover every constituent atomic idea
and its document intents exactly once, preserve all member intent statements in
ticket intake, and keep unrelated work stages separate. Promotion SHALL select
whole groups: selecting any member idea promotes the group, selecting no idea
after trimming/deduplication or an unknown idea id SHALL be refused, and a
single request SHALL name at most 32 selected candidates. Groups containing any
already-promoted idea SHALL be skipped idempotently without duplicate tickets
or triggers. Each promoted ticket SHALL carry all member idea intents as its
intake goal, all covered document intent references as intake constraints, a
bounded source excerpt containing the covered intents and nearby context, and
all member acceptance criteria as intake acceptance, SHALL reserve a unique
OpenSpec change id, and SHALL receive a persisted project work-order rank in
the promoted sequence. Promotion SHALL record a legacy anchor `idea_id` plus
the promoted group's `idea_ids` and `group_id`. Only tickets inside the
project's active-ticket window SHALL receive planner triggers; later promoted
tickets wait without triggers. The source excerpt SHALL be built
deterministically from the verified manifest without per-ticket source-file
reads, bounded to a prompt-sized excerpt. When the proof is unverified or
refused, promotion SHALL create no idea tickets and SHALL return a
`prd_discovery` gate refusal with the unmet criteria. The discovery manifest,
stored sources, proof result, and created ticket references SHALL persist under
the project's `openspec/prd-discovery/<discovery-id>/` directory.

#### Scenario: Verified discovery preview creates no tickets

- **WHEN** a PRD upload verifies the coverage proof
- **THEN** the upload response stores the verified manifest and proof with no
  `idea` tickets or planner triggers created and returns an empty
  created-tickets list before background automation runs

#### Scenario: Verified discovery promotes selected ideas

- **WHEN** a client promotes a non-empty selection of at most 32 candidate ids
  from a verified discovery
- **THEN** one `idea` ticket is created per selected group in evaluated work
  order with all member intent statements, covered intent constraints, bounded
  source excerpt, acceptance criteria, reserved change id, and persisted
  work-order rank; the manifest records anchor `idea_id`, `idea_ids`, and
  `group_id`

#### Scenario: Subset promotion leaves unselected candidates unpromoted

- **WHEN** a client selects only a subset of a verified discovery's candidates
- **THEN** every group containing a selected candidate becomes one `idea` ticket
  carrying all its members and groups with no selected candidate remain
  unpromoted until automatic promotion or a later explicit request

#### Scenario: Invalid promotion selection refused

- **WHEN** a promotion request selects no candidates, names an unknown idea id,
  or selects more than 32 candidates
- **THEN** the server refuses with an invalid-input error, creates no tickets
  or triggers, and leaves the manifest promoted set unchanged

#### Scenario: Re-promoting is idempotent

- **WHEN** a client re-promotes candidates that are already recorded as
  promoted, including legacy tickets recorded without group fields
- **THEN** no duplicate tickets or triggers are created and the updated record
  returns the existing created tickets

#### Scenario: Refused proof creates no tickets

- **WHEN** the Lean proof fails, the verifier is unavailable, or a promotion
  targets a discovery whose proof is not verified
- **THEN** no `idea` ticket is created and the API returns a gate refusal naming
  the unmet coverage criteria

#### Scenario: Only earliest promoted ticket is triggered

- **WHEN** multiple groups are promoted in one request or consecutive batches
- **THEN** only tickets inside the project's active-ticket window receive
  planner triggers; later promoted tickets receive none until an active slot
  frees

#### Scenario: Ticket carries bounded source excerpt

- **WHEN** a group covers document intents from one or more source documents
- **THEN** the promoted ticket's intake includes a bounded excerpt naming the
  source filename/locator and statements for all covered intents plus nearby
  context, with every covered intent also present in constraints

### Requirement: PRD discovery API stores and returns discovery results

The server SHALL expose a multipart upload endpoint `POST /api/prd/discovery`
accepting one or more document files and returning a preview discovery record
with sources, document intents, idea candidates, proof result, and an empty
created-tickets list, a retrieval endpoint `GET /api/prd/discovery/{id}` for a
stored discovery, a deletion endpoint
`DELETE /api/prd/discovery/{id}/ideas/{idea_id}` returning the updated
discovery record with the deleted candidate excluded, and a JSON promotion
endpoint `POST /api/prd/discovery/{id}/promote` accepting `{ "idea_ids": […] }`
and returning the updated discovery record with created ticket summaries for
the selected verified candidates. Discoveries SHALL return active idea
candidates in evaluated work order with each candidate exposing its 1-based
work-order rank, dependency stage, and rationale, and SHALL include created
ticket summaries for automatically promoted candidates after background
promotion runs. All endpoints SHALL require a bound factory project and SHALL
reject identifiers or filenames that escape the project discovery directory.

#### Scenario: Upload returns verified preview discovery
- **WHEN** a client posts valid PRD files to the discovery endpoint
- **THEN** the response contains the verified proof and idea candidates in evaluated work order with rank/stage/rationale and no created tickets

#### Scenario: Promotion endpoint creates selected tickets
- **WHEN** a client posts a non-empty `idea_ids` selection to the promotion endpoint for a verified discovery
- **THEN** the response is the updated discovery record with created ticket summaries for the selected candidates

#### Scenario: Deletion endpoint returns updated record
- **WHEN** a client sends `DELETE /api/prd/discovery/{id}/ideas/{idea_id}` for an unpromoted candidate on a verified discovery
- **THEN** the response is the updated discovery record with that candidate and its covered intents omitted

#### Scenario: Stored discovery can be retrieved
- **WHEN** a client requests a previously stored discovery id
- **THEN** the response returns the stored sources, intents, ideas in evaluated order, proof, and created tickets

#### Scenario: Stored discovery reflects deletions
- **WHEN** a client requests a previously stored discovery id after deletion
- **THEN** the response returns sources, active intents, active ideas in evaluated order, proof, and created tickets with deleted candidates absent

#### Scenario: Unsafe discovery id refused
- **WHEN** a client requests a discovery id containing path traversal or separators
- **THEN** the server refuses with an invalid-input error and reads no file outside the discovery directory

### Requirement: Unpromoted PRD discovery intents can be deleted before becoming idea tickets

The system SHALL persist a deletion overlay separate from the proof-bound
manifest partition so an operator can delete idea candidates (and their covered
document intents) before they become idea tickets. Deleted candidates and their
covered document intents SHALL be omitted from returned discovery previews,
derived promotion groups, explicit promotion selections, and automatic
promotion batches, while the stored source bytes, original document intents,
idea candidates, and Lean coverage proof remain intact and re-verifiable.
Deleting an already-deleted candidate SHALL be idempotent. Deleting a candidate
that is already promoted, or whose derived promotion group is already promoted,
SHALL be refused without changing the manifest. Deleting an unknown candidate
SHALL be refused as invalid input, and an unsafe or missing discovery id SHALL
be refused without reading or writing outside the discovery directory.

#### Scenario: Delete removes intent from preview and promotion
- **WHEN** an operator deletes an unpromoted idea candidate from a verified discovery
- **THEN** the returned record omits that candidate and its covered document intents, regroups the remaining active candidates, and creates no ticket

#### Scenario: Deleted intent is never promoted explicitly or automatically
- **WHEN** a deleted candidate id appears in an explicit promotion request or would be selected by automatic promotion
- **THEN** explicit promotion refuses the deleted id and automatic promotion promotes only active candidates, leaving the deleted intent without a ticket

#### Scenario: Deletion keeps the proof valid
- **WHEN** a candidate is deleted from a verified discovery and a remaining active candidate is later promoted
- **THEN** proof re-verification succeeds against the stored sources and the original manifest partition, and the remaining candidate's ticket is created normally

#### Scenario: Deletion is persisted across reloads
- **WHEN** the discovery detail is fetched after deleting a candidate
- **THEN** the deleted candidate and its covered document intents remain absent from the returned preview

#### Scenario: Promoted candidate deletion refused
- **WHEN** an operator attempts to delete a candidate already covered by a promoted ticket or its promoted promotion group
- **THEN** the server refuses with invalid input, leaves the manifest unchanged, and returns no updated record

#### Scenario: Unknown or repeated deletion is safe
- **WHEN** a client deletes an unknown candidate id, deletes the same candidate twice, or targets a missing or unsafe discovery id
- **THEN** unknown or unsafe discovery ids refuse with not found or invalid input, unknown candidates refuse as invalid input, and repeated deletion returns the unchanged discovery record

### Requirement: PRD discovery evaluates deterministic work order

The system SHALL evaluate a deterministic work order for every PRD discovery
manifest, including already-verified manifests created before this change,
without rewriting idea ids or invalidating the Lean coverage proof. Evaluation
SHALL sort candidates by explicit phase/step/milestone labels first, then
dependency stage computed from whole-word evidence in the candidate title and
requirement subject (excluding acceptance, id, and priority columns), then
source order of covered document intents, with deterministic tie-breaks. The
stages SHALL order foundation/constraint work before core simulation/mechanics,
presentation/content, platform delivery, verification, and documentation.
Evaluation SHALL be a pure deterministic function of the manifest: identical
manifests SHALL produce identical ranks, stages, and rationales.

#### Scenario: Existing verified manifest evaluates deterministically
- **WHEN** a stored verified manifest created by an older candidate-ordering heuristic is read or promoted
- **THEN** its candidates are returned and promoted in the evaluated work order with rank, stage, and rationale, while idea ids and proof result stay valid

#### Scenario: Same manifest yields same work order
- **WHEN** work order is evaluated twice for the same manifest
- **THEN** both evaluations return byte-identical rank/stage/rationale lists

#### Scenario: Acceptance text does not misorder candidates
- **WHEN** a requirement's acceptance criteria or cross-references mention tests, presentation, or other later-stage words but its title/requirement subject is core mechanics
- **THEN** the candidate stays in the core stage and is ordered by source order among core work

### Requirement: Verified discoveries auto-promote in controlled batches

The system SHALL automatically promote unpromoted groups from verified PRD
discoveries in the active project without operator selection, in evaluated
work order, in batches whose constituent idea count is at most 32 per
automation pass. Automatic promotion SHALL be queue-aware and backlog-bounded:
it SHALL defer while any broker role consumer has a pending backlog at the
reconcile guard limit and SHALL refill only while the active project has at
most eight unfinished tickets (`done` is finished; all other statuses count as
unfinished). Automatic promotion SHALL record promoted groups/tickets in the
manifest and SHALL skip groups containing already-promoted candidates
idempotently. Any promotion created by automation SHALL obey the same proof
gate, grouped intake construction, work-order ranks, and active-window dispatch
order as explicit promotion.

#### Scenario: Full verified discovery drains automatically
- **WHEN** a verified manifest has more unpromoted groups than fit in a 32-idea batch and the active project has no unfinished tickets
- **THEN** the reconcile automation promotes the next groups in evaluated work order within the 32-idea bound, and subsequent passes promote further batches as earlier tickets finish and the unfinished count falls to at most eight

#### Scenario: Admission control pauses automatic promotion
- **WHEN** the active project has more than eight unfinished tickets
- **THEN** the automation pass promotes no new tickets and waits for earlier tickets to reach `done`

#### Scenario: Broker backlog defers automatic promotion
- **WHEN** any role consumer's pending count is at or above the reconcile pending guard limit
- **THEN** the automation pass creates no tickets until the backlog clears

#### Scenario: Unverified discovery is not auto-promoted
- **WHEN** a stored discovery's proof is absent or not verified
- **THEN** automatic promotion creates no tickets for that discovery

### Requirement: PRD extraction versions filter non-deliverable boilerplate

New PRD uploads SHALL use an incremented extraction version that excludes
glossary term definitions, RFC-2119/meta-language explanations, and
reference-only rows from document intents while preserving concrete
implementable requirements. Stored manifests SHALL record their extraction
version; validation SHALL dispatch re-extraction by that version so existing
version-1 manifests remain verifiable without rewriting, while version-2
uploads cannot silently fall back to accepting boilerplate as ticket intents.

#### Scenario: Glossary and RFC boilerplate excluded from new uploads

- **WHEN** a PRD contains RFC-2119 keyword explanations, glossary term
  definitions, or reference-only table entries alongside implementable
  requirements
- **THEN** version-2 extraction omits the boilerplate intents and retains the
  concrete requirements

#### Scenario: Legacy manifest validation remains reproducible

- **WHEN** the server validates an existing verified manifest created before
  versioned extraction
- **THEN** re-extraction uses version 1 and accepts the stored intents
  unchanged

### Requirement: PRD API exposes deterministic idea groups

The PRD discovery API SHALL expose derived grouped promotion candidates with
deterministic group ids, member idea ids, covered intent ids, acceptance
criteria, work-order metadata, and group assignment on idea/ticket DTOs. The
API SHALL derive the same grouping deterministically for previewed and stored
discoveries without mutating the atomic manifest proof.

#### Scenario: Preview returns groups partitioning all ideas

- **WHEN** a verified discovery is returned by the API
- **THEN** the response includes groups that cover every idea exactly once, each with member idea ids, covered intent ids, acceptance criteria, and rank metadata

#### Scenario: Legacy manifest loads groups deterministically

- **WHEN** an existing verified manifest without stored group fields is read
- **THEN** the server derives the same groups deterministically and preserves compatibility with legacy `created_tickets` records
