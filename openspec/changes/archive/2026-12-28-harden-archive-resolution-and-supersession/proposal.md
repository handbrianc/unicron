# Proposal: Harden archive resolution and supersession evidence

## Why

Copilot's review of PR #69 identified three fail-open edge cases in the new
archived-lifecycle handling:

- artifact resolution promoted an active artifact before validating whether
  multiple dated archives match the change id, so the active file bypassed the
  ambiguity check;
- intent-proof verification could select an archived manifest and proof while a
  residual active directory carried only `proofs/IntentProofs.lean`, silently
  ignoring the split duplicate proof location;
- synced-spec validation accepted every dated archive as supersession evidence,
  including archives strictly older than the archive being validated, so an old
  archive could mask a missed canonical synchronization.

## What Changes

- Validate the unique dated archive before returning an active artifact in
  `resolve_change_dir_for_artifact`; ambiguous archives fail closed even when
  the active directory carries the requested artifact.
- Add proof-directory resolution that rejects any active/archived split or
  duplicate proof artifacts while still allowing a proof-free residual active
  shell to fall through to the archive.
- Preserve archive identity/date in synced-spec evidence collection and accept
  supersession evidence only from dated archives on or after the validated
  archive's date; same-day archives remain eligible because their ordering is
  uncertain.
- Add regression coverage for all three review findings and update the
  synchronized capability specs.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `agent-orchestration`: archive ambiguity cannot be bypassed by an active
  artifact; supersession evidence excludes strictly older archives.
- `intent-proof`: duplicate active/archived proof artifacts fail closed while
  proof-free residual active shells remain supported.

## Impact

- `crates/core/src/openspec_fs.rs`: archive validation order and proof-directory
  resolution.
- `crates/core/src/intent_proof.rs`: duplicate-rejecting proof resolution and
  tests.
- `crates/server/src/lifecycle.rs`: archive-date-filtered supersession evidence
  and tests.
- `openspec/specs/`: synchronized capability specs after archive.
