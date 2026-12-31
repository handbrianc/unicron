## 1. Extraction and bound changes

- [x] Rewrite line-based extraction into logical blocks: join wrapped paragraphs/list continuations, skip Markdown fences/table delimiters/horizontal rules/headings, recognize Unicode bullets and setext headings.
- [x] Preserve paragraph boundaries in HTML/PDF extraction and mark Word heading paragraphs.
- [x] Raise `MAX_PRD_DOCUMENT_INTENTS` to 2000 and keep named limit refusal tied to the constant.
- [x] Update `strip_list_prefix`/atomization for the new logical blocks without changing explicit/drafting behavior.

## 2. Lean coverage proof scaling

- [x] Update the trusted `Unicron.PrdDiscovery` library predicates to resolve cover ids to numeric intent indexes and check coverage with a linear bitmask scan.
- [x] Update evidence generation to emit resolved cover indexes/statements and set recursion-depth options for large literals; raise proof module options.
- [x] Preserve the six theorem names, checker theorem names, and standard-axiom report behavior.

## 3. Tests and docs

- [x] Add core extraction regression tests (wrapped prose/list continuation, fences, table delimiter, headings, Unicode bullets, HTML/Word headings).
- [x] Add core limit test proving 500+ intents accepted and 2001 refused; add real-Lean test for a larger discovery.
- [x] Update server PRD discovery tests for the 2000 limit and unchanged refusals.
- [x] Update `openspec/specs/prd-discovery/spec.md`, `openspec/config.yaml`, and `README.md` references from 500 to 2000 and extraction/proof behavior.
- [x] Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and `openspec validate improve-prd-intent-extraction --strict`.
