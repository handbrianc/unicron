# factory-configuration delta

## MODIFIED Requirements

### Requirement: Role worker concurrency is bounded and configurable

The server SHALL spawn role runners according to the deployment-only
`UNICRON_ROLE_WORKERS` environment variable, a comma-separated list of
`role=count` entries. When `UNICRON_ROLE_WORKERS` is unset or empty the server
SHALL start 3 planner workers and 1 worker for every other role. Named entries
SHALL override the count for the named role; planner counts SHALL be bounded to
1..=4 and every other role to 1..=8. The legacy `UNICRON_PLANNER_WORKERS`
environment variable (planner default 3, accepted range 1..=4) SHALL remain
accepted; when set it SHALL take precedence for the planner role and its
existing errors SHALL still name `UNICRON_PLANNER_WORKERS`. Malformed entries,
unknown roles, duplicate roles, missing, non-integer or zero counts, and
out-of-range counts in `UNICRON_ROLE_WORKERS` SHALL refuse startup with an
error naming `UNICRON_ROLE_WORKERS` and the offending role or value. Every
worker of a role SHALL share the same project step locks and per-project memory
mutex so concurrent artifact steps remain safe alongside exclusive mutating
steps.

#### Scenario: Default role worker counts
- **WHEN** `UNICRON_ROLE_WORKERS` and `UNICRON_PLANNER_WORKERS` are unset and the server starts
- **THEN** the server starts 3 planner workers and 1 worker for each of the other roles

#### Scenario: Role worker overrides accepted within bounds
- **WHEN** `UNICRON_ROLE_WORKERS=planner=4,product_designer=4,gatekeeper=3,implementer=2` is set and the server starts
- **THEN** the server starts 4 planner workers, 4 product-designer workers, 3 gatekeeper workers, 2 implementer workers, and 1 worker for every unnamed role

#### Scenario: Planner worker override accepted within legacy bound
- **WHEN** `UNICRON_PLANNER_WORKERS=2` is set and the server starts
- **THEN** the server starts 2 planner workers

#### Scenario: Over-limit planner workers refused
- **WHEN** `UNICRON_PLANNER_WORKERS=5` is set and the server starts
- **THEN** startup refuses with an error naming `UNICRON_PLANNER_WORKERS`

#### Scenario: Legacy planner knob takes precedence
- **WHEN** both `UNICRON_ROLE_WORKERS=planner=4` and `UNICRON_PLANNER_WORKERS=2` are set and the server starts
- **THEN** the planner role starts 2 workers while the other `UNICRON_ROLE_WORKERS` overrides still apply

#### Scenario: Out-of-range or malformed role workers refused
- **WHEN** `UNICRON_ROLE_WORKERS` contains an unknown role, a duplicate role, a malformed entry, a zero or non-integer count, `planner=5`, or `product_designer=9`
- **THEN** startup refuses with an error naming `UNICRON_ROLE_WORKERS` and the offending role or value
