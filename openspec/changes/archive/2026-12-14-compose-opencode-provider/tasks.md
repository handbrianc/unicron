# Tasks

## 1. README deployment note

- [x] 1.1 In `README.md`, directly after the default-model paragraph (the one ending "…runs out of the box."), add a short note: when `UNICRON_DEFAULT_MODEL` (or `[defaults] model`) names a gateway model, the Compose `app` container's OpenCode needs that provider configured — write a provider-only `opencode.json` outside the repo, bind-mount it read-only at `/root/.config/opencode/opencode.json` via `docker-compose.override.yml` (container runs as root; compose reads the override automatically), and keep the file minimal (provider block: `package`, `settings.baseURL`, `settings.apiKey`, `models`). Verify: the note sits in the right paragraph flow and the JSON snippet matches the host config's working provider block shape.

- [x] 1.2 In the same note, document the failure signature and the two quick checks: sessions failing with `run errored: Model unavailable: <provider>/<model>` on every attempt mean the container's OpenCode lacks that provider; check the mount landed (`docker compose exec app cat /root/.config/opencode/opencode.json`) and DNS resolves from the container (`docker compose exec app getent hosts <gateway-host>`). Verify: the signature text matches what the runner records (ticket_events `failure_recorded` summary).

## 2. Compose visibility and gitignore

- [x] 2.1 In `docker-compose.yml`, extend the comment on the `UNICRON_DEFAULT_MODEL` environment entry with a pointer to the README note (the mounted OpenCode provider config the model may require). Verify: `docker compose config` still parses and the comment renders next to the knob.

- [x] 2.2 Add `docker-compose.override.yml` to `.gitignore` (operator-local, like `unicron.toml`/`.env`). Verify: `git status --short` no longer lists the local override file.

## 3. Validation

- [x] 3.1 `openspec validate compose-opencode-provider` passes. Verify: exit 0.

- [x] 3.2 Docs accuracy against the verified incident fix: the README recipe mirrors what was actually applied on 2026-12-14 (provider-only config at `/home/bchand/.config/unicron/opencode.json`, override mount, `docker compose up -d`, planner `draft proposal` succeeded through `litellm/GLM-5.3-Flash` at 23:40 UTC). Verify: every command/path in the note was run verbatim during the incident fix.
