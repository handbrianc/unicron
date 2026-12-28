# Tasks

## 1. Archive artifact resolution

- [x] 1.1 Validate unique archive lookup before returning an active artifact in `resolve_change_dir_for_artifact`
- [x] 1.2 Add regression coverage that an active artifact plus multiple dated archives fails closed

## 2. Intent-proof duplicate detection

- [x] 2.1 Add proof-directory resolution rejecting active/archive proof-bearing duplicates while allowing proof-free residual shells
- [x] 2.2 Add regression coverage for an active directory carrying only `proofs/IntentProofs.lean` alongside an archived manifest and proof

## 3. Supersession evidence dates

- [x] 3.1 Preserve archive identity and exclude strictly older archives from supersession evidence
- [x] 3.2 Add regression coverage that an older archive cannot mask a stale canonical requirement

## 4. Verification and closeout

- [x] 4.1 Run `cargo fmt --all --check`, focused tests, workspace clippy, and workspace tests
- [x] 4.2 Sync specs, archive the change, commit to the PR branch, resolve review threads, and merge the PR
