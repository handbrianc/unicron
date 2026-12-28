# Proposal: Accept canonical specs superseded by later archived changes

## Why

After the archived-artifact fixes let the resumed HelloWorld tickets reach
completion again, `add-date-time-to-greeting` still blocked in the final
Definition of Done lifecycle. Its archived delta spec predates the separately
archived `add-an-exclamation-mark` change, which legitimately modified the same
canonical requirements in `openspec/specs/hello-world-cli/spec.md`. The
lifecycle re-validates an already archived change against the current canonical
spec and rejects any difference as a stale canonical requirement, even when the
current canonical content exactly matches another archived delta.

## What Changes

- Teach lifecycle spec-sync verification to accept a canonical requirement that
  differs from the current archived delta when another dated archive's delta for
  the same capability defines that requirement with the current canonical
  content, or explicitly removes/renames a requirement that is no longer
  present.
- Keep fail-closed behavior when no archived delta explains the mismatch: a
  manually edited or unsynchronized canonical spec still fails as stale, missing,
  or still-removed.
- Add regression tests for canonical evolution through later archived changes
  and for an unexplained stale canonical spec.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `agent-orchestration`: lifecycle spec-sync validation accepts canonical
  requirements superseded by another dated archived change while still failing
  unexplained stale canonical specs.

## Impact

- `crates/server/src/lifecycle.rs`: archived delta supersession evidence during
  synced-spec validation and regression tests.
- `openspec/specs/agent-orchestration/spec.md`: synchronized requirement delta
  after archive.
