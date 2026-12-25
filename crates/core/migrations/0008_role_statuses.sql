-- Additional board statuses covering the remaining bestpractices job roles
-- (add-bestpractices-role-statuses): widen the tickets.status CHECK constraint
-- to the nineteen role-backed status slugs while preserving the seven existing
-- pipeline statuses.
ALTER TABLE tickets DROP CONSTRAINT tickets_status_check;
ALTER TABLE tickets ADD CONSTRAINT tickets_status_check CHECK (status IN (
    'idea', 'ux_researcher', 'product_designer', 'proposed', 'ready',
    'implementing', 'frontend_engineer', 'data_engineer', 'ai_ml_engineer',
    'platform_engineer', 'security_engineer', 'technical_writer', 'verifying',
    'devops_release_engineer', 'site_reliability_engineer', 'support_engineer',
    'privacy_compliance_engineer', 'done', 'blocked'));
