//! Transcript message types (`Session.Message.*`) and prompt request bodies.
//!
//! Known message kinds are modeled as typed structs; anything the server adds
//! later decodes into [`SessionMessage::Unknown`] so transcripts keep rendering
//! (design risk: "OpenCode API drift" — resilience over strictness).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::types::session::ModelRef;

/// Structured error carried inside messages and events (`Session.StructuredError`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructuredError {
    #[serde(rename = "type")]
    pub kind: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<ErrorResponseBody>,
    #[serde(
        rename = "retryAfterMs",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub retry_after_ms: Option<f64>,
}

/// Provider response body attached to a structured error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorResponseBody {
    pub body: String,
}

/// Timestamp block shared by non-assistant messages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageTime {
    pub created: f64,
}

/// Timestamp block of assistant messages (streaming milestones included).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssistantTime {
    pub created: f64,
    #[serde(
        rename = "firstToken",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub first_token: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub streamed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<f64>,
}

/// Outcome of a finished session run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageOutcome {
    Succeeded,
    Failed,
    Interrupted,
}

/// A message in a session transcript.
///
/// Untagged so that known kinds decode typed and unknown kinds fall through to
/// [`SessionMessage::Unknown`] (raw JSON, including its `type` field).
// DTO enum: the raw-JSON fallback variant is inherently much smaller than the
// typed variants; boxing typed variants would only hurt match ergonomics.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SessionMessage {
    Known(KnownMessage),
    Unknown(Value),
}

impl SessionMessage {
    /// The message's `type` discriminator, whatever the shape.
    pub fn kind(&self) -> &str {
        match self {
            SessionMessage::Known(known) => known.kind(),
            SessionMessage::Unknown(value) => value
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("unknown"),
        }
    }

    /// The message ID (`msg_…`), if present.
    pub fn id(&self) -> Option<&str> {
        match self {
            SessionMessage::Known(known) => Some(known.id()),
            SessionMessage::Unknown(value) => value.get("id").and_then(Value::as_str),
        }
    }
}

impl KnownMessage {
    fn kind(&self) -> &'static str {
        match self {
            KnownMessage::User(_) => "user",
            KnownMessage::Assistant(_) => "assistant",
            KnownMessage::System(_) => "system",
            KnownMessage::Synthetic(_) => "synthetic",
            KnownMessage::Idle(_) => "idle",
            KnownMessage::Skill(_) => "skill",
            KnownMessage::Shell(_) => "shell",
            KnownMessage::Compaction(_) => "compaction",
            KnownMessage::AgentSwitched(_) => "agent-switched",
            KnownMessage::ModelSwitched(_) => "model-switched",
            KnownMessage::LocationSwitched(_) => "location-switched",
        }
    }

    fn id(&self) -> &str {
        match self {
            KnownMessage::User(m) => &m.id,
            KnownMessage::Assistant(m) => &m.id,
            KnownMessage::System(m) => &m.id,
            KnownMessage::Synthetic(m) => &m.id,
            KnownMessage::Idle(m) => &m.id,
            KnownMessage::Skill(m) => &m.id,
            KnownMessage::Shell(m) => &m.id,
            KnownMessage::Compaction(m) => &m.id,
            KnownMessage::AgentSwitched(m) => &m.id,
            KnownMessage::ModelSwitched(m) => &m.id,
            KnownMessage::LocationSwitched(m) => &m.id,
        }
    }
}

/// The message kinds OpenCode defines today.
// DTO enum: variant sizes mirror the wire shapes (shell output, tool parts);
// the imbalance is inherent, not a design flaw.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum KnownMessage {
    User(UserMessage),
    Assistant(AssistantMessage),
    System(SystemMessage),
    Synthetic(SyntheticMessage),
    Idle(IdleMessage),
    Skill(SkillMessage),
    Shell(ShellMessage),
    Compaction(CompactionMessage),
    #[serde(rename = "agent-switched")]
    AgentSwitched(AgentSwitchedMessage),
    #[serde(rename = "model-switched")]
    ModelSwitched(ModelSwitchedMessage),
    #[serde(rename = "location-switched")]
    LocationSwitched(LocationSwitchedMessage),
}

/// A user prompt captured in the transcript.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserMessage {
    pub id: String,
    pub time: MessageTime,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<AgentAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<SkillAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

/// An assistant turn: text, reasoning, and tool parts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssistantMessage {
    pub id: String,
    pub time: AssistantTime,
    pub agent: String,
    pub model: ModelRef,
    pub content: Vec<AssistantContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<String>,
    #[serde(rename = "rawFinish", default, skip_serializing_if = "Option::is_none")]
    pub raw_finish: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<crate::types::session::TokenUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<StructuredError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<RetryInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

/// Retry bookkeeping on an assistant message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetryInfo {
    pub attempt: u64,
    pub at: f64,
    pub error: StructuredError,
}

/// A system message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemMessage {
    pub id: String,
    pub time: MessageTime,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// A synthetic (framework-generated) message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyntheticMessage {
    pub id: String,
    pub time: MessageTime,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Marks a finished run and its outcome.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdleMessage {
    pub id: String,
    pub time: MessageTime,
    pub outcome: MessageOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<StructuredError>,
}

/// A skill activation message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillMessage {
    pub id: String,
    pub time: MessageTime,
    pub skill: String,
    pub name: String,
    pub text: String,
}

/// Shell command status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShellStatus {
    Running,
    Exited,
    Timeout,
    Killed,
}

/// Captured shell output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShellOutput {
    pub output: String,
    pub cursor: u64,
    pub size: u64,
    pub truncated: bool,
}

/// A shell command run inside the session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellMessage {
    pub id: String,
    pub time: MessageTime,
    #[serde(rename = "shellID")]
    pub shell_id: String,
    pub command: String,
    pub status: ShellStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<ShellOutput>,
}

/// Compaction status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompactionStatus {
    Running,
    Completed,
    Failed,
}

/// Compaction trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompactionReason {
    Auto,
    Manual,
}

/// A context compaction entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionMessage {
    pub id: String,
    pub time: MessageTime,
    pub status: CompactionStatus,
    pub reason: CompactionReason,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<crate::types::session::TokenUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<StructuredError>,
}

/// An agent switch recorded in the transcript.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSwitchedMessage {
    pub id: String,
    pub time: MessageTime,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
}

/// A model switch recorded in the transcript.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelSwitchedMessage {
    pub id: String,
    pub time: MessageTime,
    pub model: ModelRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<ModelRef>,
}

/// A working-directory switch recorded in the transcript.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocationSwitchedMessage {
    pub id: String,
    pub time: MessageTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Value>,
    #[serde(rename = "projectID", default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
}

/// A content part of an assistant message.
///
/// Untagged for the same reason as [`SessionMessage`]: unknown part kinds stay
/// renderable instead of failing the whole transcript decode.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AssistantContent {
    Known(KnownContent),
    Unknown(Value),
}

/// The assistant content part kinds OpenCode defines today.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum KnownContent {
    Text(TextPart),
    Reasoning(ReasoningPart),
    Tool(ToolPart),
}

/// Text output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextPart {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<Value>,
}

/// Reasoning timestamps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReasoningTime {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<f64>,
}

/// Reasoning ("thinking") output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReasoningPart {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<ReasoningTime>,
}

/// Tool-call timestamps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolTime {
    pub created: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<f64>,
}

/// A tool invocation part.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolPart {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executed: Option<bool>,
    pub state: ToolState,
    pub time: ToolTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<Value>,
}

/// Tool execution state, discriminated by the `status` field.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum ToolState {
    Streaming {
        input: String,
    },
    Running {
        input: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<Value>,
    },
    Completed {
        input: Value,
        content: Vec<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<Value>,
    },
    Error {
        input: Value,
        error: StructuredError,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<Vec<Value>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<Value>,
    },
}

/// Where an attached file's bytes come from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum FileSource {
    Inline,
    Uri { uri: String },
}

/// Position of an @-mention inside the prompt text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mention {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// A file attached to a prompt (base64 or URI reference).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileAttachment {
    pub data: String,
    pub mime: String,
    pub source: FileSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mention: Option<Mention>,
}

/// An agent @-mentioned in the prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentAttachment {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mention: Option<Mention>,
}

/// A skill attached to a prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillAttachment {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mention: Option<Mention>,
}

/// How a prompt is delivered to a running session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Delivery {
    /// Deliver before the agent's next model call, even mid-work.
    Steer,
    /// Wait until the agent finishes its current work.
    Queue,
}

/// Request body for `POST /api/session/{id}/prompt`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptRequest {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<AgentAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<SkillAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<bool>,
}

impl PromptRequest {
    /// A plain-text prompt.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            files: Vec::new(),
            agents: Vec::new(),
            skills: Vec::new(),
            metadata: None,
            delivery: None,
            resume: None,
        }
    }
}

/// The user message recorded by the server for a prompt (`Session.Inbox.User`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxUser {
    pub id: String,
    #[serde(rename = "sessionID")]
    pub session_id: String,
    pub time: MessageTime,
    #[serde(rename = "type")]
    pub kind: String,
    pub payload: InboxUserPayload,
    pub delivery: Delivery,
}

/// The prompt payload echoed back by the server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxUserPayload {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<AgentAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<SkillAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}
