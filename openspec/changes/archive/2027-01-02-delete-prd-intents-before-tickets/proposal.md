# Proposal

## Why

The PRD discovery preview currently shows every extracted idea candidate as an
intent destined for automatic or manual promotion into an `idea` ticket. The
operator has no way to discard an unwanted intent before the reconcile loop
promotes it, so noisy or out-of-scope requirements become real tickets.

## What Changes

- Add a persisted `deleted_idea_ids` overlay to PRD discovery manifests. The
  original proof-bound manifest partition stays intact, so the Lean coverage
  proof remains verified and reproducible against the stored source bytes.
- Expose `DELETE /api/prd/discovery/{id}/ideas/{idea_id}` returning the updated
  discovery record. Deleting an unpromoted candidate removes its idea and
  covered document intents from the preview, excludes it from derived
  promotion groups, and prevents explicit or automatic promotion.
- Reject deletion of a candidate that is already promoted or belongs to an
  already-promoted group. Deleting an already-deleted candidate is idempotent.
- Serialize deletion with promotion on the same per-discovery lock so a delete
  cannot race an in-flight automatic or manual promotion.
- Add a delete control to each unpromoted intent candidate row in the PRD
  discovery panel, disabled while a request is pending. The panel updates from
  the delete response and reports the outcome or structured error.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `prd-discovery`: preview candidates and their covered intents can be deleted
  before promotion without invalidating the verified coverage proof; deletion
  is excluded from grouping, explicit promotion, and automatic promotion.
- `kanban-board`: the PRD discovery panel offers per-intent deletion controls
  for unpromoted candidates and keeps grouped progress coherent after deletion.
