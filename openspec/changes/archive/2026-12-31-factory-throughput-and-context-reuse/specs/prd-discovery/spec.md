# prd-discovery delta

## MODIFIED Requirements

### Requirement: Verified proof gates promotion into idea status

The system SHALL promote idea candidates to tickets in `idea` status only when
the discovery proof verifies. Each promoted ticket SHALL carry the idea intent
as its intake goal, the covered document intent references as intake
constraints, a bounded source excerpt containing the exact covered intents and
nearby source context as intake source excerpt, and the idea acceptance
criteria as intake acceptance, SHALL reserve a unique OpenSpec change id, and
SHALL trigger the existing planner so an OpenSpec proposal can be created from
it. The source excerpt SHALL be built deterministically from the verified
manifest without per-ticket source-file reads, bounded to a prompt-sized
excerpt. When the proof is refused, the system SHALL create no idea tickets and
SHALL expose the unmet criteria as a `prd_discovery` gate refusal. The
discovery manifest, stored sources, proof result, and created ticket
references SHALL persist under the project's
`openspec/prd-discovery/<discovery-id>/` directory.

#### Scenario: Verified discovery creates idea tickets

- **WHEN** discovery proof verifies for a set of idea candidates
- **THEN** one `idea` ticket is created per candidate with the intent goal,
  covered intent constraints, bounded source excerpt, acceptance criteria,
  reserved change id, and planner trigger, and the manifest records the created
  tickets

#### Scenario: Refused proof creates no tickets

- **WHEN** the Lean proof fails or the verifier is unavailable
- **THEN** no `idea` ticket is created and the API returns a gate refusal naming the unmet coverage criteria

#### Scenario: Ticket carries bounded source excerpt

- **WHEN** a candidate covers one or more document intents from a source
  document
- **THEN** the promoted ticket's intake includes a bounded excerpt naming the
  source filename/locator and statement for the covered intents plus nearby
  context from the same source
