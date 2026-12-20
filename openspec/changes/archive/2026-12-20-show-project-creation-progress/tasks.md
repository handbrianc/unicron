# Tasks

## 1. Server progress payload

- [x] 1.1 Add `ProjectCreationProgress { name, step, active }` and
      `BoardData.project_creation` (serde default) in `dto.rs`.
- [x] 1.2 Add bootstrap marker helpers deriving the pending project creation
      step, and use the shared marker-prefix helper in `create_project`.
- [x] 1.3 Populate `BoardData.project_creation` in `AppServices::board` from
      the pending marker and `binding_lock`; keep `None` when no marker is
      pending.
- [x] 1.4 Unit tests for step derivation across every marker transition and
      server integration tests for active vs paused progress and clearing.

## 2. Board UI

- [x] 2.1 Render a visible project-creation status panel with spinner,
      project name, mapped step copy, `/init` duration hint, and paused/resume
      copy when no request is active; keep controls disabled while pending.
- [x] 2.2 Poll `get_board` while creation is pending or progress is present,
      refetch on completion/failure, and ensure the panel clears.
- [x] 2.3 Style the panel consistent with the board CSS, responsive and
      respecting reduced-motion preferences.

## 3. Verification

- [x] 3.1 `cargo test -p unicron-server` and focused UI/e2e checks.
- [x] 3.2 Add Playwright coverage for pending progress display and step copy.
