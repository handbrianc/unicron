# prd-discovery Delta

## ADDED Requirements

### Requirement: Unpromoted PRD discovery intents can be deleted before becoming idea tickets

The system SHALL persist a deletion overlay separate from the proof-bound
manifest partition so an operator can delete idea candidates (and their covered
document intents) before they become idea tickets. Deleted candidates and their
covered document intents SHALL be omitted from returned discovery previews,
derived promotion groups, explicit promotion selections, and automatic
promotion batches, while the stored source bytes, original document intents,
idea candidates, and Lean coverage proof remain intact and re-verifiable.
Deleting an already-deleted candidate SHALL be idempotent. Deleting a candidate
that is already promoted, or whose derived promotion group is already promoted,
SHALL be refused without changing the manifest. Deleting an unknown candidate
SHALL be refused as invalid input, and an unsafe or missing discovery id SHALL
be refused without reading or writing outside the discovery directory.

#### Scenario: Delete removes intent from preview and promotion

- **WHEN** an operator deletes an unpromoted idea candidate from a verified discovery
- **THEN** the returned record omits that candidate and its covered document intents, regroups the remaining active candidates, and creates no ticket

#### Scenario: Deleted intent is never promoted explicitly or automatically

- **WHEN** a deleted candidate id appears in an explicit promotion request or would be selected by automatic promotion
- **THEN** explicit promotion refuses the deleted id and automatic promotion promotes only active candidates, leaving the deleted intent without a ticket

#### Scenario: Deletion keeps the proof valid

- **WHEN** a candidate is deleted from a verified discovery and a remaining active candidate is later promoted
- **THEN** proof re-verification succeeds against the stored sources and the original manifest partition, and the remaining candidate's ticket is created normally

#### Scenario: Deletion is persisted across reloads

- **WHEN** the discovery detail is fetched after deleting a candidate
- **THEN** the deleted candidate and its covered document intents remain absent from the returned preview

#### Scenario: Promoted candidate deletion refused

- **WHEN** an operator attempts to delete a candidate already covered by a promoted ticket or its promoted promotion group
- **THEN** the server refuses with invalid input, leaves the manifest unchanged, and returns no updated record

#### Scenario: Unknown or repeated deletion is safe

- **WHEN** a client deletes an unknown candidate id, deletes the same candidate twice, or targets a missing or unsafe discovery id
- **THEN** unknown or unsafe discovery ids refuse with not found or invalid input, unknown candidates refuse as invalid input, and repeated deletion returns the unchanged discovery record

## MODIFIED Requirements

### Requirement: PRD discovery API stores and returns discovery results

The server SHALL expose a multipart upload endpoint `POST /api/prd/discovery`
accepting one or more document files and returning a preview discovery record
with sources, document intents, idea candidates, proof result, and an empty
created-tickets list, a retrieval endpoint `GET /api/prd/discovery/{id}` for a
stored discovery, a deletion endpoint
`DELETE /api/prd/discovery/{id}/ideas/{idea_id}` returning the updated
discovery record with the deleted candidate excluded, and a JSON promotion
endpoint `POST /api/prd/discovery/{id}/promote` accepting `{ "idea_ids": […] }`
and returning the updated discovery record with created ticket summaries for
the selected verified candidates. Discoveries SHALL return active idea
candidates in evaluated work order with each candidate exposing its 1-based
work-order rank, dependency stage, and rationale, and SHALL include created
ticket summaries for automatically promoted candidates after background
promotion runs. All endpoints SHALL require a bound factory project and SHALL
reject identifiers or filenames that escape the project discovery directory.

#### Scenario: Deletion endpoint returns updated record

- **WHEN** a client sends `DELETE /api/prd/discovery/{id}/ideas/{idea_id}` for an unpromoted candidate on a verified discovery
- **THEN** the response is the updated discovery record with that candidate and its covered intents omitted

#### Scenario: Stored discovery reflects deletions

- **WHEN** a client requests a previously stored discovery id after deletion
- **THEN** the response returns sources, active intents, active ideas in evaluated order, proof, and created tickets with deleted candidates absent
