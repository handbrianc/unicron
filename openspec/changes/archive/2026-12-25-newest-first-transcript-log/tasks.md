# Tasks

## 1. UI ordering

- [x] 1.1 Update `normalized_messages` in `crates/server/src/app/board.rs` to sort timed transcript entries newest-first while keeping untimed entries in relative order at the bottom, and update its doc comment.
- [x] 1.2 Update the board unit test for newest-first ordering and blank-row suppression; verify targeted `unicron-server` tests pass.

## 2. Browser coverage

- [x] 2.1 Update transcript E2E assertions in `e2e/tests/board.spec.ts` for newest-first assistant and model-switch locator ordering; run the transcript browser tests if the E2E environment is available.

## 3. Spec, docs, verification, and archive

- [x] 3.1 Update the `kanban-board` spec requirement and scenario for newest-first transcript display, and note the behavior in README baseline guidance if applicable.
- [x] 3.2 Run `openspec validate newest-first-transcript-log --strict`, formatting, linting, and relevant tests; fix failures.
- [x] 3.3 Archive the change to sync the spec delta into `openspec/specs/`, commit on the change branch, push, and open a pull request.
