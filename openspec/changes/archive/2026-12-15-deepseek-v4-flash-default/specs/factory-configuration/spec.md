# Delta: factory-configuration

## MODIFIED Requirements

### Requirement: Instance default model is deployment-configurable

The instance default model SHALL be configurable without a rebuild: the
`UNICRON_DEFAULT_MODEL` environment variable SHALL override `[defaults].model`
in `unicron.toml`, which overrides the built-in default. An empty
`UNICRON_DEFAULT_MODEL` SHALL mean unset. The built-in default SHALL name the
factory's LiteLLM gateway model (`litellm/deepseek-ai/DeepSeek-V4-Flash`); an
instance that relies on the built-in default therefore requires OpenCode
provider configuration for the `litellm` provider (endpoint and credentials)
for agent sessions to succeed. The Compose deployment SHALL name a model the
bundled OpenCode server can serve without credentials — in its shipped
configuration, not in the built-in default — so the Compose stack runs agent
sessions out of the box. `unicron config check` SHALL report where the
effective default model came from (environment, file, or built-in default).

#### Scenario: Environment override beats the file
- **WHEN** `UNICRON_DEFAULT_MODEL=opencode/mimo-v2.6-flash-free` is set and `unicron.toml` configures `[defaults] model = "opencode/deepseek-v4.1-flash-free"`
- **THEN** sessions for roles without a role model run with `opencode/mimo-v2.6-flash-free`

#### Scenario: Empty environment value means unset
- **WHEN** `UNICRON_DEFAULT_MODEL` is set to an empty string
- **THEN** the instance default falls back to the file value, then the built-in default

#### Scenario: No configured model
- **WHEN** neither a role model nor an instance default model is configured in the file or environment
- **THEN** `unicron config check` and sessions use the built-in default model

#### Scenario: Built-in default names the LiteLLM gateway model
- **WHEN** an instance runs with no model configured in the file or environment
- **THEN** the effective default is `litellm/deepseek-ai/DeepSeek-V4-Flash`, reported by `unicron config check` as coming from the built-in default, and sessions relying on it require the `litellm` provider to be configured in OpenCode

#### Scenario: Compose preserves a configured file model
- **WHEN** `UNICRON_DEFAULT_MODEL` is unset or empty for the Compose app service
- **THEN** the file model remains effective instead of being overridden by Compose

#### Scenario: Compose stack runs the planner out of the box
- **WHEN** the Compose stack starts with no model configuration beyond what it ships
- **THEN** a created ticket's planner session runs with the baked credential-free file model instead of failing as unavailable

#### Scenario: Provenance covers the default model
- **WHEN** `unicron config check` prints its summary
- **THEN** the default model's source (environment, file, or built-in default) is reported like the endpoints' sources are
