# Tasks

## 1. Checker generation fix

- [x] 1.1 Change generated `UnicronCheck` literal metadata theorems (`id`, `outcome_id`, `statement`) from `:= by decide` to definitional equality `:= rfl` in `crates/core/src/intent_proof.rs`

## 2. Regression coverage

- [x] 2.1 Add a real-Lean regression test with a long claim statement mirroring the HelloWorld UTC timestamp claim, asserting the isolated verifier accepts the valid proof while existing mismatch and axiom tests continue to reject bad proofs

## 3. Verification and closeout

- [x] 3.1 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, focused core tests, and real-Lean core tests in the verifier image/runtime
- [x] 3.2 Sync the `intent-proof` spec delta, archive the change, commit on `fix/intent-checker-long-statements`, and prepare the PR per repository workflow
