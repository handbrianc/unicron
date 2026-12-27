-- Host tool installation escalation case: widen the blocked/escalation case
-- CHECK constraints to include `host_tool_installation` for approval-gated
-- packages requested by the host tool bridge. Existing rows stay untouched.
ALTER TABLE tickets DROP CONSTRAINT tickets_blocked_case_check;
ALTER TABLE tickets ADD CONSTRAINT tickets_blocked_case_check CHECK (blocked_case IN (
    'proposal_approval', 'initial_architecture',
    'high_risk_architecture_change', 'repeatedly_failing_loop',
    'failing_tests', 'contradictory_requirements',
    'high_risk_pull_request', 'high_risk_deployment',
    'host_tool_installation'));

ALTER TABLE escalations DROP CONSTRAINT escalations_escalation_case_check;
ALTER TABLE escalations ADD CONSTRAINT escalations_escalation_case_check CHECK (escalation_case IN (
    'proposal_approval', 'initial_architecture',
    'high_risk_architecture_change', 'repeatedly_failing_loop',
    'failing_tests', 'contradictory_requirements',
    'high_risk_pull_request', 'high_risk_deployment',
    'host_tool_installation'));
