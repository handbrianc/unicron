# Design

## Progress source

Project creation already writes a sibling marker
`<projects_root>/.unicron-creation-pending-<name>` before scaffolding and
removes it only after persistence and binding. Bootstrap markers on disk
(`.git`, `openspec/config.yaml`, non-empty `AGENTS.md`, CodeGraph MCP config
and AGENTS block, `oh-my-opencode-slim` plugin registration, `.codegraph/`)
already identify every completed step, and `AppServices.binding_lock` is held
for the lifetime of `create_project`.

`BoardData.project_creation: Option<ProjectCreationProgress>` is derived on
each board read:

- `name`: suffix of the pending marker found in `projects_root`;
- `step`: first missing bootstrap marker in dependency order (`preparing`,
  `openspec_init`, `opencode_init`, `codegraph_setup`,
  `oh_my_opencode_slim`, `codegraph_index`, `finalizing`);
- `active`: whether `binding_lock` is currently held.

No extra state is persisted and a page reload recovers the current step. If
the request was aborted, its lock guard drops, `active` becomes false, and the
UI shows the paused-at-step message.

## Payload compatibility

`project_creation` is `#[serde(default)]` so older payloads still decode.
No new API endpoint is added; both `/api/board` and the `get_board` server
function carry the progress.

## UI behavior

The board island keeps its existing local pending state for immediate
feedback before the first poll response, renders a status panel with the
current step label, and polls `get_board` while creation is pending or a
`project_creation` entry is present. The existing SSE subscription continues
to refetch the board as well. The status panel clears when the create call
settles and the board refetches.

Step labels and the `/init` duration hint live in the UI so the server sends
stable step codes only. The panel uses `role="status"` and polite live
updates for accessibility.
