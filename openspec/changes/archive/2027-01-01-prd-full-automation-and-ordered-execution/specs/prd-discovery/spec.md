# prd-discovery delta

## MODIFIED Requirements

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

### Requirement: Verified proof gates human-selected promotion into idea status

The system SHALL store a verified PRD discovery upload as a preview that creates
no idea tickets and no planner triggers synchronously in the upload request.
The system SHALL promote idea candidates to tickets in `idea` status through an
explicit promotion request from a verified discovery and through the automatic
promotion pass defined below, selecting only candidates recorded in the
manifest: explicit selections SHALL be non-empty after trimming and
deduplicating, every selected id SHALL exist in the manifest, and a single
request SHALL select at most 32 candidates. Selected candidates SHALL be
promoted in evaluated work order, and candidates already recorded as promoted
SHALL be skipped idempotently without creating duplicate tickets or triggers.
Each promoted ticket SHALL carry the idea intent as its intake goal, the
covered document intent references as intake constraints, a bounded source
excerpt containing the exact covered intents and nearby source context as
intake source excerpt, and the idea acceptance criteria as intake acceptance,
SHALL reserve a unique OpenSpec change id, and SHALL receive a persisted
project work-order rank in the promoted sequence. Only the earliest unfinished
ticket in the project's work order SHALL receive a planner trigger; later
promoted tickets SHALL wait in `idea` status without triggers until earlier
tickets finish. The source excerpt SHALL be built deterministically from the
verified manifest without per-ticket source-file reads, bounded to a
prompt-sized excerpt. When the proof is unverified or refused, promotion SHALL
create no idea tickets and SHALL return a `prd_discovery` gate refusal with the
unmet criteria. The discovery manifest, stored sources, proof result, and
created ticket references SHALL persist under the project's
`openspec/prd-discovery/<discovery-id>/` directory.

#### Scenario: Verified discovery preview creates no tickets

- **WHEN** a PRD upload verifies the coverage proof
- **THEN** the upload response stores the verified manifest and proof with no
  `idea` tickets or planner triggers created and returns an empty
  created-tickets list before background automation runs

#### Scenario: Verified discovery promotes selected ideas

- **WHEN** a client promotes a non-empty selection of at most 32 candidate ids
  from a verified discovery
- **THEN** one `idea` ticket is created per selected candidate in evaluated
  work order with the intent goal, covered intent constraints, bounded source
  excerpt, acceptance criteria, reserved change id, and a persisted work-order
  rank, and the manifest records the created tickets

#### Scenario: Subset promotion leaves unselected candidates unpromoted

- **WHEN** a client selects only a subset of a verified discovery's candidates
- **THEN** only the selected candidates become `idea` tickets in that request
  and unselected candidates remain unpromoted until automatic promotion or a
  later explicit request

#### Scenario: Invalid promotion selection refused

- **WHEN** a promotion request selects no candidates, names an unknown idea id,
  or selects more than 32 candidates
- **THEN** the server refuses with an invalid-input error, creates no tickets
  or triggers, and leaves the manifest promoted set unchanged

#### Scenario: Re-promoting is idempotent

- **WHEN** a client re-promotes candidates that are already recorded as
  promoted
- **THEN** no duplicate tickets or triggers are created and the updated record
  returns the existing created tickets

#### Scenario: Refused proof creates no tickets

- **WHEN** the Lean proof fails, the verifier is unavailable, or a promotion
  targets a discovery whose proof is not verified
- **THEN** no `idea` ticket is created and the API returns a gate refusal naming
  the unmet coverage criteria

#### Scenario: Only earliest promoted ticket is triggered

- **WHEN** multiple candidates are promoted in one request or in consecutive
  batches
- **THEN** only the earliest unfinished ticket in the project work order is
  sent a planner trigger; later promoted tickets create no planner trigger
  until every earlier ticket is `done`

#### Scenario: Ticket carries bounded source excerpt

- **WHEN** a candidate covers one or more document intents from a source
  document
- **THEN** the promoted ticket's intake includes a bounded excerpt naming the
  source filename/locator and statement for the covered intents plus nearby
  context from the same source

### Requirement: PRD discovery API stores and returns discovery results

The server SHALL expose a multipart upload endpoint `POST /api/prd/discovery`
accepting one or more document files and returning a preview discovery record
with sources, document intents, idea candidates, proof result, and an empty
created-tickets list, a retrieval endpoint `GET /api/prd/discovery/{id}` for a
stored discovery, and a JSON promotion endpoint
`POST /api/prd/discovery/{id}/promote` accepting `{ "idea_ids": […] }` and
returning the updated discovery record with created ticket summaries for the
selected verified candidates. Discoveries SHALL return idea candidates in
evaluated work order with each candidate exposing its 1-based work-order rank,
dependency stage, and rationale, and SHALL include created ticket summaries for
automatically promoted candidates after background promotion runs. All three
endpoints SHALL require a bound factory project and SHALL reject identifiers or
filenames that escape the project discovery directory.

#### Scenario: Upload returns verified preview discovery
- **WHEN** a client posts valid PRD files to the discovery endpoint
- **THEN** the response contains the verified proof and idea candidates in evaluated work order with rank/stage/rationale and no created tickets

#### Scenario: Promotion endpoint creates selected tickets
- **WHEN** a client posts a non-empty `idea_ids` selection to the promotion endpoint for a verified discovery
- **THEN** the response is the updated discovery record with created ticket summaries for the selected candidates

#### Scenario: Stored discovery can be retrieved
- **WHEN** a client requests a previously stored discovery id
- **THEN** the response returns the stored sources, intents, ideas in evaluated order, proof, and created tickets

#### Scenario: Unsafe discovery id refused
- **WHEN** a client requests a discovery id containing path traversal or separators
- **THEN** the server refuses with an invalid-input error and reads no file outside the discovery directory

## ADDED Requirements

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

The system SHALL automatically promote unpromoted candidates of verified PRD
discoveries in the active project without operator selection, in evaluated
work order, in batches of at most 32 candidates per automation pass. Automatic
promotion SHALL be queue-aware and backlog-bounded: it SHALL defer while any
broker role consumer has a pending backlog at the reconcile guard limit and
SHALL refill only while the active project has at most eight unfinished tickets
(`done` is finished; all other statuses count as unfinished). Automatic
promotion SHALL record promoted candidates in the manifest and SHALL skip
already-promoted candidates idempotently. Any promotion created by automation
SHALL obey the same proof gate, ticket intake construction, work-order ranks,
and strict dispatch order as explicit promotion.

#### Scenario: Full verified discovery drains automatically
- **WHEN** a verified manifest has more than 32 unpromoted candidates and the active project has no unfinished tickets
- **THEN** the reconcile automation promotes the next 32 candidates in evaluated work order, and subsequent passes promote further batches as earlier tickets finish and the unfinished count falls to at most eight

#### Scenario: Admission control pauses automatic promotion
- **WHEN** the active project has more than eight unfinished tickets
- **THEN** the automation pass promotes no new tickets and waits for earlier tickets to reach `done`

#### Scenario: Broker backlog defers automatic promotion
- **WHEN** any role consumer's pending count is at or above the reconcile pending guard limit
- **THEN** the automation pass creates no tickets until the backlog clears

#### Scenario: Unverified discovery is not auto-promoted
- **WHEN** a stored discovery's proof is absent or not verified
- **THEN** automatic promotion creates no tickets for that discovery
