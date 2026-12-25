# Design

## Context

See `proposal.md` — Why. The current post-Done lifecycle lives in
`crates/server/src/lifecycle.rs`: `SystemProjectLifecycle` implements the
orchestrator's `ProjectLifecycle` port and runs cleanup, `openspec archive`
plus canonical-spec validation, managed-block guidance refresh, and a git
commit. It is wired in `crates/server/src/real.rs` with binaries on PATH and
no OpenCode client or Lean verifier socket. The runner already knows how to
verify one change's Lean proof over the verifier's private Unix socket in
`crates/orchestrator/src/runner.rs`. Project bootstrap already knows how to
drive an OpenCode `/init` session and wait for idle in
`crates/server/src/bootstrap.rs`.

## Goals / Non-Goals

**Goals:**
- Extend the existing lifecycle pipeline without changing the `ProjectLifecycle`
  port, the runner's pre-Done trigger, or the DoD gate's lifecycle criterion.
- Reuse the isolated Lean verifier transport and the OpenCode `/init` session
  protocol rather than introducing another verification path.
- Keep lifecycle tests deterministic with injectable seams for OpenCode `/init`
  and Lean proof verification, while production wiring uses the real client
  and verifier socket.

**Non-Goals:**
- Changing how the runner verifies the ticket's own intent proof on verifier
  completion.
- Changing the archive layout or OpenSpec CLI semantics.
- Re-running CodeGraph installation/MCP setup (bootstrap owns those markers);
  the lifecycle only refreshes the index.

## Decisions

### Ordering: archive → all proofs → CodeGraph → `/init` guidance → commit

The linked change is archived first so the project-wide proof scan sees the
current change at its archived path. Proof verification runs before guidance
and CodeGraph so a proof failure leaves the rest of the repository untouched
and does not commit an incomplete lifecycle. CodeGraph runs before the commit
so the refreshed index is current when the commit lands (it is ignored by git
via `.codegraph/.gitignore`). OpenCode `/init` runs after archive/spec sync so
it sees the final repository state; the managed lifecycle block is refreshed
immediately after `/init` and before the single commit.

### Project-wide proof discovery and fail-closed aggregation

Add a core `openspec_fs` discovery helper that returns sorted change ids
carrying proof artifacts under `openspec/changes/`: active change directories
with `intent-proof.json` or `proofs/IntentProofs.lean`, and dated archive
directories (`YYYY-MM-DD-<change-id>`) with the same artifacts. A change id is
verified by the same change-id API the runner uses, which already resolves
active changes first and uniquely matching dated archives. The lifecycle runs
every discovered proof sequentially (the verifier worker serializes Lean
checks anyway), collects every failure, and fails the lifecycle report only
after attempting all proofs. The failure reason names each failed change and
its verifier error. This is preferred over reusing only the ticket's proof or
stopping on the first failure because the requirement is to run all project
proofs and surface all failures.

### Reuse the verifier-socket client

Expose the existing blocking socket client from the orchestrator runner as a
public function and call it from the lifecycle inside `spawn_blocking` for each
change. This keeps the request/response wire format in one place. Tests inject
a lightweight proof-verifier seam through a small trait or callback instead of
starting a real Unix listener; production wires the socket from
`UNICRON_LEAN_VERIFIER_SOCKET`. A missing socket fails each discovered proof
with a named reason, matching the runner's fail-closed behavior.

### Shared OpenCode `/init` runner

Factor the bootstrap's session creation, `/init` command, idle-poll, outcome
check, `AGENTS.md` presence check, and session cleanup into a reusable async
helper. Bootstrap maps its errors to `BootstrapError`; the lifecycle maps them
to a failed lifecycle reason. The lifecycle injects this through a trait so
tests can supply a fake initializer that records the call and writes/updates
`AGENTS.md`. Production constructs the initializer from the configured
OpenCode client and default model in `real.rs`.

### Preserve and refresh the managed lifecycle block

Before `/init`, snapshot the existing managed block's bullet entries if
well-formed. After `/init` rewrites or updates `AGENTS.md`, merge the prior
entries back into the managed block and add the current `- <change-id>: <title>`
bullet without duplicates, preserving human content `/init` wrote. A malformed
block still fails closed as today. `guidance_updated` reports whether the
`AGENTS.md` content changed during this lifecycle run, preserving the existing
idempotency semantics on repeated runs.

### CodeGraph index refresh

Run `codegraph sync` in the project root when `.codegraph/` exists, and
`codegraph init --yes` when it does not (for projects whose bootstrap marker is
missing). The command uses the same timeout and captured-excerpt failure shape
as `git`/`openspec`. `codegraph_updated` is true when the command succeeds.
Tests use a fake `codegraph` script like the existing fake `openspec` script.

### Report shape and wire compatibility

Add serde-defaulted `proofs_verified: Vec<String>` and
`codegraph_updated: bool` to `LifecycleReport`, mirror them in `LifecycleDto`,
and render them in the board's lifecycle section. Existing persisted JSONB
rows and older fixtures decode with defaults; no SQL migration is needed. The
DTO mapper and lifecycle tests assert the new fields.

## Risks / Trade-offs

- [OpenCode `/init` may rewrite human-authored guidance] → Preserve the
  managed lifecycle block entries across `/init`; this cannot restore arbitrary
  text `/init` removed, which is inherent to asking `/init` to update the file.
- [Archived proofs can reference source files later deleted or renamed] → The
  verifier fails closed naming the missing artifact; this is intentional
  project-wide proof hygiene.
- [Running every proof increases Done latency] → Verification is sequential
  and bounded by the verifier's 120s per-proof deadline; projects typically
  have few proof-carrying changes.
- [OpenCode server or verifier socket unavailable] → Lifecycle fails closed
  with a named reason and refuses Done, matching existing escalation behavior.
- [Repeated lifecycle run changes AGENTS.md on each `/init`] → The final commit
  is a no-op when content is unchanged; the runner reuses completed lifecycle
  reports on conflict re-apply so `/init` is not replayed after success.

## Migration Plan

No database migration. New report fields default when absent. Deploy the
updated server image; `real.rs` now wires the OpenCode client/model and Lean
verifier socket into the lifecycle. Rollback is reverting the change; old
tickets keep decoding because unknown JSON fields are tolerated and new fields
are defaults.
