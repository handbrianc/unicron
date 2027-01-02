# prd-discovery delta

## MODIFIED Requirements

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

## ADDED Requirements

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
