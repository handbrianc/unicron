# factory-configuration delta

## MODIFIED Requirements

### Requirement: Per-role model configuration

Configuration SHALL assign an LLM model to each agent role, and the orchestrator SHALL invoke each role with its configured model. The factory has sixteen agent roles: the four existing roles (`planner`, `implementer`, `verifier`, `gatekeeper`) and the twelve specialist status agents (`ux_researcher`, `product_designer`, `frontend_engineer`, `data_engineer`, `ai_ml_engineer`, `platform_engineer`, `security_engineer`, `technical_writer`, `devops_release_engineer`, `site_reliability_engineer`, `support_engineer`, `privacy_compliance_engineer`). Model references SHALL have the form `<provider>/<model>` with an optional `#variant` suffix selecting an OpenCode V2 model variant. Provider, model id, and variant (when present) SHALL be non-empty and contain no whitespace; a reference SHALL NOT contain more than one `#` separator. The `UNICRON_PLANNER_MODEL` environment variable SHALL override the `roles.planner.model` file setting; empty or unset means no environment override. Configuration SHALL also accept an optional selection model for bestpractices selection turns, resolvable per role and as an instance default: a role selection-model override beats the instance default, and when neither is configured selection turns use the role model. `unicron config check` SHALL report where the effective selection model came from when one is configured.

#### Scenario: Role override honored

- **WHEN** configuration assigns a distinct model to the reviewer role
- **THEN** reviewer sessions run with that model

#### Scenario: Specialist role override honored

- **WHEN** configuration assigns a distinct model to a specialist role such as `security_engineer`
- **THEN** that specialist role's sessions run with its configured model

#### Scenario: Role falls back to instance default

- **WHEN** a role has no model configured
- **THEN** it runs with the instance default model and the effective model is recorded on its sessions

#### Scenario: Model variant is applied to the session

- **WHEN** a configured model or selection model carries a `#variant` suffix
- **THEN** the session's model reference sent to OpenCode carries that variant

#### Scenario: Invalid model reference is rejected

- **WHEN** a model reference has an empty provider, model id, or variant, or
  contains whitespace or multiple `#` separators
- **THEN** configuration validation refuses the value naming the offending key

#### Scenario: Role selection model override honored

- **WHEN** a role has a configured selection model
- **THEN** that role's bestpractices selection turns use the role's selection
  model, taking precedence over any instance selection model

#### Scenario: Instance selection model is the fallback

- **WHEN** a role has no selection-model override and an instance selection
  model is configured
- **THEN** the role's bestpractices selection turns use the instance selection
  model

#### Scenario: No selection model configured keeps role model

- **WHEN** neither the role nor the instance configures a selection model
- **THEN** bestpractices selection turns run with the role's configured task
  model

#### Scenario: Provenance covers the selection model

- **WHEN** an effective selection model is configured and `unicron config
  check` prints its summary
- **THEN** the selection model's source (role override, instance default, or
  role model fallback) is reported

#### Scenario: Planner model environment override is role-scoped

- **WHEN** `UNICRON_PLANNER_MODEL` is set to a model reference (for example `litellm/deepseek-ai/DeepSeek-V4-Flash#low`)
- **THEN** the planner resolves to that model and effort while every other role keeps the instance default or its own role override

#### Scenario: Empty planner model environment value means unset

- **WHEN** `UNICRON_PLANNER_MODEL` is set to an empty string
- **THEN** the planner falls back to `[roles.planner].model`, then the instance default

### Requirement: Reconcile cadence is environment-configurable with a bounded default

The reconcile loop cadence SHALL default to 5 seconds and SHALL remain
overridable through the deployment-only `UNICRON_RECONCILE_MS` environment
variable, matching the existing runtime tuning idiom. The shipped Compose
configuration SHALL set `UNICRON_RECONCILE_MS` to 5000 so the default
deployment does not reconcile every second.

#### Scenario: Default reconcile cadence

- **WHEN** `UNICRON_RECONCILE_MS` is unset and the server starts
- **THEN** the reconcile loop runs at a 5-second cadence

#### Scenario: Reconcile override

- **WHEN** `UNICRON_RECONCILE_MS=500` is set and the server starts
- **THEN** the reconcile loop runs at a 500-millisecond cadence

## ADDED Requirements

### Requirement: Planner worker concurrency is bounded and configurable

The server SHALL spawn planner role runners according to the deployment-only
`UNICRON_PLANNER_WORKERS` environment variable. The default SHALL be 3, the
accepted range SHALL be 1..=4, and an unparsable, zero, or over-limit value
SHALL refuse startup with an error naming `UNICRON_PLANNER_WORKERS`. Every
planner worker SHALL share the same project step locks so concurrent planner
artifact steps remain safe alongside exclusive mutating steps.

#### Scenario: Default planner worker count
- **WHEN** `UNICRON_PLANNER_WORKERS` is unset and the server starts
- **THEN** the server starts 3 planner workers over the planner durable
  consumer

#### Scenario: Planner worker override accepted within bound
- **WHEN** `UNICRON_PLANNER_WORKERS=2` is set and the server starts
- **THEN** the server starts 2 planner workers

#### Scenario: Over-limit planner workers refused
- **WHEN** `UNICRON_PLANNER_WORKERS=5` is set and the server starts
- **THEN** startup refuses with an error naming `UNICRON_PLANNER_WORKERS`

### Requirement: Shipped planner configuration runs the planner at lower reasoning effort

The shipped Compose/baked configuration SHALL configure the planner role model
with the low OpenCode variant so planner steps run at lower reasoning effort
than the instance default, and the Compose app service SHALL pass through
`UNICRON_PLANNER_MODEL` for deployments that override the planner model. The
runner SHALL report the planner's effective model effort (`low`) in session
and audit records.

#### Scenario: Compose default planner runs low effort
- **WHEN** the Compose stack starts with its baked configuration and no
  planner model override
- **THEN** the planner role model carries the `#low` variant while other roles
  keep the baked instance default

#### Scenario: Deployment planner override carries low effort
- **WHEN** `UNICRON_PLANNER_MODEL=litellm/deepseek-ai/DeepSeek-V4-Flash#low`
  is set for the app service
- **THEN** planner sessions are created with that model and `low` variant
  while other roles keep `UNICRON_DEFAULT_MODEL`
