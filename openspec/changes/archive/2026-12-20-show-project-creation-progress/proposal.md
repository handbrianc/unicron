# Proposal

## Why

Creating a project runs a multi-step bootstrap, including an OpenCode `/init`
turn that can take one to several minutes. The dashboard currently only
disables the submit button, so the operator sees no sign that work is underway,
no indication of the current step, and may reload or retry while the server is
still bootstrapping.

## What Changes

- The board payload carries the in-flight project-creation progress: project
  name, current bootstrap step, and whether an active create request is driving
  it.
- While project creation runs, the dashboard renders a visible status panel
  showing that creation is underway for the named project and which step is
  executing (preparing files, OpenSpec init, OpenCode `/init`, CodeGraph,
  plugin registration, indexing, binding), with a hint that `/init` can take a
  few minutes.
- The board polls for progress while creation is pending so the step updates
  as the server advances and clears once creation succeeds or fails.
- A pending folder left behind without an active request is shown as paused at
  its current step with guidance to submit the same name again to resume.
- Project-creation progress is derived from the existing pending marker and
  bootstrap markers on disk plus the creation lock, so it also survives a page
  reload and requires no new persistent table.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `kanban-board`: the board shows project-creation progress while creation is
  underway.

## Impact

- Server: `BoardData` DTO, board read path, bootstrap marker helpers, server
  tests and Playwright board suite.
- UI: create-project form area in the board island and its CSS; no new
  endpoints or database migrations.
