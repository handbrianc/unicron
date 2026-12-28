# Design: Canonical evolution across archived changes

## Context

The lifecycle finalizer archives a ticket's linked OpenSpec change, then calls
`collect_synced_specs` to confirm each affected capability's canonical spec
contains the archived delta's requirements. That check compares normalized text
exactly. The assumption that the archived delta is the newest writer to the
canonical spec breaks when multiple changes for the same capability are archived
independently: a later archive is free to modify a requirement that an earlier
archive introduced or modified.

In the HelloWorld incident, `2026-12-28-add-an-exclamation-mark` modified the
`Print current UTC date and time after the greeting` and
`Append a supplied name after the greeting` requirements after
`2026-12-28-add-date-time-to-greeting` was archived. Canonical text matches the
newer archived delta, not the older one, so finalizing the older ticket reported
a false stale canonical requirement.

## Approach

- Keep the existing exact `validate_synced_delta` behavior as the default for
  direct validation.
- When lifecycle validation runs for a capability, gather delta specs for that
  capability from every dated archive directory under
  `openspec/changes/archive/`.
- If a current archived delta's requirement is missing from canonical, accept it
  only when another archived delta explicitly removes or renames the requirement.
- If canonical content differs from the current delta, accept it only when some
  archived delta for that requirement defines a block whose normalized text
  matches canonical.
- Apply the same evidence rule to current `REMOVED` and `RENAMED` entries: a
  canonical requirement may remain if another archive's definition matches the
  canonical text, and a renamed requirement may be absent if another archive
  removes or renames the new name.
- Any mismatch with no archived delta explaining it still fails closed, so
  hand-edited or unsynchronized canonical specs remain rejected.

## Trade-offs

- Archive ordering is not encoded reliably (same-day archives sort by name, not
  archive time), so the check accepts canonical text matching any archived delta
  for a requirement rather than trying to identify the latest archive.
- Sibling archive reads are limited to capability delta files needed as evidence;
  unrelated malformed siblings do not change validation semantics, only valid
  delta files are used as supporting evidence.
