//! Session gateway over the OpenCode server HTTP API (design D5, task 6.2).
//!
//! Opens an agent session per role invocation: the role's OpenCode agent
//! definition (installed by `unicron init`, design D6) and the role's
//! effective model are applied at session creation, the session runs in the
//! request's directory — the ticket's stamped project, with the constructor
//! directory as the fallback for requests that carry none (D4 of
//! create-projects-on-volume) — and transcripts are read back through
//! `list_messages` (the live transcript pane and failure evidence come
//! through here).
//!
//! Sessions are never deleted by the runner — they stay linked to the ticket
//! for the board's drill-down view. [`SessionGateway::close`] deletes the
//! OpenCode session and is reserved for explicit teardown (live smoke tests,
//! administrative cleanup).

use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::Value;
use tracing::warn;
use unicron_core::{
    ActorRole, GatewayError, SessionGateway, SessionHandle, SessionRequest, TOOL_ERROR_MAX_CHARS,
    TOOL_INPUT_MAX_CHARS, TOOL_OUTPUT_MAX_CHARS, TicketId, TranscriptEntry, TranscriptModel,
    TranscriptToolCall, USER_SPEAKER, sanitize_tool_text,
};
use unicron_opencode_client::types::message::{ShellMessage, ShellStatus};
use unicron_opencode_client::{
    AssistantContent, ClientError, CreateSessionRequest, KnownContent, KnownMessage,
    MessageListQuery, MessageOutcome, MessagesResponse, ModelRef, OpenCodeClient, PermissionRule,
    PromptRequest, SessionInfo, SessionMessage, ToolPart, ToolState,
};

/// Safety cap on transcript pagination so a broken cursor cannot loop
/// forever; 50 pages at the server's default page size is far beyond any
/// real session transcript.
const MAX_TRANSCRIPT_PAGES: usize = 50;

/// How long `send_prompt` waits for the session to report idle after the
/// prompt was delivered. The agent runs in the background: current OpenCode
/// builds answer the prompt POST as soon as the prompt is recorded (probed
/// live at ~8 ms on the shipped build), while older builds held the POST
/// until the run finished. The transcript a step reads its verdict from is
/// only complete once the run is, and `SessionInfo.time.idle` marks exactly
/// that: absent until a run completes, set when one does (probed live).
/// A session may serve more than one prompt (a selection turn then the task
/// prompt), so completion checks the idle marker against the delivered
/// prompt's creation rather than mere presence. Sixty minutes: real steps take
/// minutes (the live planner proof ran ~14), and a false timeout would
/// discard a run that was still making progress.
const PROMPT_COMPLETION_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// Interval between completion probes.
const PROMPT_COMPLETION_POLL: Duration = Duration::from_secs(1);
/// Total timeout for one completion probe — each probe is its own HTTP GET,
/// and a hung probe must not consume the whole budget.
const PROMPT_PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// Total timeout for the prompt POST itself. A dropped connection must not
/// park the step forever; on expiry the prompt was almost certainly
/// delivered, so the wait falls through to the completion poll instead of
/// re-delivering (a re-delivery would run the agent twice).
const PROMPT_DELIVERY_TIMEOUT: Duration = Duration::from_secs(60);

/// The completion-poll knobs, overridable in tests; production uses the
/// `PROMPT_*` constants via [`Default`].
#[derive(Debug, Clone, Copy)]
struct PromptTimeouts {
    delivery: Duration,
    completion: Duration,
    poll: Duration,
    probe: Duration,
}

impl Default for PromptTimeouts {
    fn default() -> Self {
        Self {
            delivery: PROMPT_DELIVERY_TIMEOUT,
            completion: PROMPT_COMPLETION_TIMEOUT,
            poll: PROMPT_COMPLETION_POLL,
            probe: PROMPT_PROBE_TIMEOUT,
        }
    }
}

/// [`SessionGateway`] implementation driving the OpenCode server.
#[derive(Debug, Clone)]
pub struct OpenCodeSessionGateway {
    client: OpenCodeClient,
    /// The fallback directory agent sessions run in: the factory project
    /// root this gateway was constructed with, used only for requests that
    /// carry no directory of their own (D4 of create-projects-on-volume).
    directory: String,
    /// Completion-poll knobs (the `PROMPT_*` constants in production).
    timeouts: PromptTimeouts,
}

impl OpenCodeSessionGateway {
    /// A gateway for `client`. `project_directory` (config `project.path`,
    /// resolved) is the fallback location: a request that carries a
    /// `directory` (the ticket's stamped project) opens the session there
    /// instead (D4 of create-projects-on-volume).
    pub fn new(client: OpenCodeClient, project_directory: impl Into<PathBuf>) -> Self {
        Self {
            client,
            directory: project_directory.into().to_string_lossy().into_owned(),
            timeouts: PromptTimeouts::default(),
        }
    }

    #[cfg(test)]
    fn with_timeouts(mut self, timeouts: PromptTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Whether the session detail reports the run this prompt started as
    /// finished. A reused session keeps the previous run's `time.idle` until
    /// the new run completes, so mere presence is not enough: the idle
    /// timestamp must be at or after the prompt message's creation (or, when
    /// the prompt response was lost to a delivery timeout, must have advanced
    /// past the baseline idle marker captured before the prompt).
    fn run_finished(
        info: &SessionInfo,
        prompt_created: Option<f64>,
        baseline_idle: Option<f64>,
    ) -> bool {
        let Some(idle) = info.time.idle else {
            return false;
        };
        if let Some(created) = prompt_created {
            return idle >= created;
        }
        match baseline_idle {
            Some(previous) => idle > previous,
            None => true,
        }
    }

    /// Waits until the run the prompt started has finished: polls
    /// `GET /api/session/{id}` until `time.idle` marks the end of this run
    /// (see [`Self::run_finished`]). A probe that errors or times out is
    /// retried until the budget runs out (transient server blips are not
    /// step failures); a 404 fails fast — the session is gone and will not
    /// come back. After the budget, keep polling until termination is known
    /// before returning the timeout failure.
    async fn wait_for_completion(
        &self,
        session_id: &str,
        prompt_created: Option<f64>,
        baseline_idle: Option<f64>,
    ) -> Result<(), GatewayError> {
        let deadline = tokio::time::Instant::now() + self.timeouts.completion;
        let mut timed_out = false;
        loop {
            if !timed_out && tokio::time::Instant::now() >= deadline {
                timed_out = true;
                warn!(session = %session_id, "completion budget expired; waiting for termination before retrying");
            }
            let probe =
                tokio::time::timeout(self.timeouts.probe, self.client.get_session(session_id));
            match probe.await {
                Ok(Ok(info)) if Self::run_finished(&info, prompt_created, baseline_idle) => {
                    if timed_out || tokio::time::Instant::now() >= deadline {
                        return Err(GatewayError::Backend(format!(
                            "session {session_id} did not go idle within {}s",
                            self.timeouts.completion.as_secs()
                        )));
                    }
                    return Ok(());
                }
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    if error.status() == Some(404) {
                        return Err(GatewayError::SessionNotFound(session_id.to_string()));
                    }
                    warn!(session = %session_id, "completion probe failed; retrying: {error}");
                }
                Err(_) => {
                    warn!(
                        session = %session_id,
                        probe = ?self.timeouts.probe,
                        "completion probe timed out; retrying"
                    );
                }
            }
            tokio::time::sleep(self.timeouts.poll).await;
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
        // The session runs where the ticket's project is: the request's
        // directory (its stamped project) first, this gateway's constructor
        // directory as the fallback for requests that carry none (D4).
        create = create.with_location(
            request
                .directory
                .clone()
                .unwrap_or_else(|| self.directory.clone()),
        );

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
        // Capture the idle marker before delivering the prompt: a reused
        // session (a selection turn followed by the task prompt) keeps the
        // earlier run's `time.idle`, so its presence alone would look like
        // the new run already finished before the task answer exists.
        let baseline_idle = match self.client.get_session(session_id).await {
            Ok(info) => info.time.idle,
            Err(error) if error.status() == Some(404) => {
                return Err(GatewayError::SessionNotFound(session_id.to_string()));
            }
            Err(error) => {
                return Err(GatewayError::Backend(format!(
                    "could not read session {session_id} before prompt delivery: {error}"
                )));
            }
        };
        // Deliver the prompt, capped: a dropped connection must not park the
        // step forever (reqwest sets no total timeout by default). On expiry
        // the prompt was almost certainly delivered — the wait falls through
        // to the completion poll rather than re-delivering, which would run
        // the agent twice.
        let request = PromptRequest::new(prompt);
        let delivery = self.client.prompt(session_id, &request);
        let prompt_created = match tokio::time::timeout(self.timeouts.delivery, delivery).await {
            Ok(Ok(inbox)) => Some(inbox.time.created),
            Ok(Err(error)) => return Err(client_error(error, session_id)),
            Err(_) => {
                warn!(
                    session = %session_id,
                    delivery = ?self.timeouts.delivery,
                    "prompt POST did not return in time; polling for completion anyway"
                );
                None
            }
        };
        self.wait_for_completion(session_id, prompt_created, baseline_idle)
            .await
    }

    async fn send_prompt_without_tools(
        &self,
        session_id: &str,
        prompt: String,
    ) -> Result<(), GatewayError> {
        let original = self
            .client
            .get_session(session_id)
            .await
            .map_err(|error| client_error(error, session_id))?
            .permissions
            .unwrap_or_default();
        let denied = vec![PermissionRule {
            action: "*".to_string(),
            resource: "*".to_string(),
            effect: "deny".to_string(),
        }];
        self.client
            .update_session_permissions(session_id, denied.clone())
            .await
            .map_err(|error| client_error(error, session_id))?;
        let updated = self
            .client
            .get_session(session_id)
            .await
            .map_err(|error| client_error(error, session_id))?;
        if updated.permissions.as_ref() != Some(&denied) {
            return Err(GatewayError::Backend(
                "session did not apply tool-denial permissions".to_string(),
            ));
        }

        // On any uncertain delivery or completion error, leave the session
        // denied: restoring while a run may still be active enables tools.
        self.send_prompt(session_id, prompt).await?;

        self.client
            .update_session_permissions(session_id, original.clone())
            .await
            .map_err(|error| client_error(error, session_id))?;
        let restored = self
            .client
            .get_session(session_id)
            .await
            .map_err(|error| client_error(error, session_id))?;
        if restored.permissions.unwrap_or_default() != original {
            return Err(GatewayError::Backend(
                "session did not restore its original permissions".to_string(),
            ));
        }
        Ok(())
    }

    async fn switch_agent(&self, session_id: &str, agent: &str) -> Result<(), GatewayError> {
        self.client
            .switch_agent(session_id, agent)
            .await
            .map_err(|error| client_error(error, session_id))
    }

    async fn switch_model(&self, session_id: &str, model: &str) -> Result<(), GatewayError> {
        let model = model_ref(model)?;
        self.client
            .switch_model(session_id, &model)
            .await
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
        // The message list arrives newest-first (the terminal idle marker is
        // its head). The transcript is chronological: sort by timestamp — a
        // stable sort keeps same-instant entries in list order — so "the last
        // assistant message" is the run's actual final answer, not its
        // opening line (found live: the verdict line sat in the newest
        // message while the runner graded the oldest one).
        entries.sort_by_key(|entry| entry.at);
        Ok(entries)
    }

    async fn close(&self, session_id: &str) -> Result<(), GatewayError> {
        self.client
            .delete_session(session_id)
            .await
            .map_err(|error| client_error(error, session_id))
    }
}

/// Parses a config-shaped model id `<provider>/<model>` with an optional
/// `#<variant>` suffix into the wire type. Only the first `/` splits the
/// provider from the model id (model ids may contain nested `/`); at most one
/// `#` separator is accepted; provider, model id, and variant (when present)
/// must be non-empty and whitespace-free.
fn model_ref(model: &str) -> Result<ModelRef, GatewayError> {
    if model.chars().any(char::is_whitespace) {
        return Err(GatewayError::Backend(format!(
            "model `{model}` must not contain whitespace: expected `<provider>/<model>#<variant>`"
        )));
    }
    let mut parts = model.split('#');
    let selector = parts.next().unwrap_or_default();
    let variant = parts.next();
    if parts.next().is_some() {
        return Err(GatewayError::Backend(format!(
            "model `{model}` contains more than one `#`: expected at most `<provider>/<model>#<variant>`"
        )));
    }
    let (provider, id) = selector.split_once('/').ok_or_else(|| {
        GatewayError::Backend(format!(
            "model `{model}` is missing a provider prefix: expected `<provider>/<model>`"
        ))
    })?;
    if provider.is_empty() || id.is_empty() {
        return Err(GatewayError::Backend(format!(
            "model `{model}` must be `<provider>/<model>` with both parts non-empty"
        )));
    }
    if variant == Some("") {
        return Err(GatewayError::Backend(format!(
            "model `{model}` has an empty `#variant`; expected `<provider>/<model>#<variant>`"
        )));
    }
    Ok(ModelRef {
        id: id.to_string(),
        provider_id: provider.to_string(),
        variant: variant.map(str::to_string),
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
    let (speaker, content, created, model, previous_model) = match message {
        SessionMessage::Known(KnownMessage::User(m)) => {
            (USER_SPEAKER, m.text.clone(), m.time.created, None, None)
        }
        SessionMessage::Known(KnownMessage::Assistant(m)) => {
            let mut text = m
                .content
                .iter()
                .filter_map(|part| match part {
                    AssistantContent::Known(KnownContent::Text(text)) => Some(text.text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            // Tool/action summaries survive in the durable fallback: the
            // assistant entry is kept even when it carries only tools (no
            // text parts), appending one marker line per tool call.
            for part in &m.content {
                if let AssistantContent::Known(KnownContent::Tool(tool)) = part {
                    text.push_str(&format!(
                        "\n[tool {} — {}]",
                        tool.name,
                        tool_state_label(&tool.state)
                    ));
                }
            }
            (
                "assistant",
                text,
                m.time.created,
                Some(core_transcript_model(&m.model)),
                None,
            )
        }
        SessionMessage::Known(KnownMessage::System(m)) => {
            ("system", m.text.clone(), m.time.created, None, None)
        }
        SessionMessage::Known(KnownMessage::Synthetic(m)) => {
            ("synthetic", m.text.clone(), m.time.created, None, None)
        }
        SessionMessage::Known(KnownMessage::Idle(m)) => (
            SPEAKER_IDLE,
            run_marker(
                m.outcome,
                m.error.as_ref().map(|error| error.message.as_str()),
            ),
            m.time.created,
            None,
            None,
        ),
        SessionMessage::Known(KnownMessage::Shell(m)) => {
            ("shell", m.command.clone(), m.time.created, None, None)
        }
        SessionMessage::Known(KnownMessage::Compaction(m)) => {
            ("compaction", m.summary.clone(), m.time.created, None, None)
        }
        SessionMessage::Known(KnownMessage::Skill(m)) => {
            ("skill", m.name.clone(), m.time.created, None, None)
        }
        SessionMessage::Known(KnownMessage::AgentSwitched(m)) => (
            "agent-switched",
            m.agent.clone(),
            m.time.created,
            None,
            None,
        ),
        SessionMessage::Known(KnownMessage::ModelSwitched(m)) => {
            let current = core_transcript_model(&m.model);
            let previous = m.previous.as_ref().map(core_transcript_model);
            let content = match &previous {
                Some(previous) => format!(
                    "Model changed from {} to {}",
                    previous.describe(),
                    current.describe()
                ),
                None => format!("Model set to {}", current.describe()),
            };
            (
                "model-switched",
                content,
                m.time.created,
                Some(current),
                previous,
            )
        }
        SessionMessage::Known(KnownMessage::LocationSwitched(m)) => (
            "location-switched",
            String::new(),
            m.time.created,
            None,
            None,
        ),
        SessionMessage::Unknown(_) => return None,
    };
    let tools = match message {
        SessionMessage::Known(KnownMessage::Assistant(m)) => m
            .content
            .iter()
            .filter_map(|part| match part {
                AssistantContent::Known(KnownContent::Tool(tool)) => {
                    Some(tool_call_from_part(&m.id, tool))
                }
                _ => None,
            })
            .collect(),
        SessionMessage::Known(KnownMessage::Shell(shell)) => vec![tool_call_from_shell(shell)],
        _ => Vec::new(),
    };
    Some(TranscriptEntry {
        speaker: speaker.to_string(),
        content,
        at: epoch_millis_to_utc(Some(created)),
        model,
        previous_model,
        tools,
    })
}

fn bounded_tool_text(value: Option<String>, max_chars: usize) -> Option<String> {
    let value = value.filter(|text| !text.is_empty())?;
    Some(sanitize_tool_text(&value, max_chars).0)
}

fn tool_content_text(content: &[Value]) -> Option<String> {
    let texts: Vec<&str> = content
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect();
    (!texts.is_empty()).then(|| texts.join("\n"))
}

fn value_to_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string(other).unwrap_or_else(|_| other.to_string()),
    }
}

fn exit_from_metadata(metadata: Option<&Value>) -> Option<String> {
    let map = metadata?.as_object()?;
    for key in ["exit", "exitCode", "exit_code"] {
        if let Some(value) = map.get(key) {
            return Some(value_to_text(value));
        }
    }
    None
}

fn tool_call_from_part(message_id: &str, tool: &ToolPart) -> TranscriptToolCall {
    let (status, input_value, output_value, error_value, metadata) = match &tool.state {
        ToolState::Streaming { input } => ("streaming", Some(input.clone()), None, None, None),
        ToolState::Running { input, metadata } => (
            "running",
            Some(value_to_text(input)),
            None,
            None,
            metadata.as_ref(),
        ),
        ToolState::Completed {
            input,
            content,
            metadata,
        } => (
            "completed",
            Some(value_to_text(input)),
            tool_content_text(content),
            None,
            metadata.as_ref(),
        ),
        ToolState::Error {
            input,
            error,
            content,
            metadata,
        } => (
            "error",
            Some(value_to_text(input)),
            content.as_deref().and_then(tool_content_text),
            Some(if error.message.is_empty() {
                error.kind.clone()
            } else {
                error.message.clone()
            }),
            metadata.as_ref(),
        ),
    };
    let (output, output_truncated) = match output_value {
        Some(text) => {
            let (bounded, truncated) = sanitize_tool_text(&text, TOOL_OUTPUT_MAX_CHARS);
            (Some(bounded), truncated)
        }
        None => (None, false),
    };
    let error = error_value.and_then(|text| bounded_tool_text(Some(text), TOOL_ERROR_MAX_CHARS));
    TranscriptToolCall {
        id: tool.id.clone(),
        name: tool.name.clone(),
        status: status.to_string(),
        input: bounded_tool_text(input_value, TOOL_INPUT_MAX_CHARS),
        output,
        output_truncated,
        output_ref: Some(format!("opencode://message/{message_id}/tool/{}", tool.id)),
        exit: exit_from_metadata(metadata),
        error,
    }
}

fn shell_status_label(status: ShellStatus) -> &'static str {
    match status {
        ShellStatus::Running => "running",
        ShellStatus::Exited => "completed",
        ShellStatus::Timeout => "timeout",
        ShellStatus::Killed => "killed",
    }
}

fn tool_call_from_shell(shell: &ShellMessage) -> TranscriptToolCall {
    let raw_output = shell.output.as_ref().map(|output| output.output.clone());
    let (output, mut truncated) = match raw_output {
        Some(text) => {
            let (bounded, truncated) = sanitize_tool_text(&text, TOOL_OUTPUT_MAX_CHARS);
            (Some(bounded), truncated)
        }
        None => (None, false),
    };
    if shell.output.as_ref().is_some_and(|output| output.truncated) {
        truncated = true;
    }
    TranscriptToolCall {
        id: shell.shell_id.clone(),
        name: "shell".to_string(),
        status: shell_status_label(shell.status).to_string(),
        input: bounded_tool_text(Some(shell.command.clone()), TOOL_INPUT_MAX_CHARS),
        output,
        output_truncated: truncated,
        output_ref: Some(format!(
            "opencode://message/{}/shell/{}",
            shell.id, shell.shell_id
        )),
        exit: shell.exit.as_ref().map(value_to_text),
        error: None,
    }
}

fn core_transcript_model(model: &ModelRef) -> TranscriptModel {
    TranscriptModel {
        provider: model.provider_id.clone(),
        id: model.id.clone(),
        variant: model.variant.clone(),
    }
}

/// The tool state label shared with the server's transcript mapper:
/// `streaming`, `running`, `completed`, or `error`.
fn tool_state_label(state: &ToolState) -> &'static str {
    match state {
        ToolState::Streaming { .. } => "streaming",
        ToolState::Running { .. } => "running",
        ToolState::Completed { .. } => "completed",
        ToolState::Error { .. } => "error",
    }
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

/// The failure an idle run marker reports: `run failed: <error>` or
/// `run interrupted`. `None` for a succeeded run (or any other text) — one
/// matcher for the marker [`run_marker`] writes, so the runner's
/// terminal-outcome check cannot drift from the writer.
pub(crate) fn run_marker_failure(marker: &str) -> Option<String> {
    if let Some(error) = marker.strip_prefix("run failed: ") {
        return Some(error.to_string());
    }
    match marker {
        "run failed" => Some("the run failed without an error message".to_string()),
        "run interrupted" => Some("the run was interrupted".to_string()),
        _ => None,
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

        // The factory's built-in default: provider `litellm`, model id
        // `deepseek-ai/DeepSeek-V4-Flash` (itself contains a slash).
        let model = model_ref("litellm/deepseek-ai/DeepSeek-V4-Flash").expect("valid model");
        assert_eq!(model.provider_id, "litellm");
        assert_eq!(model.id, "deepseek-ai/DeepSeek-V4-Flash");

        for bad in ["", "no-slash", "/leading", "trailing/"] {
            assert!(model_ref(bad).is_err(), "`{bad}` must not parse as a model");
        }
    }

    #[test]
    fn model_refs_parse_variants_and_preserve_nested_ids() {
        let model = model_ref("anthropic/claude-sonnet-4#low").expect("valid variant");
        assert_eq!(model.provider_id, "anthropic");
        assert_eq!(model.id, "claude-sonnet-4");
        assert_eq!(model.variant.as_deref(), Some("low"));

        let model =
            model_ref("litellm/deepseek-ai/DeepSeek-V4-Flash#low").expect("nested model id");
        assert_eq!(model.provider_id, "litellm");
        assert_eq!(model.id, "deepseek-ai/DeepSeek-V4-Flash");
        assert_eq!(model.variant.as_deref(), Some("low"));
    }

    #[test]
    fn model_refs_reject_invalid_variants_and_whitespace() {
        for bad in [
            "p/m#", "#low", "p/m#a#b", "p/m#a#", " p/m", "p/m ", "p /m", "p/ m", "p/m#low ",
            "p/m #low", "p/m#lo w",
        ] {
            let error = model_ref(bad).expect_err("invalid model reference");
            assert!(
                matches!(error, GatewayError::Backend(_)),
                "`{bad}` must fail as a backend error naming the model: {error}"
            );
            assert!(
                error.to_string().contains(bad),
                "the error names the offending model `{bad}`: {error}"
            );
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
    fn transcript_assistant_entries_keep_tool_summaries_even_without_text() {
        let assistant: SessionMessage = serde_json::from_str(
            r#"{"type":"assistant","id":"msg_tool","time":{"created":1700000003000},"agent":"verifier","model":{"id":"m","providerID":"p","variant":"high"},"content":[{"type":"tool","id":"t1","name":"read","state":{"status":"completed","input":{},"content":[]},"time":{"created":1700000003000}},{"type":"tool","id":"t2","name":"shell","state":{"status":"running","input":{}},"time":{"created":1700000003001}}]}"#,
        )
        .expect("assistant message with tools");
        let entry = transcript_entry(&assistant).expect("tool-only assistant entry is kept");
        assert_eq!(entry.speaker, "assistant");
        assert_eq!(
            entry.content,
            "\n[tool read — completed]\n[tool shell — running]"
        );
        assert_eq!(
            entry.at,
            DateTime::from_timestamp_millis(1_700_000_003_000).expect("valid timestamp")
        );
        let model = entry.model.expect("model preserved");
        assert_eq!(model.model_ref(), "p/m");
        assert_eq!(model.effort(), "high");
    }

    #[test]
    fn unknown_message_kinds_are_skipped_not_rendered_blank() {
        let unknown: SessionMessage =
            serde_json::from_str(r#"{"type":"brand-new-kind","id":"msg_4"}"#).expect("unknown");
        assert!(transcript_entry(&unknown).is_none());
    }

    #[test]
    fn run_marker_failures_round_trip_through_the_writer() {
        assert_eq!(
            run_marker_failure(&run_marker(
                MessageOutcome::Failed,
                Some("provider refused")
            )),
            Some("provider refused".to_string())
        );
        assert_eq!(
            run_marker_failure(&run_marker(MessageOutcome::Failed, None)),
            Some("the run failed without an error message".to_string())
        );
        assert_eq!(
            run_marker_failure(&run_marker(MessageOutcome::Interrupted, None)),
            Some("the run was interrupted".to_string())
        );
        assert_eq!(
            run_marker_failure(&run_marker(MessageOutcome::Succeeded, None)),
            None,
            "a succeeded run reports no failure"
        );
        assert_eq!(run_marker_failure("something else entirely"), None);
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

/// The prompt completion poll against a stub OpenCode server: the prompt
/// POST returns while the run is still in flight (as the shipped OpenCode
/// build does), so `send_prompt` polls the session detail until it reports
/// idle before letting the step read the transcript (amendment task 4.1).
#[cfg(test)]
mod tool_free_selection {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    #[derive(Clone, Copy, PartialEq)]
    enum Failure {
        None,
        DenyPatch,
        DenyIgnored,
        Prompt,
        RestorePatch,
        RestoreIgnored,
    }

    struct State {
        permissions: Option<Value>,
        patches: usize,
        prompt_permissions: Vec<Option<Value>>,
    }

    fn info(permissions: &Option<Value>) -> Value {
        let mut info = json!({
            "id": "ses_selection", "projectID": "project", "cost": 0,
            "tokens": {"input": 0, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 0}},
            "time": {"created": 1, "updated": 3, "idle": 3},
            "location": {"directory": "/work"}
        });
        if let Some(permissions) = permissions {
            info["permissions"] = permissions.clone();
        }
        json!({"data": info})
    }

    async fn setup(
        original: Option<Value>,
        failure: Failure,
    ) -> (MockServer, OpenCodeSessionGateway, Arc<Mutex<State>>) {
        let server = MockServer::start().await;
        let state = Arc::new(Mutex::new(State {
            permissions: original,
            patches: 0,
            prompt_permissions: Vec::new(),
        }));
        let detail = state.clone();
        Mock::given(method("GET"))
            .and(path("/api/session/ses_selection"))
            .respond_with(move |_: &Request| {
                ResponseTemplate::new(200).set_body_json(info(&detail.lock().unwrap().permissions))
            })
            .mount(&server)
            .await;
        let changes = state.clone();
        Mock::given(method("PATCH"))
            .and(path("/api/session/ses_selection"))
            .respond_with(move |request: &Request| {
                let mut state = changes.lock().unwrap();
                state.patches += 1;
                if (state.patches == 1 && failure == Failure::DenyPatch)
                    || (state.patches == 2 && failure == Failure::RestorePatch)
                {
                    return ResponseTemplate::new(500);
                }
                if !((state.patches == 1 && failure == Failure::DenyIgnored)
                    || (state.patches == 2 && failure == Failure::RestoreIgnored))
                {
                    let body: Value = serde_json::from_slice(&request.body).unwrap();
                    state.permissions = Some(body["permissions"].clone());
                }
                ResponseTemplate::new(204)
            })
            .mount(&server)
            .await;
        let prompts = state.clone();
        Mock::given(method("POST"))
            .and(path("/api/session/ses_selection/prompt"))
            .respond_with(move |_: &Request| {
                let mut state = prompts.lock().unwrap();
                let current = state.permissions.clone();
                state.prompt_permissions.push(current);
                if failure == Failure::Prompt {
                    return ResponseTemplate::new(500);
                }
                ResponseTemplate::new(200).set_body_json(json!({
                    "data": {"id": "msg", "sessionID": "ses_selection",
                        "time": {"created": 2}, "type": "user",
                        "payload": {"text": "prompt"}, "delivery": "steer"}
                }))
            })
            .mount(&server)
            .await;
        let gateway =
            OpenCodeSessionGateway::new(OpenCodeClient::new(&server.uri()).unwrap(), "/work");
        (server, gateway, state)
    }

    #[tokio::test]
    async fn selection_denies_tools_and_restores_original_rules_before_task() {
        let deny = json!([{"action":"*", "resource":"*", "effect":"deny"}]);
        let original = json!([
            {"action":"edit", "resource":"secret/*", "effect":"deny"},
            {"action":"read", "resource":"*", "effect":"allow"}
        ]);
        for before in [None, Some(original.clone())] {
            let (_server, gateway, state) = setup(before.clone(), Failure::None).await;
            gateway
                .send_prompt_without_tools("ses_selection", "select".into())
                .await
                .unwrap();
            gateway
                .send_prompt("ses_selection", "task".into())
                .await
                .unwrap();
            let state = state.lock().unwrap();
            assert_eq!(state.patches, 2);
            assert_eq!(
                state.prompt_permissions,
                vec![Some(deny.clone()), Some(before.unwrap_or(json!([])))]
            );
        }
    }

    #[tokio::test]
    async fn selection_fails_closed_if_switch_delivery_or_restoration_fails() {
        for failure in [
            Failure::DenyPatch,
            Failure::DenyIgnored,
            Failure::Prompt,
            Failure::RestorePatch,
            Failure::RestoreIgnored,
        ] {
            let (_server, gateway, state) = setup(None, failure).await;
            assert!(
                gateway
                    .send_prompt_without_tools("ses_selection", "select".into())
                    .await
                    .is_err()
            );
            let state = state.lock().unwrap();
            match failure {
                Failure::DenyPatch | Failure::DenyIgnored => {
                    assert!(state.prompt_permissions.is_empty())
                }
                Failure::Prompt | Failure::RestorePatch | Failure::RestoreIgnored => {
                    assert_eq!(state.prompt_permissions.len(), 1);
                    assert_eq!(
                        state.permissions,
                        Some(json!([{"action":"*", "resource":"*", "effect":"deny"}]))
                    );
                }
                Failure::None => unreachable!(),
            }
        }
    }
}

#[cfg(test)]
mod prompt_completion {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    const SESSION: &str = "ses_poll";

    fn timeouts() -> PromptTimeouts {
        PromptTimeouts {
            delivery: Duration::from_secs(2),
            completion: Duration::from_millis(400),
            poll: Duration::from_millis(20),
            probe: Duration::from_millis(500),
        }
    }

    fn gateway(server: &MockServer) -> OpenCodeSessionGateway {
        let client = OpenCodeClient::new(&server.uri()).expect("valid base URL");
        OpenCodeSessionGateway::new(client, "/tmp/unicron-gateway-test").with_timeouts(timeouts())
    }

    fn prompt_route() -> String {
        format!("/api/session/{SESSION}/prompt")
    }

    fn detail_route() -> String {
        format!("/api/session/{SESSION}")
    }

    fn prompt_response() -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "id": "msg_u_1",
                "sessionID": SESSION,
                "time": {"created": 1797000000000.0},
                "type": "user",
                "payload": {"text": "do the step"},
                "delivery": "steer",
            }
        }))
    }

    /// The session detail over time: `busy` from the start, `idle` added
    /// from the `idle_from`-th probe on — the busy → idle flip, counted per
    /// request so the sequence is deterministic.
    fn session_detail(idle_from: usize) -> impl Fn(&Request) -> ResponseTemplate + Send + Sync {
        let calls = Arc::new(AtomicUsize::new(0));
        move |_request: &Request| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            let mut time = json!({
                "created": 1797000000000.0,
                "updated": 1797000000001.0,
                "busy": 1797000000002.0,
            });
            if call >= idle_from {
                time["idle"] = json!(1797000001000.0);
            }
            ResponseTemplate::new(200).set_body_json(json!({
                "data": {
                    "id": SESSION,
                    "projectID": "stub",
                    "cost": 0.0,
                    "tokens": {
                        "input": 0.0, "output": 0.0, "reasoning": 0.0,
                        "cache": {"read": 0.0, "write": 0.0},
                    },
                    "time": time,
                    "location": {"directory": "/tmp"},
                }
            }))
        }
    }

    /// The POST returns while the run is in flight; `send_prompt` returns
    /// only after the session reports idle. The first GET is the pre-prompt
    /// baseline probe (busy, no idle marker); the post-prompt polls stay
    /// busy for a turn before the session goes idle.
    #[tokio::test]
    async fn a_prompt_waits_for_the_session_to_go_idle() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(prompt_route()))
            .respond_with(prompt_response())
            .mount(&server)
            .await;
        let calls = Arc::new(AtomicUsize::new(0));
        let probe_calls = calls.clone();
        Mock::given(method("GET"))
            .and(path(detail_route()))
            .respond_with(move |request: &Request| {
                let call = probe_calls.fetch_add(1, Ordering::SeqCst);
                // Baseline probe and the first post-prompt poll are busy;
                // the second poll sees the run finished.
                if call >= 2 {
                    session_detail(0)(request)
                } else {
                    session_detail(usize::MAX)(request)
                }
            })
            .mount(&server)
            .await;

        let gateway = gateway(&server);
        gateway
            .send_prompt(SESSION, "do the step".to_string())
            .await
            .expect("the prompt completes once the session goes idle");
        assert!(
            calls.load(Ordering::SeqCst) >= 3,
            "the prompt waited through the busy polls"
        );
    }

    /// A reused session (the selection turn followed by the task prompt on
    /// one OpenCode session) still carries the previous run's `time.idle`.
    /// The second `send_prompt` must ignore that stale marker and wait for
    /// the idle timestamp to reach the new prompt's creation, otherwise the
    /// runner reads the transcript before the task answer exists and fails
    /// the step with "the final assistant message has no verdict line".
    #[tokio::test]
    async fn a_reused_session_waits_for_its_new_run_not_the_stale_idle_marker() {
        const STALE_IDLE: f64 = 1_797_000_000_900.0;
        const NEW_PROMPT_CREATED: f64 = 1_797_000_001_000.0;
        const NEW_IDLE: f64 = 1_797_000_001_500.0;
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(prompt_route()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": {
                    "id": "msg_u_2",
                    "sessionID": SESSION,
                    "time": {"created": NEW_PROMPT_CREATED},
                    "type": "user",
                    "payload": {"text": "do the step"},
                    "delivery": "steer",
                }
            })))
            .mount(&server)
            .await;
        let calls = Arc::new(AtomicUsize::new(0));
        let probe_calls = calls.clone();
        Mock::given(method("GET"))
            .and(path(detail_route()))
            .respond_with(move |_request: &Request| {
                let call = probe_calls.fetch_add(1, Ordering::SeqCst);
                let idle = if call >= 3 { NEW_IDLE } else { STALE_IDLE };
                ResponseTemplate::new(200).set_body_json(json!({
                    "data": {
                        "id": SESSION,
                        "projectID": "stub",
                        "cost": 0.0,
                        "tokens": {
                            "input": 0.0, "output": 0.0, "reasoning": 0.0,
                            "cache": {"read": 0.0, "write": 0.0},
                        },
                        "time": {
                            "created": 1797000000000.0,
                            "updated": 1797000000001.0,
                            "busy": 1797000000002.0,
                            "idle": idle,
                        },
                        "location": {"directory": "/tmp"},
                    }
                }))
            })
            .mount(&server)
            .await;

        let gateway = gateway(&server);
        gateway
            .send_prompt(SESSION, "do the step".to_string())
            .await
            .expect("the new run completes once its idle marker advances");
        assert!(
            calls.load(Ordering::SeqCst) >= 4,
            "the stale idle marker did not complete the new run early"
        );
    }

    #[tokio::test]
    async fn a_failed_baseline_probe_fails_closed_before_a_timed_out_prompt() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(detail_route()))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let prompt_calls = Arc::new(AtomicUsize::new(0));
        let observed_prompt_calls = prompt_calls.clone();
        Mock::given(method("POST"))
            .and(path(prompt_route()))
            .respond_with(move |_request: &Request| {
                observed_prompt_calls.fetch_add(1, Ordering::SeqCst);
                prompt_response().set_delay(Duration::from_millis(200))
            })
            .mount(&server)
            .await;

        let gateway = gateway(&server).with_timeouts(PromptTimeouts {
            delivery: Duration::from_millis(50),
            completion: Duration::from_millis(100),
            poll: Duration::from_millis(10),
            probe: Duration::from_millis(50),
        });
        let error = gateway
            .send_prompt(SESSION, "task prompt".to_string())
            .await
            .expect_err("without a baseline, a stale idle marker cannot prove this run finished");

        assert!(
            error.to_string().contains("before prompt delivery"),
            "{error}"
        );
        assert_eq!(
            prompt_calls.load(Ordering::SeqCst),
            0,
            "the prompt is not delivered when the reused session's baseline is unknown"
        );
    }

    /// A timed-out session must not become retryable until it reports idle.
    #[tokio::test]
    async fn a_timed_out_session_waits_for_termination_before_failing() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(prompt_route()))
            .respond_with(prompt_response())
            .mount(&server)
            .await;
        let idle = Arc::new(AtomicBool::new(false));
        let server_idle = idle.clone();
        Mock::given(method("GET"))
            .and(path(detail_route()))
            .respond_with(move |request: &Request| {
                if server_idle.load(Ordering::SeqCst) {
                    session_detail(0)(request)
                } else {
                    session_detail(usize::MAX)(request)
                }
            })
            .mount(&server)
            .await;

        let client = OpenCodeClient::new(&server.uri()).expect("valid base URL");
        let gateway = OpenCodeSessionGateway::new(client, "/tmp/unicron-gateway-test")
            .with_timeouts(PromptTimeouts {
                completion: Duration::from_millis(40),
                ..timeouts()
            });
        let mut prompt = Box::pin(gateway.send_prompt(SESSION, "do the step".to_string()));
        assert!(
            tokio::time::timeout(Duration::from_millis(150), &mut prompt)
                .await
                .is_err(),
            "an unconfirmed run must not become retryable"
        );
        idle.store(true, Ordering::SeqCst);
        let error = tokio::time::timeout(Duration::from_secs(2), prompt)
            .await
            .expect("the terminal session is observed")
            .expect_err("the completed timeout is a failure");
        assert!(
            error.to_string().contains("did not go idle"),
            "the refusal names the timeout: {error}"
        );
    }

    /// A prompt POST that does not return within its delivery budget (a hung
    /// connection, or an older OpenCode build holding the response) does not
    /// re-deliver the prompt: the wait falls through to the completion poll.
    #[tokio::test]
    async fn a_slow_prompt_delivery_falls_through_to_the_poll() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(prompt_route()))
            .respond_with(prompt_response().set_delay(Duration::from_millis(300)))
            .mount(&server)
            .await;
        // The baseline probe sees the session busy; every poll after the
        // delayed POST sees it idle, as when the run finishes before the
        // POST response is abandoned.
        let calls = Arc::new(AtomicUsize::new(0));
        let probe_calls = calls.clone();
        Mock::given(method("GET"))
            .and(path(detail_route()))
            .respond_with(move |request: &Request| {
                let call = probe_calls.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    session_detail(usize::MAX)(request)
                } else {
                    session_detail(0)(request)
                }
            })
            .mount(&server)
            .await;

        // Delivery budget smaller than the POST delay: the POST "times out",
        // and the poll still completes the step.
        let timeouts = PromptTimeouts {
            delivery: Duration::from_millis(100),
            ..timeouts()
        };
        let client = OpenCodeClient::new(&server.uri()).expect("valid base URL");
        let gateway = OpenCodeSessionGateway::new(client, "/tmp/unicron-gateway-test")
            .with_timeouts(timeouts);
        gateway
            .send_prompt(SESSION, "do the step".to_string())
            .await
            .expect("the delivery timeout falls through to the poll");
    }

    /// A gone session fails fast with the port's not-found error instead of
    /// polling until the budget runs out.
    #[tokio::test]
    async fn a_deleted_session_fails_fast() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(prompt_route()))
            .respond_with(prompt_response())
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(detail_route()))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let gateway = gateway(&server);
        let error = gateway
            .send_prompt(SESSION, "do the step".to_string())
            .await
            .expect_err("a gone session is a failure");
        assert!(
            matches!(error, GatewayError::SessionNotFound(_)),
            "a gone session fails as not-found: {error}"
        );
    }

    /// An errored run is still a finished run: the poll returns (the session
    /// went idle with `outcome: "failed"`), and the transcript read delivers
    /// the idle marker whose payload preserves the provider error the runner
    /// surfaces on the ticket (design D1).
    #[tokio::test]
    async fn an_errored_run_polls_through_and_carries_its_error_in_the_transcript() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(prompt_route()))
            .respond_with(prompt_response())
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(detail_route()))
            .respond_with(errored_session_detail())
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/api/session/{SESSION}/message")))
            .respond_with(errored_messages())
            .mount(&server)
            .await;

        let gateway = gateway(&server);
        gateway
            .send_prompt(SESSION, "do the step".to_string())
            .await
            .expect("an errored run is a finished run: the poll returns");
        let transcript = gateway.transcript(SESSION).await.expect("transcript read");
        assert_eq!(transcript.len(), 2);
        assert_eq!(transcript[1].speaker, "idle");
        assert_eq!(
            transcript[1].content,
            "run failed: provider.free-limit: usage limit reached"
        );
    }

    /// The session detail of a run that went idle in error: `time.idle` is
    /// present (the poll completes) and `outcome` names the failure.
    fn errored_session_detail() -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "id": SESSION,
                "projectID": "stub",
                "cost": 0.0,
                "tokens": {
                    "input": 0.0, "output": 0.0, "reasoning": 0.0,
                    "cache": {"read": 0.0, "write": 0.0},
                },
                "outcome": "failed",
                "time": {
                    "created": 1797000000000.0,
                    "updated": 1797000000001.0,
                    "busy": 1797000000002.0,
                    "idle": 1797000001000.0,
                },
                "location": {"directory": "/tmp"},
            }
        }))
    }

    /// The message list of an errored run: the terminal idle message with
    /// its structured error payload (no assistant message survived).
    fn errored_messages() -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "data": [
                {
                    "id": "msg_u_1",
                    "type": "user",
                    "time": {"created": 1797000000000.0},
                    "text": "do the step",
                },
                {
                    "id": "msg_i_1",
                    "type": "idle",
                    "time": {"created": 1797000001000.0},
                    "outcome": "failed",
                    "error": {
                        "type": "provider_free_limit",
                        "message": "provider.free-limit: usage limit reached",
                    },
                },
            ]
        }))
    }

    /// The real message list arrives NEWEST-FIRST — the terminal idle marker
    /// is its head and the user prompt its tail (observed live on the proof
    /// stack). The transcript must read chronologically: the verdict line
    /// sits in the run's actual final answer, and a list-order read grades
    /// the model's opening line instead — which silently read as `Completed`
    /// under the lenient fallback and records a false failure under the
    /// honest flip.
    fn newest_first_messages() -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "data": [
                {
                    "id": "msg_i_1",
                    "type": "idle",
                    "time": {"created": 1797000001000.0},
                    "outcome": "succeeded",
                },
                {
                    "id": "msg_a_1",
                    "type": "assistant",
                    "time": {"created": 1797000000500.0},
                    "agent": "planner",
                    "model": {"id": "m", "providerID": "p"},
                    "content": [{"type": "text", "text": "done\nunicron-verdict: ok: board-dark-mode"}],
                },
                {
                    "id": "msg_u_1",
                    "type": "user",
                    "time": {"created": 1797000000000.0},
                    "text": "do the step",
                },
            ]
        }))
    }

    /// The newest-first list reads back chronological, and the verdict comes
    /// from the run's actual final answer.
    #[tokio::test]
    async fn the_transcript_is_chronological_over_a_newest_first_message_list() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/api/session/{SESSION}/message")))
            .respond_with(newest_first_messages())
            .mount(&server)
            .await;

        let gateway = gateway(&server);
        let transcript = gateway.transcript(SESSION).await.expect("transcript read");
        let speakers: Vec<&str> = transcript.iter().map(|e| e.speaker.as_str()).collect();
        assert_eq!(speakers, vec!["user", "assistant", "idle"]);
        assert_eq!(
            crate::runner::parse_verdict(&transcript),
            crate::runner::Verdict::Completed {
                change_id: Some("board-dark-mode".to_string())
            }
        );
    }
}

/// Model switching through the gateway port: the client POST carries the
/// parsed `ModelRef` (variant included), a 204 succeeds, and errors map onto
/// the port's failure vocabulary.
#[cfg(test)]
mod model_switching {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    #[tokio::test]
    async fn switch_model_posts_parsed_model_with_variant() {
        let server = MockServer::start().await;
        let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
        let bodies = seen.clone();
        Mock::given(method("POST"))
            .and(path("/api/session/ses_switch/model"))
            .respond_with(move |request: &Request| {
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                bodies.lock().unwrap().push(body);
                ResponseTemplate::new(204)
            })
            .mount(&server)
            .await;

        let client = OpenCodeClient::new(&server.uri()).expect("valid base URL");
        let gateway = OpenCodeSessionGateway::new(client, "/work");
        gateway
            .switch_model("ses_switch", "litellm/deepseek-ai/DeepSeek-V4-Flash#low")
            .await
            .expect("204 switch succeeds");
        gateway
            .switch_model("ses_switch", "anthropic/claude-sonnet-4")
            .await
            .expect("204 switch without variant succeeds");

        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                json!({
                    "model": {
                        "providerID": "litellm",
                        "id": "deepseek-ai/DeepSeek-V4-Flash",
                        "variant": "low"
                    }
                }),
                json!({
                    "model": {"providerID": "anthropic", "id": "claude-sonnet-4"}
                }),
            ]
        );

        // Invalid references fail before any request is sent.
        let error = gateway
            .switch_model("ses_switch", "p/m#a#b")
            .await
            .expect_err("invalid model reference");
        assert!(matches!(error, GatewayError::Backend(_)), "{error}");
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn switch_model_maps_http_errors_to_gateway_errors() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/session/ses_broken/model"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/session/ses_missing/model"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let client = OpenCodeClient::new(&server.uri()).expect("valid base URL");
        let gateway = OpenCodeSessionGateway::new(client, "/work");

        let error = gateway
            .switch_model("ses_broken", "p/m")
            .await
            .expect_err("500 fails");
        assert!(
            matches!(&error, GatewayError::Backend(message) if message.contains("boom")),
            "{error}"
        );
        let error = gateway
            .switch_model("ses_missing", "p/m")
            .await
            .expect_err("404 fails");
        assert!(
            matches!(&error, GatewayError::SessionNotFound(session) if session == "ses_missing"),
            "{error}"
        );
    }
}

/// The location a session opens in (create-projects-on-volume D4): the
/// request's directory — the ticket's stamped project — first, the
/// constructor directory as the fallback for requests that carry none.
#[cfg(test)]
mod session_location {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    /// The create-session response the mock answers with (a decodable
    /// session detail; the gateway reads nothing but the id back).
    fn session_created() -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "id": "ses_located",
                "projectID": "stub",
                "cost": 0.0,
                "tokens": {
                    "input": 0.0, "output": 0.0, "reasoning": 0.0,
                    "cache": {"read": 0.0, "write": 0.0},
                },
                "time": {
                    "created": 1797000000000.0,
                    "updated": 1797000000001.0,
                    "busy": 1797000000002.0,
                },
                "location": {"directory": "/tmp"},
            }
        }))
    }

    /// Mounts the create route, recording the `location.directory` each
    /// request carried (`None` when the body carried no location at all).
    async fn mount_create_recording_directories(
        server: &MockServer,
        captured: Arc<Mutex<Vec<Option<String>>>>,
    ) {
        Mock::given(method("POST"))
            .and(path("/api/session"))
            .respond_with(move |request: &Request| {
                let body: serde_json::Value =
                    serde_json::from_slice(&request.body).unwrap_or_default();
                captured
                    .lock()
                    .expect("captured directories")
                    .push(body["location"]["directory"].as_str().map(str::to_string));
                session_created()
            })
            .mount(server)
            .await;
    }

    fn request(directory: Option<String>) -> SessionRequest {
        SessionRequest {
            ticket_id: unicron_core::Ticket::new("located").id,
            role: ActorRole::Planner,
            model: None,
            directory,
        }
    }

    /// A request that carries a directory opens the session there — even
    /// though the gateway was constructed with a different one.
    #[tokio::test]
    async fn a_request_directory_wins_over_the_constructor_directory() {
        let server = MockServer::start().await;
        let captured = Arc::new(Mutex::new(Vec::new()));
        mount_create_recording_directories(&server, captured.clone()).await;

        let client = OpenCodeClient::new(&server.uri()).expect("valid base URL");
        let gateway = OpenCodeSessionGateway::new(client, "/factory/other");
        gateway
            .open(request(Some("/projects/board-dark-mode".to_string())))
            .await
            .expect("session opens");

        assert_eq!(
            captured.lock().expect("captured directories").as_slice(),
            &[Some("/projects/board-dark-mode".to_string())],
            "the request's directory is where the session opens"
        );
    }

    /// A request without a directory falls back to the constructor
    /// directory — the pre-change behavior for unstamped tickets.
    #[tokio::test]
    async fn a_request_without_a_directory_uses_the_constructor_directory() {
        let server = MockServer::start().await;
        let captured = Arc::new(Mutex::new(Vec::new()));
        mount_create_recording_directories(&server, captured.clone()).await;

        let client = OpenCodeClient::new(&server.uri()).expect("valid base URL");
        let gateway = OpenCodeSessionGateway::new(client, "/factory/other");
        gateway.open(request(None)).await.expect("session opens");

        assert_eq!(
            captured.lock().expect("captured directories").as_slice(),
            &[Some("/factory/other".to_string())],
            "the constructor directory is the fallback"
        );
    }
}
