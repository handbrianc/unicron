# ticket-management Delta

## ADDED Requirements

### Requirement: Persisted statuses cover the bestpractices role catalog

The ticket status domain SHALL accept all nineteen role-backed status slugs:
`idea`, `ux_researcher`, `product_designer`, `proposed`, `ready`,
`implementing`, `frontend_engineer`, `data_engineer`, `ai_ml_engineer`,
`platform_engineer`, `security_engineer`, `technical_writer`, `verifying`,
`devops_release_engineer`, `site_reliability_engineer`, `support_engineer`,
`privacy_compliance_engineer`, `done`, and `blocked`. Storage and API status
parsing SHALL round-trip every slug.

#### Scenario: New role status round-trips through storage
- **WHEN** a ticket is persisted with any of the new role statuses
- **THEN** loading it returns the same status and the database CHECK constraint accepts the slug

#### Scenario: Unknown status is rejected
- **WHEN** a ticket is written with a status slug outside the nineteen-role set
- **THEN** storage refuses it and the API continues to return an invalid-status refusal for unknown slugs
