# Design

## Context

OpenCode's message list models:

- `AssistantMessage.model: ModelRef { id, provider_id, variant }` — the
  model and variant (effort level) that ran the turn.
- `ModelSwitchedMessage { id, time, model: ModelRef, previous: Option<ModelRef> }`
  — recorded whenever the session's model changes. Observed live entries use
  `#variant` values such as `low` and `default`.

The server maps `SessionMessage` values into `TranscriptMessage` in
`crates/server/src/state/mapping.rs`. Assistant messages currently drop
`model`; `KnownMessage::ModelSwitched` falls into the generic `other` arm
with empty text, producing a blank transcript entry. The persisted transcript
store (`TranscriptEntry`) stores only `speaker`, `content`, and `at`, so the
closed-session fallback also lacks model metadata.

## Goals / Non-Goals

**Goals:**
- Show the model and effort level on each assistant transcript turn in the
  UI.
- Show model-switched entries as a from → to change of model and effort.
- Preserve the information in persisted transcript entries and stop
  snapshots so closed-session fallback transcripts keep it.
- Keep existing transcript markup, API compatibility, and rendering behavior
  stable when model metadata is absent.

**Non-Goals:**
- No change to model selection, model switching, or effort configuration.
- No new transcript filters, settings, or effort controls.
- No schema migration: optional JSON fields are backward compatible.
- No change to how SSE events drive transcript refreshes (model-switched
  messages are read from the transcript message list like other messages).

## Decisions

### D1 — Optional model metadata on `TranscriptEntry` and `TranscriptMessage`

Add a small serde struct (provider, id, optional variant) and two optional
fields — `model` and `previous_model` — to both `TranscriptEntry` in
`crates/core/src/ports.rs` and `TranscriptMessage` in
`crates/server/src/dto.rs`. Existing Postgres `transcripts.payload` JSONB
rows deserialize with `None` defaults, so no migration is needed. Tests and
fixtures that construct `TranscriptEntry` set the fields to `None` unless
they exercise model metadata.

`variant` is OpenCode's effort-level selector. The UI treats a missing
variant as `default` so the effort level is always shown for a model.

### D2 — Map model-switched messages into structured transcript entries

Map `KnownMessage::ModelSwitched` explicitly in the live transcript mapper:
the entry keeps role `model-switched`, gets the current model in `model`,
the previous model in `previous_model` (when present), and a readable
fallback text such as `Model changed from <from> (effort <e>) to <to> (effort <e>)`
(or `Model set to …` when previous is absent). Assistant entries carry their
`AssistantMessage.model` in `model`. The same mapping is applied to nested
subagent transcripts, so child model switches render inline too.

The snapshot path (`store_entry`) maps assistant and model-switched messages
into `TranscriptEntry` with the same model metadata and text, and the server
fallback path converts stored entries back into `TranscriptMessage` with
model fields, so closed sessions keep the data after OpenCode discards the
live transcript.

### D3 — Transcript UI rendering

Assistant messages show a compact model/effort line in the message header:
the `provider/id` reference and an `effort: <variant|default>` badge. The
header keeps the existing `.msg-role` markup so existing assertions and
styling remain valid.

A model-switched entry with model metadata renders as a distinct
`.msg-model-switched` notice with `from` and `to` model badges (and an arrow
between them when a previous model exists). Older or metadata-free switch
entries fall back to the existing plain text message rendering.

### D4 — Stub and tests

- Extend the stub OpenCode server with a model-switch emit hook and include
  model-switched messages when its `/model` endpoint switches models.
- Server mapping/API integration tests cover live assistant model metadata,
  model-switch from/to fields and text, default effort display, and the
  persisted fallback after stop.
- Playwright E2E covers the rendered transcript: assistant model and effort,
  and a model switch showing the previous and new model and effort.

## Risks / Trade-offs

- Long provider/model strings can wrap in the 480px transcript pane;
  mitigation: wrap model metadata inside a flex header and break long tokens
  safely.
- Mirror event entries (`session.text.ended`) do not carry a model field;
  the live transcript is read from OpenCode messages while the session is
  open, and the stop snapshot replaces mirrored entries with model-aware
  snapshot entries. Mirror-only entries remain readable without model info.
- Adding required struct fields to `TranscriptEntry` touches existing test
  fixtures; the compiler enumerates them and each gets `None`.
