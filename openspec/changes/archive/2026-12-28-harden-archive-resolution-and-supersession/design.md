# Design: Fail-closed archive resolution and date-bounded supersession

## Artifact resolution ambiguity

`resolve_change_dir_for_artifact` previously returned the active directory as
soon as it found the requested artifact, without calling
`unique_archive_dir`. The fix resolves and validates the unique archive first,
then chooses active or archive. Any multiple matching archive directories now
fail closed regardless of whether the active directory carries the artifact.
Callers that intentionally interpret errors as missing (`read_test_results`,
`read_change_artifacts`, and similar readers) therefore also fail closed on an
ambiguous archive.

## Intent-proof duplicate locations

Add `resolve_intent_proof_dir` beside the artifact resolver. It locates the
active directory and validates the unique archive, classifies each as
proof-bearing when it contains either `intent-proof.json` or
`proofs/IntentProofs.lean`, and returns an error when both are proof-bearing.
A proof-free residual active shell still resolves to the archive; an active
directory carrying the manifest still wins when the archive is proof-free or
absent. Verification uses this resolver instead of the generic artifact
resolver.

## Date-bounded supersession evidence

`archived_delta_specs_for_capability` now preserves each archive's dated
directory name while collecting sibling deltas. When validating archive
`YYYY-MM-DD-<id>`, sibling deltas with a date prefix strictly less than
`YYYY-MM-DD` are excluded as supersession evidence. Same-day and later archives
remain eligible because same-day archive ordering is not reliably encoded.
Existing fail-closed error messages remain unchanged when no eligible archive
explains a mismatch.
