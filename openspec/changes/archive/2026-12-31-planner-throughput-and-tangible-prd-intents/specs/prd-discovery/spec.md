# prd-discovery delta

## MODIFIED Requirements

### Requirement: Document requirement intents are extracted deterministically

The system SHALL extract atomic document intents from each uploaded PRD,
each carrying a stable id, source document id, source locator, and statement,
and SHALL retain only intents that would result in a tangible outcome
(application code, test code, documentation, application assets, or concrete
configuration/schema/API/UI/data artifacts). Metadata, navigation, table
headers, document-meta prose, narrative/descriptive statements, and purely
aspirational or experiential statements with no concrete deliverable SHALL be
excluded. XML requirement/intent/story/feature/capability elements SHALL drive
the XML intent set when present; draw.io node labels SHALL be intents.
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
SHALL carry an intent statement equal to every covered document intent
statement. Every retained document intent SHALL be covered by exactly one idea
candidate. The manifest SHALL record the applied bestpractices guideline
document ids. Each idea candidate SHALL have a deterministic summarized title
derived from its statement: Markdown table syntax, links, emphasis, code
ticks, ID/priority columns, and normative boilerplate SHALL NOT make the title
unintelligible, and the title SHALL be a concise human-readable phrase bounded
to at most 72 characters. Idea candidates SHALL be ordered deterministically in
implementation order, honoring explicit phase/step labels when present and
otherwise placing foundation/core work before presentation, content,
verification, and documentation artifacts, preserving source order within a
band.

#### Scenario: Every document intent has an atomic idea
- **WHEN** discovery drafts ideas from extracted tangible document intents
- **THEN** every retained tangible document intent is covered by exactly one atomic idea candidate whose intent equals that document intent's statement

#### Scenario: Equivalent duplicate intents share one idea
- **WHEN** two source documents state the same normalised requirement intent
- **THEN** one idea candidate covers both intent ids and its intent statement matches both

#### Scenario: PRD idea titles summarize their statements
- **WHEN** a requirement statement is a Markdown table row containing an ID column and a priority column or a long normative sentence
- **THEN** the drafted idea title is a concise human-readable summary without raw table pipes or truncation fragments

#### Scenario: PRD ideas are ordered by implementation sequence
- **WHEN** a PRD mixes foundational setup, core logic, UI, and documentation statements
- **THEN** drafted idea candidates and their promoted tickets are ordered with foundational and core ideas before presentation and documentation ideas while preserving source order within a band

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
every idea's intent statement matches all document intents it covers.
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
