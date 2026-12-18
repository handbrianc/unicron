//! `/api/event` types.
//!
//! Transport verified empirically against the live server: the endpoint is
//! SSE (`text/event-stream`), frames are `data: {json}` lines with `: heartbeat`
//! comment keep-alives. The JSON envelope is
//! `{ id, created?, metadata?, durable?, location?, type, data }`; `created` is
//! omitted on some kinds (e.g. `server.connected`).
//!
//! Kinds observed live (`server.connected`, `session.text.*`,
//! `session.reasoning.*`, `session.tool.*`, `session.step.*`) plus the core
//! session lifecycle kinds from the OpenAPI surface are typed; everything else
//! falls through to [`Event::Unknown`] for forward compatibility.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::types::message::StructuredError;
use crate::types::session::{LocationRef, ModelRef, PermissionRule, TokenUsage};

/// Common fields of every event (flattened next to `data`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub durable: Option<DurableInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<LocationRef>,
}

/// Durable event-store bookkeeping attached to some kinds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DurableInfo {
    #[serde(rename = "aggregateID")]
    pub aggregate_id: String,
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<Value>,
}

/// An event from the OpenCode event stream.
///
/// Untagged: known kinds decode typed, unknown kinds pass through as
/// [`Event::Unknown`] (raw JSON) so new server event kinds never break consumers.
// DTO enum: the raw-JSON fallback variant is inherently much smaller than the
// typed variants; boxing typed variants would only hurt match ergonomics.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Event {
    Known(KnownEvent),
    Unknown(Value),
}

impl Event {
    /// Decode one SSE `data:` payload.
    pub fn decode(data: &str) -> Result<Self, crate::error::ClientError> {
        let value: Value =
            serde_json::from_str(data).map_err(|source| crate::error::ClientError::Decode {
                source,
                body: crate::error::truncate_body(data),
            })?;
        Ok(Self::from(value))
    }

    /// The event's `type` discriminator, whatever the shape.
    pub fn kind(&self) -> &str {
        match self {
            Event::Known(known) => known.kind(),
            Event::Unknown(value) => value
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("unknown"),
        }
    }

    /// The session this event belongs to, when it is session-scoped.
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Event::Known(known) => known.session_id(),
            Event::Unknown(value) => value
                .get("data")
                .and_then(|data| data.get("sessionID"))
                .and_then(Value::as_str),
        }
    }
}

impl From<Value> for Event {
    fn from(value: Value) -> Self {
        match serde_json::from_value::<KnownEvent>(value.clone()) {
            Ok(known) => Event::Known(known),
            Err(_) => Event::Unknown(value),
        }
    }
}

/// The event kinds OpenCode defines that unicron consumes today.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum KnownEvent {
    #[serde(rename = "server.connected")]
    ServerConnected(ServerConnectedEvent),
    #[serde(rename = "session.created")]
    SessionCreated(SessionCreatedEvent),
    #[serde(rename = "session.deleted")]
    SessionDeleted(SessionRefEvent),
    #[serde(rename = "session.idle")]
    SessionIdle(SessionRefEvent),
    #[serde(rename = "session.status")]
    SessionStatus(SessionStatusEvent),
    #[serde(rename = "session.execution.started")]
    SessionExecutionStarted(SessionRefEvent),
    #[serde(rename = "session.execution.succeeded")]
    SessionExecutionSucceeded(SessionRefEvent),
    #[serde(rename = "session.execution.failed")]
    SessionExecutionFailed(ExecutionFailedEvent),
    #[serde(rename = "session.execution.interrupted")]
    SessionExecutionInterrupted(ExecutionInterruptedEvent),
    #[serde(rename = "session.inbox.delivered")]
    SessionInboxDelivered(InboxDeliveredEvent),
    #[serde(rename = "session.step.started")]
    SessionStepStarted(StepStartedEvent),
    #[serde(rename = "session.step.first-token")]
    SessionStepFirstToken(StepRefEvent),
    #[serde(rename = "session.step.streamed")]
    SessionStepStreamed(StepRefEvent),
    #[serde(rename = "session.step.ended")]
    SessionStepEnded(StepEndedEvent),
    #[serde(rename = "session.step.failed")]
    SessionStepFailed(StepFailedEvent),
    #[serde(rename = "session.text.started")]
    SessionTextStarted(StreamStartEvent),
    #[serde(rename = "session.text.delta")]
    SessionTextDelta(StreamDeltaEvent),
    #[serde(rename = "session.text.ended")]
    SessionTextEnded(StreamEndEvent),
    #[serde(rename = "session.reasoning.started")]
    SessionReasoningStarted(StreamStartEvent),
    #[serde(rename = "session.reasoning.delta")]
    SessionReasoningDelta(StreamDeltaEvent),
    #[serde(rename = "session.reasoning.ended")]
    SessionReasoningEnded(StreamEndEvent),
    #[serde(rename = "session.tool.input.started")]
    SessionToolInputStarted(ToolInputStartedEvent),
    #[serde(rename = "session.tool.input.delta")]
    SessionToolInputDelta(ToolInputDeltaEvent),
    #[serde(rename = "session.tool.input.ended")]
    SessionToolInputEnded(ToolInputEndedEvent),
    #[serde(rename = "session.tool.called")]
    SessionToolCalled(ToolCalledEvent),
    #[serde(rename = "session.tool.durable")]
    SessionToolDurable(ToolDurableEvent),
    #[serde(rename = "session.tool.progress")]
    SessionToolProgress(ToolProgressEvent),
    #[serde(rename = "session.tool.success")]
    SessionToolSuccess(ToolSuccessEvent),
    #[serde(rename = "session.tool.failed")]
    SessionToolFailed(ToolFailedEvent),
    #[serde(rename = "session.message.content.updated")]
    SessionMessageContentUpdated(MessageContentUpdatedEvent),
    #[serde(rename = "experimental.job.updated")]
    ExperimentalJobUpdated(JobUpdatedEvent),
    #[serde(rename = "permission.asked")]
    PermissionAsked(PermissionAskedEvent),
}

macro_rules! event_kind {
    ($self:expr, $($variant:ident => $name:literal),+ $(,)?) => {
        match $self {
            $(KnownEvent::$variant(_) => $name,)+
        }
    };
}

impl KnownEvent {
    /// The `type` string of this event kind.
    pub fn kind(&self) -> &'static str {
        event_kind!(self,
            ServerConnected => "server.connected",
            SessionCreated => "session.created",
            SessionDeleted => "session.deleted",
            SessionIdle => "session.idle",
            SessionStatus => "session.status",
            SessionExecutionStarted => "session.execution.started",
            SessionExecutionSucceeded => "session.execution.succeeded",
            SessionExecutionFailed => "session.execution.failed",
            SessionExecutionInterrupted => "session.execution.interrupted",
            SessionInboxDelivered => "session.inbox.delivered",
            SessionStepStarted => "session.step.started",
            SessionStepFirstToken => "session.step.first-token",
            SessionStepStreamed => "session.step.streamed",
            SessionStepEnded => "session.step.ended",
            SessionStepFailed => "session.step.failed",
            SessionTextStarted => "session.text.started",
            SessionTextDelta => "session.text.delta",
            SessionTextEnded => "session.text.ended",
            SessionReasoningStarted => "session.reasoning.started",
            SessionReasoningDelta => "session.reasoning.delta",
            SessionReasoningEnded => "session.reasoning.ended",
            SessionToolInputStarted => "session.tool.input.started",
            SessionToolInputDelta => "session.tool.input.delta",
            SessionToolInputEnded => "session.tool.input.ended",
            SessionToolCalled => "session.tool.called",
            SessionToolDurable => "session.tool.durable",
            SessionToolProgress => "session.tool.progress",
            SessionToolSuccess => "session.tool.success",
            SessionToolFailed => "session.tool.failed",
            SessionMessageContentUpdated => "session.message.content.updated",
            ExperimentalJobUpdated => "experimental.job.updated",
            PermissionAsked => "permission.asked",
        )
    }

    /// The session this event belongs to, if session-scoped.
    pub fn session_id(&self) -> Option<&str> {
        match self {
            KnownEvent::ServerConnected(_) => None,
            KnownEvent::SessionCreated(e) => Some(e.data.session_id()),
            KnownEvent::SessionDeleted(e) => Some(e.data.session_id()),
            KnownEvent::SessionIdle(e) => Some(e.data.session_id()),
            KnownEvent::SessionStatus(e) => Some(e.data.session_id()),
            KnownEvent::SessionExecutionStarted(e) => Some(e.data.session_id()),
            KnownEvent::SessionExecutionSucceeded(e) => Some(e.data.session_id()),
            KnownEvent::SessionExecutionFailed(e) => Some(e.data.session_id()),
            KnownEvent::SessionExecutionInterrupted(e) => Some(e.data.session_id()),
            KnownEvent::SessionInboxDelivered(e) => Some(e.data.session_id()),
            KnownEvent::SessionStepStarted(e) => Some(e.data.session_id()),
            KnownEvent::SessionStepFirstToken(e) => Some(e.data.session_id()),
            KnownEvent::SessionStepStreamed(e) => Some(e.data.session_id()),
            KnownEvent::SessionStepEnded(e) => Some(e.data.session_id()),
            KnownEvent::SessionStepFailed(e) => Some(e.data.session_id()),
            KnownEvent::SessionTextStarted(e) => Some(e.data.session_id()),
            KnownEvent::SessionTextDelta(e) => Some(e.data.session_id()),
            KnownEvent::SessionTextEnded(e) => Some(e.data.session_id()),
            KnownEvent::SessionReasoningStarted(e) => Some(e.data.session_id()),
            KnownEvent::SessionReasoningDelta(e) => Some(e.data.session_id()),
            KnownEvent::SessionReasoningEnded(e) => Some(e.data.session_id()),
            KnownEvent::SessionToolInputStarted(e) => Some(e.data.session_id()),
            KnownEvent::SessionToolInputDelta(e) => Some(e.data.session_id()),
            KnownEvent::SessionToolInputEnded(e) => Some(e.data.session_id()),
            KnownEvent::SessionToolCalled(e) => Some(e.data.session_id()),
            KnownEvent::SessionToolDurable(e) => Some(e.data.session_id()),
            KnownEvent::SessionToolProgress(e) => Some(e.data.session_id()),
            KnownEvent::SessionToolSuccess(e) => Some(e.data.session_id()),
            KnownEvent::SessionToolFailed(e) => Some(e.data.session_id()),
            KnownEvent::SessionMessageContentUpdated(e) => Some(e.data.session_id()),
            KnownEvent::ExperimentalJobUpdated(e) => Some(e.data.session_id()),
            KnownEvent::PermissionAsked(e) => Some(e.data.session_id()),
        }
    }
}

/// A `data` payload that carries the session ID.
pub trait SessionScoped {
    /// The session ID this payload refers to.
    fn session_id(&self) -> &str;
}

macro_rules! session_scoped {
    ($($t:ty => $field:ident),+ $(,)?) => {
        $(impl SessionScoped for $t {
            fn session_id(&self) -> &str { &self.$field }
        })+
    };
}

session_scoped!(
    SessionCreatedData => session_id,
    SessionRefData => session_id,
    SessionStatusData => session_id,
    ExecutionFailedData => session_id,
    ExecutionInterruptedData => session_id,
    InboxDeliveredData => session_id,
    StepStartedData => session_id,
    StepRefData => session_id,
    StepEndedData => session_id,
    StepFailedData => session_id,
    StreamStartData => session_id,
    StreamDeltaData => session_id,
    StreamEndData => session_id,
    ToolInputStartedData => session_id,
    ToolInputDeltaData => session_id,
    ToolInputEndedData => session_id,
    ToolCalledData => session_id,
    ToolDurableData => session_id,
    ToolProgressData => session_id,
    ToolSuccessData => session_id,
    ToolFailedData => session_id,
    MessageContentUpdatedData => session_id,
    PermissionAskedData => session_id,
);

/// Macro for the `{ envelope, data }` event wrapper pattern.
macro_rules! event {
    ($name:ident, $data:ty) => {
        #[derive(Debug, Clone, Serialize, Deserialize)]
        pub struct $name {
            #[serde(flatten)]
            pub envelope: EventEnvelope,
            pub data: $data,
        }
    };
}

event!(ServerConnectedEvent, ServerConnectedData);
event!(SessionCreatedEvent, SessionCreatedData);
event!(SessionRefEvent, SessionRefData);
event!(SessionStatusEvent, SessionStatusData);
event!(ExecutionFailedEvent, ExecutionFailedData);
event!(ExecutionInterruptedEvent, ExecutionInterruptedData);
event!(InboxDeliveredEvent, InboxDeliveredData);
event!(StepStartedEvent, StepStartedData);
event!(StepRefEvent, StepRefData);
event!(StepEndedEvent, StepEndedData);
event!(StepFailedEvent, StepFailedData);
event!(StreamStartEvent, StreamStartData);
event!(StreamDeltaEvent, StreamDeltaData);
event!(StreamEndEvent, StreamEndData);
event!(ToolInputStartedEvent, ToolInputStartedData);
event!(ToolInputDeltaEvent, ToolInputDeltaData);
event!(ToolInputEndedEvent, ToolInputEndedData);
event!(ToolCalledEvent, ToolCalledData);
event!(ToolDurableEvent, ToolDurableData);
event!(ToolProgressEvent, ToolProgressData);
event!(ToolSuccessEvent, ToolSuccessData);
event!(ToolFailedEvent, ToolFailedData);
event!(MessageContentUpdatedEvent, MessageContentUpdatedData);
event!(JobUpdatedEvent, JobUpdatedData);
event!(PermissionAskedEvent, PermissionAskedData);

/// `server.connected` payload: the stream's random ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerConnectedData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<String>,
}

/// `session.created` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCreatedData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "projectID")]
    pub project_id: String,
    pub location: LocationRef,
    pub slug: String,
    pub version: String,
    #[serde(rename = "parentID", default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<PermissionRule>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
}

/// Payload of `session.idle`, `session.deleted`, `session.execution.started`,
/// and `session.execution.succeeded`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRefData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
}

/// `session.status` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionStatusData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    pub status: SessionStatus,
}

/// Session run status: idle, busy, or retrying with backoff.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SessionStatus {
    Idle,
    Busy,
    Retry {
        attempt: u64,
        message: String,
        next: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<StatusAction>,
    },
}

/// Provider-facing retry action details.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusAction {
    pub reason: String,
    pub provider: String,
    pub title: String,
    pub message: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

/// `session.execution.failed` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutionFailedData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    pub error: StructuredError,
}

/// Why an execution was interrupted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExecutionInterruptReason {
    User,
    Shutdown,
    Superseded,
    Inactivity,
}

/// `session.execution.interrupted` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutionInterruptedData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    pub reason: ExecutionInterruptReason,
}

/// `session.inbox.delivered` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboxDeliveredData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "inboxID")]
    pub inbox_id: String,
}

/// `session.step.started` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepStartedData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "assistantMessageID")]
    pub assistant_message_id: String,
    pub agent: String,
    pub model: ModelRef,
    pub started: f64,
}

/// Payload of `session.step.first-token` and `session.step.streamed`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepRefData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "assistantMessageID")]
    pub assistant_message_id: String,
}

/// `session.step.ended` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepEndedData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "assistantMessageID")]
    pub assistant_message_id: String,
    pub finish: String,
    pub cost: f64,
    pub tokens: TokenUsage,
    #[serde(rename = "rawFinish", default, skip_serializing_if = "Option::is_none")]
    pub raw_finish: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

/// `session.step.failed` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepFailedData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "assistantMessageID")]
    pub assistant_message_id: String,
    pub error: StructuredError,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<String>,
    #[serde(rename = "rawFinish", default, skip_serializing_if = "Option::is_none")]
    pub raw_finish: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<TokenUsage>,
}

/// Payload of `session.text.started` and `session.reasoning.started`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamStartData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "assistantMessageID")]
    pub assistant_message_id: String,
    pub ordinal: u64,
}

/// Payload of `session.text.delta` and `session.reasoning.delta`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamDeltaData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "assistantMessageID")]
    pub assistant_message_id: String,
    pub ordinal: u64,
    pub delta: String,
}

/// Payload of `session.text.ended` and `session.reasoning.ended`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamEndData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "assistantMessageID")]
    pub assistant_message_id: String,
    pub ordinal: u64,
    pub text: String,
}

/// `session.tool.input.started` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInputStartedData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "assistantMessageID")]
    pub assistant_message_id: String,
    pub id: String,
    pub name: String,
}

/// `session.tool.input.delta` payload (streamed partial tool input).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInputDeltaData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "assistantMessageID")]
    pub assistant_message_id: String,
    pub id: String,
    pub delta: String,
}

/// `session.tool.input.ended` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInputEndedData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "assistantMessageID")]
    pub assistant_message_id: String,
    pub id: String,
    pub text: String,
}

/// `session.tool.called` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCalledData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "assistantMessageID")]
    pub assistant_message_id: String,
    pub id: String,
    pub input: Value,
    pub executed: bool,
}

/// `session.tool.durable` payload (durable tool state snapshot).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDurableData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "assistantMessageID")]
    pub assistant_message_id: String,
    pub id: String,
    #[serde(default)]
    pub data: Value,
}

/// `session.tool.progress` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolProgressData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "assistantMessageID")]
    pub assistant_message_id: String,
    pub id: String,
    pub metadata: Value,
}

/// `session.tool.success` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSuccessData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "assistantMessageID")]
    pub assistant_message_id: String,
    pub id: String,
    pub content: Vec<Value>,
    pub executed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

/// `session.tool.failed` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolFailedData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "assistantMessageID")]
    pub assistant_message_id: String,
    pub id: String,
    pub error: StructuredError,
    pub executed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

/// `session.message.content.updated` payload: the full assistant content
/// array for `messageID`. Content parts stay raw JSON here so unknown part
/// kinds never break decoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageContentUpdatedData {
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(rename = "messageID")]
    pub message_id: String,
    #[serde(default)]
    pub content: Vec<Value>,
}

/// `experimental.job.updated` payload: one background job's info.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobUpdatedData {
    pub info: JobInfo,
}

impl JobUpdatedData {
    /// The job's parent session id.
    pub fn session_id_value(&self) -> &str {
        &self.info.session_id
    }
}

/// Background job info (`Job.Info`): subagent, shell, and other job kinds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobInfo {
    pub kind: String,
    #[serde(default)]
    pub id: String,
    #[serde(rename = "sessionID")]
    pub session_id: String,
    #[serde(default)]
    pub status: String,
    #[serde(
        rename = "childSessionID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub child_session_id: Option<String>,
    #[serde(rename = "shellID", default, skip_serializing_if = "Option::is_none")]
    pub shell_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl SessionScoped for JobUpdatedData {
    fn session_id(&self) -> &str {
        self.session_id_value()
    }
}

/// `permission.asked` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionAskedData {
    pub id: String,
    #[serde(rename = "sessionID")]
    pub session_id: String,
    pub action: String,
    pub resources: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}
