//! Typed API surface shared by the client.

pub mod event;
pub mod message;
pub mod session;

pub use event::{
    Event, EventEnvelope, ExecutionFailedData, ExecutionInterruptReason, ExecutionInterruptedData,
    InboxDeliveredData, JobInfo, JobUpdatedData, JobUpdatedEvent, KnownEvent,
    MessageContentUpdatedData, MessageContentUpdatedEvent, PermissionAskedData,
    ServerConnectedData, SessionCreatedData, SessionRefData, SessionStatus, SessionStatusData,
    StatusAction, StepEndedData, StepFailedData, StepRefData, StepStartedData, StreamDeltaData,
    StreamEndData, StreamStartData, ToolCalledData, ToolDurableData, ToolDurableEvent,
    ToolFailedData, ToolInputDeltaData, ToolInputDeltaEvent, ToolInputEndedData,
    ToolInputStartedData, ToolProgressData, ToolSuccessData,
};
pub use message::{
    AgentAttachment, AssistantContent, AssistantMessage, CompactionMessage, CompactionReason,
    CompactionStatus, Delivery, ErrorResponseBody, FileAttachment, FileSource, InboxUser,
    InboxUserPayload, KnownContent, KnownMessage, Mention, MessageOutcome, MessageTime,
    PromptRequest, ReasoningPart, ReasoningTime, RetryInfo, SessionMessage, ShellMessage,
    ShellOutput, ShellStatus, SkillAttachment, SkillMessage, StructuredError, SyntheticMessage,
    TextPart, ToolPart, ToolState, UserMessage,
};
pub use session::{
    ActiveSessions, CacheUsage, CreateSessionRequest, ListCursor, ListOrder, LocationRef,
    MessageListQuery, MessagesResponse, ModelRef, PermissionRule, RunCommandRequest, SessionActive,
    SessionActiveKind, SessionInfo, SessionListQuery, SessionTime, SessionsResponse,
    SwitchAgentRequest, TokenUsage,
};
