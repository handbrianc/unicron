# prd-discovery Delta

## MODIFIED Requirements

### Requirement: Discovery drafts atomic idea candidates under bestpractices guidance

The discovery process SHALL apply the bestpractices requirements-to-epics and
story-mapping guidance and SHALL build atomic idea candidates that cover the
extracted document intents: each candidate SHALL represent one independently
deliverable outcome with non-empty intent text, SHALL map only to declared
document intent ids, SHALL have a non-empty covered intent set, and SHALL
carry an intent statement equal to every covered document intent statement.
Every document intent SHALL be covered by exactly one idea candidate. The
manifest SHALL record the applied bestpractices guideline document ids. Each
idea candidate SHALL have a deterministic summarized title derived from its
statement: Markdown table syntax, links, emphasis, code ticks, ID/priority
columns, and normative boilerplate SHALL NOT make the title unintelligible,
and the title SHALL be a concise human-readable phrase bounded to at most 72
characters. Idea candidates SHALL be ordered deterministically in
implementation order, honoring explicit phase/step labels when present and
otherwise placing foundation/core work before presentation, content,
verification, and documentation artifacts, preserving source order within a
band.

#### Scenario: Every document intent has an atomic idea
- **WHEN** discovery drafts ideas from extracted document intents
- **THEN** each document intent is covered by exactly one atomic idea candidate whose intent equals that document intent's statement

#### Scenario: Equivalent duplicate intents share one idea
- **WHEN** two source documents state the same normalised requirement intent
- **THEN** one idea candidate covers both intent ids and its intent statement matches both

#### Scenario: PRD idea titles summarize their statements
- **WHEN** a requirement statement is a Markdown table row containing an ID column and a priority column or a long normative sentence
- **THEN** the drafted idea title is a concise human-readable summary without raw table pipes or truncation fragments

#### Scenario: PRD ideas are ordered by implementation sequence
- **WHEN** a PRD mixes foundational setup, core logic, UI, and documentation statements
- **THEN** drafted idea candidates and their promoted tickets are ordered with foundational and core ideas before presentation and documentation ideas while preserving source order within a band
