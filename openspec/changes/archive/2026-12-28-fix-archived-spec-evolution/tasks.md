# Tasks

## 1. Canonical evolution validation

- [x] 1.1 Add archive-wide delta evidence lookup for a capability during synced-spec verification
- [x] 1.2 Accept stale/missing/removed/renamed requirement differences only when another dated archived delta supersedes them
- [x] 1.3 Keep unexplained mismatches fail-closed with existing error messages

## 2. Regression coverage

- [x] 2.1 Test that canonical text matching a later archived delta passes validation for an earlier archive
- [x] 2.2 Test that canonical text matching no archived delta still fails as stale

## 3. Verification and closeout

- [x] 3.1 Run `cargo fmt --all --check`, focused lifecycle tests, workspace clippy, and workspace tests
- [x] 3.2 Sync specs, archive the change, commit on the branch, and update the PR
