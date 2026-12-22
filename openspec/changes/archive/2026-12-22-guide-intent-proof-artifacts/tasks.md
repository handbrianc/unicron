# Tasks

## 1. Verifier prompt guidance

- [x] 1.1 Update the verifier intent-proof ask in `build_task_prompt` in `crates/orchestrator/src/runner.rs` to state that `intent-proof.json` claim `theorem` fields hold only the bare Lean identifier declared inside `namespace UnicronProofs` (with a concrete example and no `UnicronProofs.` qualification), and that `proofs/IntentProofs.lean` sets `set_option maxRecDepth 100000` after imports and before the namespace because `by decide` can exceed Lean's default recursion depth; extend the runner prompt tests to assert both instructions and that other roles do not receive them, then verify `cargo test -p unicron-orchestrator runner` passes
- [x] 1.2 Update `README.md` and `openspec/config.yaml` baseline notes to describe the bare theorem-name contract and Lean recursion-depth proof guidance, then verify `openspec validate guide-intent-proof-artifacts --strict` passes

## 2. Manifest validator guidance

- [x] 2.1 Update the invalid-theorem failure reason in `validate_manifest` in `crates/core/src/intent_proof.rs` to name the expected bare Lean identifier form inside `namespace UnicronProofs` with a concrete example and namespace-qualified counterexample, keeping `valid_lean_identifier` strict; extend the manifest validation test for a qualified theorem name and include `set_option maxRecDepth 100000` in the sample proof fixture, then verify `cargo test -p unicron-core intent_proof` passes

## 3. Integration verification and archive

- [x] 3.1 Run `openspec validate guide-intent-proof-artifacts --strict`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets`, and `cargo test --workspace`; verify all checks pass
- [x] 3.2 Archive the change to sync specs into `openspec/specs/` and verify `openspec status` shows the change archived cleanly
