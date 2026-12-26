-- Status-governing agents: widen the role and outcome CHECK constraints for
-- the sixteen lifecycle agent roles and the skipped step outcome. Existing
-- rows stay untouched.
ALTER TABLE ticket_events DROP CONSTRAINT ticket_events_role_check;
ALTER TABLE ticket_events ADD CONSTRAINT ticket_events_role_check CHECK (role IN (
    'planner', 'implementer', 'verifier', 'gatekeeper',
    'ux_researcher', 'product_designer', 'frontend_engineer', 'data_engineer',
    'ai_ml_engineer', 'platform_engineer', 'security_engineer',
    'technical_writer', 'devops_release_engineer', 'site_reliability_engineer',
    'support_engineer', 'privacy_compliance_engineer',
    'human', 'system'));

ALTER TABLE ticket_events DROP CONSTRAINT ticket_events_outcome_check;
ALTER TABLE ticket_events ADD CONSTRAINT ticket_events_outcome_check CHECK (outcome IN (
    'succeeded', 'failed', 'refused', 'escalated', 'skipped'));

ALTER TABLE sessions DROP CONSTRAINT sessions_role_check;
ALTER TABLE sessions ADD CONSTRAINT sessions_role_check CHECK (role IN (
    'planner', 'implementer', 'verifier', 'gatekeeper',
    'ux_researcher', 'product_designer', 'frontend_engineer', 'data_engineer',
    'ai_ml_engineer', 'platform_engineer', 'security_engineer',
    'technical_writer', 'devops_release_engineer', 'site_reliability_engineer',
    'support_engineer', 'privacy_compliance_engineer',
    'human', 'system'));
