-- Lean intent-proof verification result (change validate-intent-with-lean-proofs):
-- the persisted Definition of Done gate input binding the proposal's outcomes
-- to actual built/test artifacts and recorded suites.
ALTER TABLE tickets ADD COLUMN intent_proof JSONB NULL;
