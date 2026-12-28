# Tasks

## 1. Archived linked-change allowance

- [x] 1.1 Accept dated archived linked-change artifact paths in `post_verification_change_allowed` while keeping protected verification artifacts denied
- [x] 1.2 Add runner unit tests for archived release/evidence allowance and protected archived artifact refusal

## 2. Per-project step serialization

- [x] 2.1 Add shared per-project step locks to `RunnerOptions`/role runners and acquire them around mutating step work plus lifecycle/commit
- [x] 2.2 Skip and rely on reconcile when a project lock is busy; add regression test proving no overlapping project mutation and later retry

## 3. Archived artifact resolution

- [x] 3.1 Add artifact-aware change directory resolution in `openspec_fs` and use it for test results, verification plans, change artifacts, and proof verification
- [x] 3.2 Update runner test-results rebase resolution to the artifact-aware resolver
- [x] 3.3 Add core tests for active-shell fallback to archive and proof verification resolving an archived manifest

## 4. Verification and closeout

- [x] 4.1 Run `cargo fmt --all --check`, focused core/orchestrator tests, workspace clippy, and workspace tests
- [x] 4.2 Sync specs, archive the change, commit on the branch, and open a PR
