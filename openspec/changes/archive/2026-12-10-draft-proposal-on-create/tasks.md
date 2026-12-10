# Tasks

## 1. Domain model (unicron-core)

- [x] 1.1 Add `Intake { goal: Option<String>, constraints: Vec<String>, acceptance: Vec<String> }` and `Ticket.intake: Option<Intake>` (all-empty input ⇒ `None`), threading the field through `reassemble`; verify with `cargo test -p unicron-core` (constructor default + reassemble round-trip with and without intake)
- [x] 1.2 Add migration `0003_ticket_intake.sql` (`ALTER TABLE tickets ADD COLUMN intake JSONB NULL`) and thread `intake` through `PgTicketRepository` insert/update/select/`TicketRow`/`reassemble` callers; regenerate committed `.sqlx` metadata against a reachable Postgres; verify with `cargo test -p unicron-core --features postgres` (save/get round-trip with and without intake)

## 2. Creation flow (unicron-server)

- [x] 2.1 Add the slugify + derive helper beside `valid_change_id` in `state/mapping.rs` (de-collision against `openspec/changes/` directories and change ids already linked by tickets) and use it in `create_ticket` when no change id is given; verify with unit tests (slug rules, `-2` suffix on collision, explicit id wins, unchanged validation of explicit ids)
- [x] 2.2 Thread optional intake (goal, constraints, acceptance) through the `create_ticket` server function and the JSON API create endpoint into `AppServices::create_ticket`; verify with `crates/server/tests/api.rs` cases (create with intake persists it; empty change field derives a reserved link in idea; explicit id preserved; form-encoding path still parses)
- [x] 2.3 Expose intake in the drill-down DTO and detail builder; verify with an api test that the detail includes goal, constraints, and acceptance

## 3. Dashboard form and drill-down

- [x] 3.1 Add goal/constraints/acceptance fields to the creation form (`board.rs`, `data-testid="create-goal"` / `create-constraints` / `create-acceptance`), wire them into `create_ticket_action`, keeping the change-id field as the explicit override; verify with a Playwright board test (create with intake → card appears, drill-down shows the intake)
- [x] 3.2 Verify the hydrate/WASM clippy gate and `cargo clippy -p unicron-server` stay green with the new form signals

## 4. Planner context (orchestrator + config)

- [x] 4.1 Extend `build_prompt` with a `## Details and context` section and rewrite the `(Idea, Planner)` arm of `step_ask` to name the write target `openspec/changes/<change_id>/` (proposal.md in INVEST format, task breakdown, supplemental docs); verify with an orchestrator unit test on the built prompt (intake lines and change id present)
- [x] 4.2 Update the planner agent definition in `crates/config/src/agents.rs` to state that deliverables land in `openspec/changes/<id>/`; verify with `cargo test -p unicron-config` and a fresh `unicron init` into a tempdir writing the updated definition

## 5. Link-back and reconciliation

- [x] 5.1 Implement `AppServices::attach_drafted_proposal` (read `proposal.md` + supplemental doc names for the linked change, `attach_openspec`, `derive_ready_inputs`, advance idea → proposed as `Actor::system()`, save + publish) and verify with an in-memory-harness test: idea ticket linked to a change with `proposal.md` under a tempdir project root → status `proposed`, proposal text attached, gatekeeper trigger published
- [x] 5.2 Hook the reconcile skip logic: when the refused gate is the proposal gate and the linked change's `proposal.md` exists on disk, run `attach_drafted_proposal` instead of skipping; verify with an integration test over the in-memory harness and a real runner on `InMemoryWorkQueue` (drive a planner trigger, write the draft into the tempdir change dir as the agent would, run a reconcile tick → proposed + gatekeeper trigger; a no-draft control stays in idea with no second planner trigger)

## 6. Integration, e2e, and docs

- [x] 6.1 Extend `e2e/tests/board.spec.ts` for guided intake on the form and in the drill-down; verify the full board suite passes
- [x] 6.2 Update `README.md` (creation flow: guided intake, reserved change id, automatic draft → proposed) and the `openspec/config.yaml` context block (creation-time drafting decision); verify the described flow matches the implemented behavior
- [x] 6.3 Run the full gate suite: `cargo fmt --check`, `cargo clippy --workspace --all-targets`, `cargo test --workspace`, `openspec validate` — all green
