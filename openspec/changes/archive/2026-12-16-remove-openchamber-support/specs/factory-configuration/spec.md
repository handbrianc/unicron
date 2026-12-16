# Spec Delta

## MODIFIED Requirements

### Requirement: Endpoint URLs are validated and unambiguous

`unicron config check` SHALL reject an endpoint URL that has no host, and
SHALL report where each configured value came from (file, environment, or
built-in default), including the project path. The OpenCode endpoint SHALL
be normalized to an explicit port on the single load path, as today.

#### Scenario: Authority-less URL is rejected
- **WHEN** `unicron config check` runs with `opencode = "http://"`
- **THEN** the check fails naming the endpoint and the problem

#### Scenario: OpenCode port stays normalized
- **WHEN** the OpenCode endpoint is written as `http://localhost`
- **THEN** every consumer sees `http://localhost:4096`

#### Scenario: Provenance covers the project path
- **WHEN** `unicron config check` prints its summary
- **THEN** the project path's source (file, environment, or default) is reported like the endpoints' sources are

#### Scenario: Empty environment value means unset
- **WHEN** an endpoint environment variable is set to an empty string
- **THEN** every consumer treats it as unset and falls back to the next layer
