# Tasks: verifier-proof-artifacts

## 1. OpenSpec planning

- [x] 1.1 Create change branch `change/verifier-proof-artifacts` and OpenSpec
  change `2026-12-19-verifier-proof-artifacts`
- [x] 1.2 Write proposal, capability spec delta, design, and these tasks

## 2. Verifier prompt and retry context

- [x] 2.1 Name exact project-relative paths for `test-results.json`,
  `intent-proof.json`, and `proofs/IntentProofs.lean` in the verifier task
  prompt when a change is linked
- [x] 2.2 Include the latest recorded failure summary in verifier task prompts
  for tickets in `verifying`
- [x] 2.3 Add prompt tests for exact paths, retry failure context, and other
  roles not receiving the failure section

## 3. Docs, validation, and archive

- [x] 3.1 Update `README.md`, `openspec/config.yaml`, and sync specs via
  archive
- [x] 3.2 Run `cargo fmt --all -- --check`, workspace clippy, hydrate clippy,
  `cargo test --workspace`, `openspec validate --all --strict`
- [x] 3.3 Archive the change, commit, push, and open a PR stacked on
  `change/add-oh-my-opencode-slim`
