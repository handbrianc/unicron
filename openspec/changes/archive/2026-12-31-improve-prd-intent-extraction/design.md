## Context

PRD discovery extracts deterministic requirement intent atoms from uploaded
documents, drafts atomic ideas, and proves coverage in Lean before promotion.
Three extraction/materialization details caused the reported failure:

1. `line_blocks` in `crates/core/src/prd_discovery.rs` emits one block per
   non-empty visual line. Markdown wrapped paragraphs, list continuations, HTML
   blocks, and PDF lines therefore became fragments; table delimiter rows and
   fenced code lines were also eligible intents.
2. `atomize_blocks` treats every list/table row as an intent unconditionally, so
   structural lines become full intents even when normative requirements exist.
3. The Lean library checks coverage by nested `List.all`/`List.any` scans over
   string ids and statements. `by decide` compiled 100 intents in ~20s and
   failed at 200 intents on Lean's heartbeat limit, so the old 500 bound was
   already beyond practical proof capacity.

## Goals

- Keep deterministic extraction and the same manifest schema/idea drafting.
- Drastically reduce noise intents from documents with wrapped prose, tables,
  code samples, and headings without dropping substantive requirement text.
- Support a 2000-intent upload bound with kernel verification inside the
  existing 120-second verifier deadline and default heartbeat budget.

## Decisions

### Logical line-block reconstruction

Replace the one-line-per-block behavior of `line_blocks` with a small state
machine over document lines:

- Blank lines delimit paragraphs. Consecutive non-blank, non-block lines are
  joined with whitespace into one block whose locator names the starting line.
- List items start new blocks; indented/non-list continuation lines append to
  the open list item. Recognise `-`, `*`, `+`, `•`, `‣`, `◦`, `▪`, `–`, `—`,
  and numbered `N.`/`N)` markers. Existing `strip_list_prefix` keeps stripping
  the marker when atomizing.
- Rows containing `|` remain individual row blocks (preserving the existing
  `Owner | Scope` behavior) except pure Markdown table delimiter rows
  (`| --- | :---: |`), which are skipped.
- Markdown ATX headings (`#` followed by whitespace) and setext headings
  (a paragraph followed by `===`/`---`) become `heading` blocks and are
  excluded from intents, matching existing ATX behavior.
- In Markdown, fenced code blocks between ``` / ~~~ fences are skipped from
  blocks (the raw `ExtractedDocument.text` remains available). Horizontal-rule
  lines are skipped.
- HTML extraction emits heading markers and paragraph breaks so the same
  logical-block pass skips headings and keeps separate paragraphs separate.
  PDF extraction preserves blank lines when available so paragraphs remain
  separate while wrapped lines within a paragraph join. Word paragraph parsing
  marks paragraphs carrying heading/title styles as headings so slide/document
  section titles are skipped.

Atomization keeps its selection order unchanged: explicit requirements, then
list/table rows and normative sentences, then fallback units. The new
`atomize_blocks` behavior only sees cleaner, logical blocks.

### Intent bound

Raise `MAX_PRD_DOCUMENT_INTENTS` from 500 to 2000. Error text uses the constant,
so the named refusal automatically reports the new bound. Spec, config context,
and README values update together.

### Linearisable Lean coverage evidence

Retain the existing six theorem names and proof lines
(`... := by decide`) so checker/theorem contracts do not change. Change the
expression layout inside the trusted library and evidence generator:

- Each generated `IdeaIntent` keeps the original string `covers` for binding
  and adds `coverIndexes : List Nat`, `coverStatementIds : List Nat`, and
  `statementId : Nat` resolved once from the manifest's document intents. Every
  distinct non-empty statement string receives a deterministic numeric id
  starting at 1 (empty string is 0) shared by intents and ideas. Unknown cover
  ids resolve to an out-of-range index (`documentIntents.length`) and statement
  id 0, so the kernel predicates catch them.
- `allCoversKnown` checks every cover index is below the intent count (linear).
- `allIdeaIntentsMatchDocuments` checks cover-statement-id length equals cover
  indexes length, the idea statement id is non-zero, and every covered
  statement id equals the idea statement id (linear numeric comparison over
  covers). Numeric ids avoid kernel reduction of full `String` equality over
  every cover, which exhausted Lean's heartbeat budget on real large PRDs even
  though coverage itself was linear.
- `allDocumentIntentsCovered` and `allDocumentIntentsCoveredExactlyOnce` fold a
  numeric bitmask over all cover indexes. `pow2`/`testBit` arithmetic over
  `Nat` avoids unavailable bitwise primitives; duplicates or out-of-range
  indexes clear the scan's validity flag. Coverage masks bits for exactly the
  number of document intents.
- Generated evidence sets `maxRecDepth` large enough for multi-thousand-element
  list literals, and proof modules raise `maxRecDepth` and exponentiation
  threshold so Lean elaborates and kernel-checks large lists without warnings.
- `generate_prd_evidence_module` uses the validated intent list passed to it
  (the same list re-extracted from actual stored bytes) to build the resolved
  covers, keeping evidence bound to actual sources.

## Risks / Trade-offs

- The evidence representation duplicates resolved covers/statements alongside
  manifest ids; evidence module size grows linearly. This is acceptable and
  remains bounded by the 2000-intent cap.
- Logical block joining changes locators to the first line of a joined block
  and merges hard-wrapped paragraphs; existing locator tests only require `:L`
  line locators and determinism, which are preserved.
- HTML heading markers change the normalized text slightly (`# ` prefix for
  headings); intent extraction excludes headings. Existing content checks
  remain satisfied.
- 2000 is chosen so a 1809-intent legitimate document fits while proven Lean
  check time (~36s on the verifier for 1809 in local benchmarks) stays within
  the 120-second timeout; higher bounds could approach timeout and should not
  be raised without re-benchmarking.

## Testing

- Core extraction tests: wrapped Markdown paragraphs/list items merge; fenced
  code, table separators, headings, and horizontal rules are skipped; Unicode
  bullets and setext headings handled; HTML/PDF/Word logical blocks preserved.
- Core limit test: a discovery at 500+ intents (for example 600) now succeeds;
  exceeding 2000 refuses with the named limit; existing file/total bounds
  remain.
- Core Lean module test: evidence contains resolved cover indexes/statements,
  and a generated discovery with a few hundred/1809 intents passes the real
  verifier when Lean is available; module structural tests remain valid.
- Server PRD discovery integration tests: uploads still verify/promote and
  refusal messaging reports 2000.
- Existing fmt/clippy/workspace tests and OpenSpec validation.
