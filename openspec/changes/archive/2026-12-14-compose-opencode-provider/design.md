# Design

## Context

The Compose `app` container runs `unicron serve`, which spawns `opencode serve`
(on `http://0.0.0.0:4096` in-container) when nothing answers at
`OPENCODE_BASE_URL`. That OpenCode reads its global config from
`$XDG_CONFIG_HOME/opencode` → `/root/.config/opencode/opencode.json` (the image
has no `USER` directive, so it runs as root) — plus `/etc/opencode` and any
`opencode.json` in the session's location directory. None of those exist in the
image or in dashboard-created factory projects (which hold only an empty
`openspec/` root and role agent definitions). See proposal.md — Why for the
incident this caused.

The fix is operator-owned configuration, applied where the deployment runs; the
repo's job is to document it where operators will look.

## Goals / Non-Goals

**Goals:**

- An operator setting `UNICRON_DEFAULT_MODEL` to a gateway model can find, in
  the README, exactly how to give the containerized OpenCode its provider
  configuration — file shape, mount path, and a working
  `docker-compose.override.yml` example.
- The failure signature (`Model unavailable: <provider>/<model>` appearing as
  `run errored` on every attempt, then escalation) is documented so the next
  occurrence is diagnosable in seconds.
- The trap is visible at the knob itself: a pointer comment on the
  `UNICRON_DEFAULT_MODEL` entry in `docker-compose.yml`.

**Non-Goals:**

- No change to the Dockerfile, the baked `unicron.toml`, or the baked
  credential-free default (out-of-the-box Compose operation is preserved).
- No baking of gateway URLs or API keys into the image or repo — the provider
  config carries a credential and an operator-specific endpoint, so it stays
  outside the repo, mounted read-only.
- No unicron code changes: passing the configured model through is already
  correct; OpenCode's provider lookup is the deployment's configuration concern.
- No automatic provider discovery by unicron (OpenCode exposes no model
  registry over its API to resolve a bare model id against; a bare
  `GLM-5.3-Flash` default would fail identically with
  `Model unavailable: /GLM-5.3-Flash` — verified against a live OpenCode).

## Decisions

- **D1 — Document a bind-mount of a provider-only config at the root-user
  global path.** The container runs as root, so
  `/root/.config/opencode/opencode.json` is the standard global config
  location; a read-only bind-mount through `docker-compose.override.yml`
  (compose reads it automatically) requires no image change and no env-var
  plumbing. Alternative considered: `OPENCODE_CONFIG` pointing at a mounted
  file — works, but is an extra indirection with no benefit over the standard
  path, and the standard path keeps the mounted file discoverable with
  `docker compose exec app cat`. Another alternative, baking the config into
  the image, is rejected: the endpoint and API key are deployment-specific and
  must not enter the repo.
- **D2 — Ignore `docker-compose.override.yml` in `.gitignore`.** Compose reads
  it implicitly, it carries operator-local paths/secrets, and
  `unicron.toml`/`.env` are already ignored for the same reason. Alternative:
  commit a template override with placeholders — rejected; two sources for the
  same file invites drift, and the README example is the template.
- **D3 — Docs live next to the existing default-model paragraph.** The README
  paragraph on `UNICRON_DEFAULT_MODEL` (lines ~75–82) already explains the
  provider-configuration prerequisite for host-run instances; the compose note
  extends it with the container-specific mount recipe rather than opening a new
  top-level section.

## Risks / Trade-offs

- [An operator mounts a config that overrides more than providers (agents,
  MCPs) and changes the containerized OpenCode's behavior unexpectedly] → The
  README example ships a provider-only file and says to keep it minimal.
- [The container cannot resolve the gateway hostname (DNS)] → The README note
  includes a one-line check (`docker compose exec app getent hosts <host>`);
  Docker's embedded DNS forwards to the host's resolvers, which resolved it in
  the verified incident fix.
- [Compose merges `volumes` lists additively, so the override only adds the
  mount] → Desired; documented as such (no need to restate the `projects`
  mount).
- [Docs drift from OpenCode's config schema] → The example references the
  published `https://opencode.ai/config.json` schema and the same provider
  block shape the host config already uses in production.

## Migration Plan

Docs-only: merge and read. Operators with the failing deployment apply the
README recipe (write the config file, add the override, `docker compose up -d`)
— no rebuild needed (`docker compose up -d` reuses the built image; the bind
mount lands on container recreate). Rollback: delete the override, run
`docker compose up -d app` to recreate the container without the mount, then
delete the mounted file.

## Open Questions

(none)
