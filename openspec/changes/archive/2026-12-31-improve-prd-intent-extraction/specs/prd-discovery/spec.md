# prd-discovery Delta

## MODIFIED Requirements

### Requirement: PRD discovery intake accepts the supported document formats

The system SHALL accept uploaded PRD documents in Markdown (`.md`, `.markdown`),
PDF (`.pdf`), Word (`.docx`), PowerPoint (`.pptx`), Excel (`.xlsx`), draw.io
(`.drawio`), web (`.html`, `.htm`, `.xhtml`), and XML (`.xml`) formats,
SHALL extract normalised text from each accepted document, and SHALL record
the original filename, detected format, and SHA-256 digest of the actual
uploaded bytes. The system SHALL reject an empty upload, an unsupported
extension, an empty file, an over-limit file set (more than 20 files, more
than 20 MiB per file, more than 64 MiB total, or more than 2000 extracted
intents), or a corrupt/unreadable document with a named refusal, before
creating any idea ticket.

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

#### Scenario: Large discovery under the raised bound is accepted
- **WHEN** an upload extracts 1809 document intents (within the 2000-intent limit)
- **THEN** discovery accepts the upload, verifies the coverage proof, and promotes the drafted ideas

### Requirement: Document requirement intents are extracted deterministically

The system SHALL extract atomic document intents from each uploaded PRD,
each carrying a stable id, source document id, source locator, and statement.
XML requirement/intent/story/feature/capability elements SHALL drive the XML
intent set when present; draw.io node labels SHALL be intents. Markdown and
extracted office/web/PDF text SHALL be reconstructed into logical blocks
before atomization: wrapped paragraph and list-continuation lines SHALL join
into one statement, blank lines SHALL keep paragraphs separate, Markdown fences,
table delimiter rows, horizontal rules, and document headings SHALL NOT become
intents, and atomization SHALL select normative statements, list/table rows,
and non-empty paragraphs while recognising common bullet markers. The same
bytes and filenames SHALL produce the same intent ids, locators, and statements.

#### Scenario: Same bytes produce identical intents
- **WHEN** the same PRD documents are extracted twice
- **THEN** both runs produce byte-identical document intent lists

#### Scenario: XML requirement elements drive intents
- **WHEN** an XML PRD contains `<requirement>` elements
- **THEN** each requirement element becomes a document intent with its element locator and statement

#### Scenario: Wrapped prose is one intent
- **WHEN** a Markdown requirement is hard-wrapped across multiple lines
- **THEN** the lines join into one atomic document intent rather than one intent per visual line

#### Scenario: Structural noise is excluded
- **WHEN** a Markdown PRD contains fenced code blocks, table delimiter rows, horizontal rules, and headings
- **THEN** those structural lines do not become document intents while surrounding requirement text is preserved

### Requirement: Lean 4 deterministically proves idea intents completely meet document intents

Before any candidate becomes an idea ticket, the system SHALL verify the
discovery against the actual stored source documents using Lean 4. Verification
SHALL recompute the SHA-256 digest of each stored source file, re-extract the
document intents from those actual bytes, and fail closed unless the
re-extraction matches the manifest. Verification SHALL generate a trusted
evidence module binding those actual digests, document intents, and idea
candidates, and SHALL kernel-check theorems over that evidence proving: every
document intent is covered exactly once, every idea covers only declared
document intents, every idea is non-empty, and every idea's intent statement
matches all document intents it covers. Verification SHALL accept success only
when the checker emits the discovery verification marker and every checked
theorem depends only on Lean's standard axioms (`propext`, `Quot.sound`,
`Classical.choice`); `sorry`, custom axioms, mismatches, missing Lean, or
timeout SHALL fail closed with a named reason. Coverage checking SHALL scale
linearly with the number of intents and covered references so discoveries up to
the supported intent limit verify within the verifier deadline.

#### Scenario: Complete coverage proves
- **WHEN** the idea candidates exactly partition the re-extracted document intents and every idea intent matches its covered document statements
- **THEN** Lean kernel-checks every theorem, rejects no axiom, and returns a verified proof result naming the theorems

#### Scenario: Missing requirement fails proof
- **WHEN** an idea candidate is missing so a document intent is uncovered
- **THEN** Lean verification fails closed and the refusal names the uncovered intent

#### Scenario: Invented scope fails proof
- **WHEN** an idea covers an id that is not a declared document intent or its intent statement differs from the covered document intent
- **THEN** Lean verification fails closed and the refusal names the invalid idea or statement mismatch

#### Scenario: Source document tampering fails proof
- **WHEN** a stored source document changes so its digest or re-extracted intents differ from the manifest
- **THEN** verification fails closed before accepting any theorem

#### Scenario: Lean unavailable fails closed
- **WHEN** the configured Lean binary or verifier service is unavailable or exceeds the verification deadline
- **THEN** verification fails closed with a named reason and no idea tickets are created
