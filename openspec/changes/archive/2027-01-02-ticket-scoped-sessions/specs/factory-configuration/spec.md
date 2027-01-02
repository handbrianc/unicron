# factory-configuration Delta

## ADDED Requirements

### Requirement: Session scope configuration

The server SHALL support a session-scope runtime knob `UNICRON_SESSION_SCOPE`
with accepted values `ticket` (the default) and `role`. `ticket` selects one
shared session per ticket reused across statuses with agent/model switching;
`role` selects the legacy `(ticket, role)` reuse fallback. An unparsable or
blank value behavior follows the existing runtime-knob conventions (blank
means default; an unparsable value refuses startup naming the variable).

#### Scenario: Default is ticket scope

- **WHEN** `UNICRON_SESSION_SCOPE` is unset or blank
- **THEN** the server uses one ticket-scoped session per ticket

#### Scenario: Role scope fallback

- **WHEN** `UNICRON_SESSION_SCOPE=role`
- **THEN** the server reuses sessions per `(ticket, role)` as before

#### Scenario: Invalid value refuses startup

- **WHEN** `UNICRON_SESSION_SCOPE` has an unrecognized value
- **THEN** configuration resolution fails with an error naming `UNICRON_SESSION_SCOPE`
