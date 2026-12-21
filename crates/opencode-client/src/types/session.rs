//! Session-related request and response types.
//!
//! Shapes verified against the live OpenCode server's `/openapi.json`
//! (see `openspec/changes/establish-factory-baseline/design.md`, D5).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Directory location reference (`Location.PublicRef` / `Location.Ref`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocationRef {
    pub directory: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

/// Model reference (`providerID/id` plus optional variant).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelRef {
    pub id: String,
    #[serde(rename = "providerID")]
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
}

/// Token usage accounting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input: f64,
    pub output: f64,
    pub reasoning: f64,
    pub cache: CacheUsage,
}

/// Cache read/write token counts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CacheUsage {
    pub read: f64,
    pub write: f64,
}

/// Creation/update timestamps (epoch milliseconds).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionTime {
    pub created: f64,
    pub updated: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<f64>,
}

/// A permission rule attached to a session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionRule {
    pub action: String,
    pub resource: String,
    pub effect: String,
}

/// Request body for `PATCH /api/session/{id}`.
#[derive(Debug, Clone, Serialize)]
pub struct UpdateSessionPermissionsRequest {
    pub permissions: Vec<PermissionRule>,
}

/// A session as returned by the OpenCode server (`Session.Info`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    #[serde(rename = "projectID")]
    pub project_id: String,
    pub cost: f64,
    pub tokens: TokenUsage,
    pub time: SessionTime,
    pub location: LocationRef,
    #[serde(rename = "parentID", default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<PermissionRule>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
}

/// Request body for `POST /api/session`.
///
/// All fields are optional on the wire; unset fields are omitted so retries
/// with a fixed `id` are safe (the server returns the existing session).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateSessionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(rename = "parentID", default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<LocationRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<PermissionRule>>,
}

impl CreateSessionRequest {
    /// A create request that only names the session.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: Some(title.into()),
            ..Self::default()
        }
    }

    /// Set the agent (role) that runs the session, e.g. `planner`.
    pub fn with_agent(mut self, agent: impl Into<String>) -> Self {
        self.agent = Some(agent.into());
        self
    }

    /// Pin the model used by the session.
    pub fn with_model(mut self, model: ModelRef) -> Self {
        self.model = Some(model);
        self
    }

    /// Set the directory the session works in.
    pub fn with_location(mut self, directory: impl Into<String>) -> Self {
        self.location = Some(LocationRef {
            directory: directory.into(),
            workspace_id: None,
        });
        self
    }
}

/// Request body for `POST /api/session/{id}/command`.
///
/// Matches the server schema: `name` and `text` are required, and the body
/// rejects unknown properties — the builder form sends only those two fields.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunCommandRequest {
    pub name: String,
    #[serde(default)]
    pub text: String,
}

impl RunCommandRequest {
    /// A command invocation; `text` carries the command's arguments (empty
    /// for commands such as `init` that take none).
    pub fn new(name: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            text: text.into(),
        }
    }
}

/// Request body for `POST /api/session/{id}/agent`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchAgentRequest {
    pub agent: String,
}

/// Request body for `POST /api/session/{id}/model`: the server schema
/// requires `model` (`Model.Ref`) and rejects unknown properties.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchModelRequest {
    pub model: ModelRef,
}

/// Query parameters for `GET /api/session`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SessionListQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<ListOrder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// Query parameters for `GET /api/session/{id}/message`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct MessageListQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<ListOrder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// Page ordering accepted by the list endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ListOrder {
    Asc,
    Desc,
}

/// Opaque pagination cursor returned by list endpoints.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ListCursor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

/// Response of `GET /api/session`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionsResponse {
    pub data: Vec<SessionInfo>,
    #[serde(default)]
    pub cursor: ListCursor,
}

/// Response of `GET /api/session/{id}/message`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessagesResponse {
    pub data: Vec<crate::types::message::SessionMessage>,
    #[serde(default)]
    pub cursor: ListCursor,
}

/// Liveness state of one active session (`SessionActive`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionActive {
    #[serde(rename = "type")]
    pub kind: SessionActiveKind,
}

/// The session liveness state kind; currently only `running` exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionActiveKind {
    Running,
}

/// Response of `GET /api/session/active`: session ID to liveness state.
pub type ActiveSessions = BTreeMap<String, SessionActive>;
