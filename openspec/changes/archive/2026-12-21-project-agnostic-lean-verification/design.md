# Design

## Context

The live verifier session for ticket `01a2971f-4f79-736c-80ec-d97e32fa44e3`
found `/opt/lean/bin/lean` and `/opt/lean/bin/lake` on `PATH`, but spent turns
searching for `Unicron.Intent` / `UnicronGenerated` in the project and
toolchain before deferring Lean execution to Unicron. Those modules are not
on disk in the project: `crates/core/src/intent_proof.rs` embeds
`Unicron/Intent.lean` with `include_str!`, and the dedicated verifier service
writes it together with the generated evidence and checker into a private
temporary workspace when it verifies a change.

The runtime is already project-agnostic: the verifier service receives the
ticket's project root, accepts it within its mounted allowlist, and supplies
its own Lean toolchain (`UNICRON_LEAN_BIN`) and embedded library. A project
does not need Lean installed, regardless of the project's language or build
system. The remaining gaps are the verifier prompt and the fixed `/projects`
Compose paths.

The Compose `app` service currently mounts the named volume `projects` at
`/projects` and sets `UNICRON_PROJECTS_ROOT: /projects`; `lean-verifier`
mounts the same volume read-only at `/projects` with
`UNICRON_LEAN_VERIFIER_ROOTS: /projects`. The README tells operators who need
a host-visible or path-matched project root to hand-edit both services'
volume entries and root settings.

## Decisions

### D1 — State the project-agnostic Lean contract in the verifier prompt

Append explicit guidance to the verifier branch of
`build_prompt_with_sections` (next to the existing proof-artifact schema):
Lean verification is performed by Unicron's dedicated verifier service for
any project regardless of language or toolchain; the Lean toolchain and
`Unicron.Intent` / `UnicronGenerated` are supplied by Unicron and are not
project dependencies; the agent must not search the project or host toolchain
for `lean`, `lake`, `Unicron.Intent`, or `UnicronGenerated` and must not try
to run Lean itself. The agent writes the three artifacts and ends with its
verdict, and Unicron runs Lean after the step.

### D2 — Keep the runtime and static role definition unchanged

No verifier sandbox or verification semantics change. The canonical library
stays embedded in Unicron and materialized only inside the verifier workspace,
preserving the trust boundary. The static
`.opencode/agents/verifier.md` template is left unchanged because the dynamic
task prompt is always injected and existing project definitions are skipped
when already present, so the task prompt is the reliable project-agnostic
delivery point.

### D3 — Environment-driven Compose projects paths

Both the host source and the container root are Compose-interpolated:

- `UNICRON_PROJECTS_HOST_PATH` chooses the source of the projects mount.
  Unset or empty keeps the named volume `projects`. A path containing `/`
  (an absolute path or a `./` relative path) is parsed by Compose as a bind
  source, so the same host directory is mounted into `app` (writable) and
  `lean-verifier` (read-only).
- `UNICRON_PROJECTS_ROOT` (default `/projects`) is the container mount target
  in both services, the app's `UNICRON_PROJECTS_ROOT`, and the verifier's
  `UNICRON_LEAN_VERIFIER_ROOTS`. The target is the same path in both services,
  so the verifier allowlist always covers the mounted projects root.

Setting both variables to the same absolute host path satisfies the
same-path requirement for host-run OpenCode or project-image OpenCode; setting
only the host path exposes projects on the host while containers keep
`/projects`.

Alternatives rejected:

- Require editing `docker-compose.yml` per host path: duplicates the
  deployment knob in two services and drifts.
- Make the host path required with no default: breaks the existing
  out-of-the-box `docker compose up -d` flow that uses a named volume.
- Use a separate override file for bind mounts: operators would still have to
  synchronize root and mount entries with `docker-compose.yml`.

### D4 — Verify through prompt tests, Compose config checks, and spec deltas

Extend the runner prompt tests to assert the project-agnostic Lean guidance
appears in every verifier prompt and not in other roles' prompts. Validate
`docker compose config` with defaults, an absolute host path, a relative host
path, and a custom root path. Add spec deltas for `agent-orchestration`
(prompt contract), `intent-proof` (project-agnostic verification guarantee),
and `factory-configuration` (environment-driven projects paths), and update
the README and `openspec/config.yaml` baseline notes.
