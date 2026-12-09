//! Session gateway over the OpenCode server HTTP API (design D5, task 6.2).
//!
//! Opens an agent session per role invocation: the role's OpenCode agent
//! definition (installed by `unicron init`, design D6) and the role's
//! effective model are applied at session creation, the session runs in the
//! factory project directory, and transcripts are read back through
//! `list_messages` (the live transcript pane and failure evidence come
//! through here).
//!
//! Sessions are never deleted by the runner — they stay linked to the ticket
//! for the board's drill-down view. [`SessionGateway::close`] deletes the
//! OpenCode session and is reserved for explicit teardown (live smoke tests,
//! administrative cleanup).

use std::path::PathBuf;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use tracing::warn;
use unicron_core::{
    ActorRole, GatewayError, SessionGateway, SessionHandle, SessionRequest, TicketId,
    TranscriptEntry, USER_SPEAKER,
};
use unicron_opencode_client::{
    AssistantContent, ClientError, CreateSessionRequest, KnownContent, KnownMessage,
    MessageListQuery, MessageOutcome, MessagesResponse, ModelRef, OpenCodeClient, PromptRequest,
    SessionMessage,
};

/// Safety cap on transcript pagination so a broken cursor cannot loop
/// forever; 50 pages at the server's default page size is far beyond any
/// real session transcript.
const MAX_TRANSCRIPT_PAGES: usize = 50;

/// [`SessionGateway`] implementation driving the OpenCode server.
#[derive(Debug, Clone)]
pub struct OpenCodeSessionGateway {
    client: OpenCodeClient,
    /// Directory the agent sessions run in (the factory project root).
    directory: String,
}

impl OpenCodeSessionGateway {
    /// A gateway for `client`, opening sessions in `project_directory`
    /// (config `project.path`, resolved).
    pub fn new(client: OpenCodeClient, project_directory: impl Into<PathBuf>) -> Self {
        Self {
            client,
            directory: project_directory.into().to_string_lossy().into_owned(),
        }
    }
}

/// The title every session the gateway opens carries: `unicron <role> for
/// ticket <id>`. The transcript mirror parses this back out of
/// `session.created` events to bind sessions to tickets (task 5.2), so the
/// two must agree — this function (with [`parse_session_title`]) is the
/// single source of the convention.
pub fn session_title(role: ActorRole, ticket_id: TicketId) -> String {
    format!("unicron {role} for ticket {ticket_id}")
}

/// Parses a title produced by [`session_title`]: `None` for sessions that
/// were not started for a ticket (they are not bound and not mirrored).
pub fn parse_session_title(title: &str) -> Option<(ActorRole, TicketId)> {
    let rest = title.strip_prefix("unicron ")?;
    let (role, ticket) = rest.split_once(" for ticket ")?;
    let role = ActorRole::from_str(role).ok()?;
    Some((role, ticket.parse().ok()?))
}

impl SessionGateway for OpenCodeSessionGateway {
    async fn open(&self, request: SessionRequest) -> Result<SessionHandle, GatewayError> {
        let title = session_title(request.role, request.ticket_id);
        let mut create = CreateSessionRequest::new(title).with_agent(request.role.to_string());
        if let Some(model) = &request.model {
            create = create.with_model(model_ref(model)?);
        }
        create = create.with_location(self.directory.clone());

        let session = self
            .client
            .create_session(&create)
            .await
            .map_err(|error| client_error(error, "session creation"))?;

        Ok(SessionHandle {
            session_id: session.id,
            ticket_id: request.ticket_id,
            role: request.role,
            model: request.model,
            opened_at: Utc::now(),
        })
    }

    async fn send_prompt(&self, session_id: &str, prompt: String) -> Result<(), GatewayError> {
        self.client
            .prompt(session_id, &PromptRequest::new(prompt))
            .await
            .map(|_| ())
            .map_err(|error| client_error(error, session_id))
    }

    async fn transcript(&self, session_id: &str) -> Result<Vec<TranscriptEntry>, GatewayError> {
        let mut entries = Vec::new();
        let mut query = MessageListQuery::default();
        let mut pages = 0;
        loop {
            let response: MessagesResponse = self
                .client
                .list_messages(session_id, &query)
                .await
                .map_err(|error| client_error(error, session_id))?;
            for message in &response.data {
                if let Some(entry) = transcript_entry(message) {
                    entries.push(entry);
                }
            }
            pages += 1;
            match response.cursor.next.clone() {
                Some(cursor) if pages < MAX_TRANSCRIPT_PAGES => query.cursor = Some(cursor),
                Some(_) => {
                    // The cap tripped with a next cursor still pending: the
                    // transcript is truncated. A verdict read from a
                    // truncated tail could pass a step that failed — the
                    // verdict is unavailable, so the transcript fails (D5).
                    warn!(
                        session = %session_id,
                        pages,
                        "transcript truncated at the pagination cap"
                    );
                    return Err(GatewayError::Backend(
                        "transcript truncated at the pagination cap".to_string(),
                    ));
                }
                None => break,
            }
        }
        Ok(entries)
    }

    async fn close(&self, session_id: &str) -> Result<(), GatewayError> {
        self.client
            .delete_session(session_id)
            .await
            .map_err(|error| client_error(error, session_id))
    }
}

/// Parses a config-shaped model id `<provider>/<model>` into the wire type.
fn model_ref(model: &str) -> Result<ModelRef, GatewayError> {
    let (provider, id) = model.split_once('/').ok_or_else(|| {
        GatewayError::Backend(format!(
            "model `{model}` is missing a provider prefix: expected `<provider>/<model>`"
        ))
    })?;
    if provider.is_empty() || id.is_empty() {
        return Err(GatewayError::Backend(format!(
            "model `{model}` must be `<provider>/<model>` with both parts non-empty"
        )));
    }
    Ok(ModelRef {
        id: id.to_string(),
        provider_id: provider.to_string(),
        variant: None,
    })
}

/// Maps client errors onto the port's error type; a 404 means the session is
/// gone (deleted or never existed on this server).
fn client_error(error: ClientError, session: &str) -> GatewayError {
    match error.status() {
        Some(404) => GatewayError::SessionNotFound(session.to_string()),
        _ => GatewayError::Backend(error.to_string()),
    }
}

/// Maps one OpenCode transcript message onto a port transcript entry.
///
/// The projection keeps the kinds the board renders (users, assistant turns,
/// system/synthetic/idle markers, shell/compaction activity); message kinds
/// OpenCode adds later are skipped here rather than rendered blank — the
/// client crate keeps them decodable for the raw-transcript lane.
fn transcript_entry(message: &SessionMessage) -> Option<TranscriptEntry> {
    let (speaker, content, created) = match message {
        SessionMessage::Known(KnownMessage::User(m)) => {
            (USER_SPEAKER, m.text.clone(), m.time.created)
        }
        SessionMessage::Known(KnownMessage::Assistant(m)) => {
            let text = m
                .content
                .iter()
                .filter_map(|part| match part {
                    AssistantContent::Known(KnownContent::Text(text)) => Some(text.text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            ("assistant", text, m.time.created)
        }
        SessionMessage::Known(KnownMessage::System(m)) => {
            ("system", m.text.clone(), m.time.created)
        }
        SessionMessage::Known(KnownMessage::Synthetic(m)) => {
            ("synthetic", m.text.clone(), m.time.created)
        }
        SessionMessage::Known(KnownMessage::Idle(m)) => (
            SPEAKER_IDLE,
            run_marker(
                m.outcome,
                m.error.as_ref().map(|error| error.message.as_str()),
            ),
            m.time.created,
        ),
        SessionMessage::Known(KnownMessage::Shell(m)) => {
            ("shell", m.command.clone(), m.time.created)
        }
        SessionMessage::Known(KnownMessage::Compaction(m)) => {
            ("compaction", m.summary.clone(), m.time.created)
        }
        SessionMessage::Known(KnownMessage::Skill(m)) => ("skill", m.name.clone(), m.time.created),
        SessionMessage::Known(KnownMessage::AgentSwitched(m)) => {
            ("agent-switched", m.agent.clone(), m.time.created)
        }
        SessionMessage::Known(KnownMessage::ModelSwitched(m)) => (
            "model-switched",
            format!("{}/{}", m.model.provider_id, m.model.id),
            m.time.created,
        ),
        SessionMessage::Known(KnownMessage::LocationSwitched(m)) => {
            ("location-switched", String::new(), m.time.created)
        }
        SessionMessage::Unknown(_) => return None,
    };
    Some(TranscriptEntry {
        speaker: speaker.to_string(),
        content,
        at: epoch_millis_to_utc(Some(created)),
    })
}

/// Speaker names the two transcript renderers share: the gateway's
/// message-level path and the mirror's event-level path must spell them
/// identically, so the persisted transcript reads as one stream.
pub(crate) const SPEAKER_ASSISTANT: &str = "assistant";
pub(crate) const SPEAKER_IDLE: &str = "idle";

/// The run-marker text for an execution outcome: `run succeeded`,
/// `run interrupted`, or `run failed: <error>`. One formatter for both
/// renderers — they had drifted, the message-level path dropping the error
/// text the event-level path carried.
pub(crate) fn run_marker(outcome: MessageOutcome, error: Option<&str>) -> String {
    match outcome {
        MessageOutcome::Succeeded => "run succeeded".to_string(),
        MessageOutcome::Failed => match error.filter(|error| !error.is_empty()) {
            Some(error) => format!("run failed: {error}"),
            None => "run failed".to_string(),
        },
        MessageOutcome::Interrupted => "run interrupted".to_string(),
    }
}

/// OpenCode timestamps are epoch milliseconds (`created`, optional on the
/// event envelope); an absent or out-of-range stamp falls back to now.
pub(crate) fn epoch_millis_to_utc(millis: Option<f64>) -> DateTime<Utc> {
    millis
        .and_then(|millis| DateTime::from_timestamp_millis(millis as i64))
        .unwrap_or_else(Utc::now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_refs_parse_provider_and_id() {
        let model = model_ref("anthropic/claude-sonnet-4").expect("valid model");
        assert_eq!(model.provider_id, "anthropic");
        assert_eq!(model.id, "claude-sonnet-4");
        assert_eq!(model.variant, None);

        // Only the first '/' splits: model ids may contain slashes.
        let model = model_ref("provider/some/nested/id").expect("valid model");
        assert_eq!(model.provider_id, "provider");
        assert_eq!(model.id, "some/nested/id");

        for bad in ["", "no-slash", "/leading", "trailing/"] {
            assert!(model_ref(bad).is_err(), "`{bad}` must not parse as a model");
        }
    }

    #[test]
    fn transcript_entries_map_users_assistants_and_markers() {
        let user: SessionMessage = serde_json::from_str(
            r#"{"type":"user","id":"msg_1","time":{"created":1700000000000},"text":"hello"}"#,
        )
        .expect("user message");
        let entry = transcript_entry(&user).expect("entry");
        assert_eq!(entry.speaker, "user");
        assert_eq!(entry.content, "hello");
        assert_eq!(
            entry.at,
            DateTime::from_timestamp_millis(1_700_000_000_000).expect("valid timestamp")
        );

        let assistant: SessionMessage = serde_json::from_str(
            r#"{"type":"assistant","id":"msg_2","time":{"created":1700000001000},"agent":"verifier","model":{"id":"m","providerID":"p"},"content":[{"type":"text","text":"part one"},{"type":"text","text":"part two"}]}"#,
        )
        .expect("assistant message");
        let entry = transcript_entry(&assistant).expect("entry");
        assert_eq!(entry.speaker, "assistant");
        assert_eq!(entry.content, "part one\npart two");

        let idle: SessionMessage = serde_json::from_str(
            r#"{"type":"idle","id":"msg_3","time":{"created":1700000002000},"outcome":"succeeded"}"#,
        )
        .expect("idle message");
        let entry = transcript_entry(&idle).expect("entry");
        assert_eq!(entry.speaker, "idle");
        assert_eq!(entry.content, "run succeeded");
    }

    #[test]
    fn unknown_message_kinds_are_skipped_not_rendered_blank() {
        let unknown: SessionMessage =
            serde_json::from_str(r#"{"type":"brand-new-kind","id":"msg_4"}"#).expect("unknown");
        assert!(transcript_entry(&unknown).is_none());
    }

    #[test]
    fn session_titles_round_trip_through_the_binding_convention() {
        let ticket = unicron_core::Ticket::new("titled").id;
        let title = session_title(ActorRole::Gatekeeper, ticket);
        assert_eq!(title, format!("unicron gatekeeper for ticket {ticket}"));
        let (role, parsed) = parse_session_title(&title).expect("parses back");
        assert_eq!(role, ActorRole::Gatekeeper);
        assert_eq!(parsed, ticket);

        // Sessions not started for a ticket are not bound.
        assert!(parse_session_title("chatting about cookies").is_none());
        assert!(
            parse_session_title("unicron manager for ticket 00000000-0000-0000-0000-000000000000")
                .is_none()
        );
        assert!(parse_session_title("unicron planner for ticket not-a-uuid").is_none());
    }
}
