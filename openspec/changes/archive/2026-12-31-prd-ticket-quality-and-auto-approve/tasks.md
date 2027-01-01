# Tasks

## 1. Proposal auto-approval setting

- [x] 1.1 Add migration `0012` for `factory_state.auto_approve_proposals` with default false.
- [x] 1.2 Extend core `FactoryStateStore` and in-memory/Postgres implementations for reading/writing the flag.
- [x] 1.3 Add `Ticket::approve_proposal_automatically` with a system actor audit event.
- [x] 1.4 Expose settings DTO, board field, API routes, and server function for the toggle.
- [x] 1.5 Apply auto-approval on proposal creation/attachment, toggle-on sweep (including blocked proposal approval resume), and reconcile safety net; keep manual approval when off.
- [x] 1.6 Add dashboard toggle with accessible pressed state and hydration action.
- [x] 1.7 Add core/server tests for persistence default/roundtrip, auto-approval on/off paths, blocked sweep, and UI markup.

## 2. PRD ticket title summarization

- [x] 2.1 Implement deterministic title summarization that strips Markdown table/link/emphasis/code noise, IDs/priorities, and normative boilerplate and bounds the title.
- [x] 2.2 Add unit tests for realistic table rows, long requirements, Markdown links, and fallback titles.

## 3. PRD ticket implementation ordering

- [x] 3.1 Implement deterministic implementation-band and explicit-phase ordering over drafted ideas.
- [x] 3.2 Assign idea ids and manifest order after ordering, and add tests proving stable implementation sequence and promotion order.

## 4. Verification and documentation

- [x] 4.1 Update `README.md` and `openspec/config.yaml` with the auto-approve toggle and PRD title/order behavior.
- [x] 4.2 Run `cargo fmt --all -- --check`, workspace clippy, full workspace tests, and `openspec validate --strict`.
- [x] 4.3 Verify real Lean proof still passes on an ordered/titled PRD and deploy the rebuilt app.
