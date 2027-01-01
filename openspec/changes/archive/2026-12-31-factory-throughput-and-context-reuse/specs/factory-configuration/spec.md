# factory-configuration delta

## ADDED Requirements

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
