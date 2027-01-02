//! In-memory [`SessionGateway`] stub for unit tests (no real sessions).
//!
//! Mirrors the port's semantics — unknown sessions behave like a 404
//! (`GatewayError::SessionNotFound`) — and lets tests script the transcript
//! an "agent" would produce or fail the gateway outright. The default
//! answer is an explicit `unicron-verdict: ok`: since honest-step-completion
//! a transcript without a verdict line is a failed step, so an empty default
//! would turn every unscripted test into a failure test.
//!
//! `transcript()` synthesizes entries from the prompts recorded for the
//! session so slice-after-prompt parsing works: every recorded prompt becomes
//! a user entry. Tool-free prompts are classified strictly by the needfulness
//! prompt opening (`You are acting as the `), never by marker strings
//! appearing anywhere in the prompt; they get a synthesized needfulness
//! reply (configurable via the setters) plus an idle `run succeeded` marker.
//! A task prompt's user entry is followed by the scripted `set_transcript(...)`
//! entries.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};

use unicron_core::{
    ActorRole, GatewayError, SessionGateway, SessionHandle, SessionRequest, TranscriptEntry,
};

use crate::runner::{NEEDFULNESS_PREFIX, VERDICT_PREFIX};

#[derive(Debug, Default)]
struct Inner {
    requests: Vec<SessionRequest>,
    prompts: Vec<(String, String)>,
    /// Parallel to `prompts`: whether each prompt was delivered tool-free.
    prompt_tool_free: Vec<bool>,
    tool_free_prompts: Vec<String>,
    transcript: Vec<TranscriptEntry>,
    needfulness_reply: Option<String>,
    open_error: Option<GatewayError>,
    tool_free_error: Option<GatewayError>,
    model_switches: Vec<(String, String)>,
    active_models: HashMap<String, String>,
    switch_error: Option<GatewayError>,
    next_switch_error: Option<GatewayError>,
    agent_switches: Vec<(String, String)>,
    active_agents: HashMap<String, String>,
    switch_agent_error: Option<GatewayError>,
    sessions: HashSet<String>,
    closed: Vec<String>,
    next_id: u32,
}

/// A scripted session gateway: records every request and prompt, synthesizes
/// session transcripts from recorded prompts and a scripted task transcript,
/// and can fail every `open`.
#[derive(Debug, Default)]
pub struct StubSessionGateway {
    inner: Mutex<Inner>,
}

/// Locks a std mutex, recovering the guarded data after a poison (design
/// D2): poisoning only happens after another panic already unwound through
/// the lock, and the scripted state is small — recovering beats failing the
/// test that probes it.
fn lock(mutex: &Mutex<Inner>) -> std::sync::MutexGuard<'_, Inner> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl StubSessionGateway {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                // The stub agent's default answer: an explicit ok verdict.
                // An empty transcript would honestly read as a failed step
                // (no assistant message), which is not what the tests that
                // never script a transcript are about.
                transcript: vec![TranscriptEntry {
                    speaker: "assistant".to_string(),
                    content: format!("{VERDICT_PREFIX} ok"),
                    at: unicron_core::time::now(),
                    model: None,
                    previous_model: None,
                    tools: Vec::new(),
                }],
                ..Inner::default()
            }),
        }
    }

    /// The session requests received so far, in order.
    pub fn requests(&self) -> Vec<SessionRequest> {
        lock(&self.inner).requests.clone()
    }

    /// The `(session_id, prompt)` pairs delivered so far, in order.
    pub fn prompts(&self) -> Vec<(String, String)> {
        lock(&self.inner).prompts.clone()
    }

    /// Session IDs receiving tool-free selection prompts.
    pub fn tool_free_prompts(&self) -> Vec<String> {
        lock(&self.inner).tool_free_prompts.clone()
    }

    /// Scripts the task-turn transcript every session reports (the stub
    /// "agent" always answers the same way).
    pub fn set_transcript(&self, transcript: Vec<TranscriptEntry>) {
        lock(&self.inner).transcript = transcript;
    }

    /// Overrides the synthesized assistant reply to the tool-free needfulness
    /// prompt (default `unicron-needfulness: needed`).
    pub fn set_needfulness_reply(&self, reply: impl Into<String>) {
        lock(&self.inner).needfulness_reply = Some(reply.into());
    }

    /// Makes every `open` fail with the given error (the OpenCode server is
    /// down, misconfigured, …).
    pub fn fail_open(&self, error: GatewayError) {
        lock(&self.inner).open_error = Some(error);
    }

    /// Simulate a failure to enforce tool-free permissions.
    pub fn fail_tool_free_prompt(&self, error: GatewayError) {
        lock(&self.inner).tool_free_error = Some(error);
    }

    /// The `(session_id, model)` switches accepted so far, in order.
    pub fn model_switches(&self) -> Vec<(String, String)> {
        lock(&self.inner).model_switches.clone()
    }

    /// The `(session_id, agent)` switches accepted so far, in order.
    pub fn agent_switches(&self) -> Vec<(String, String)> {
        lock(&self.inner).agent_switches.clone()
    }

    /// The agent currently assigned to the session.
    pub fn active_agent(&self, session_id: &str) -> Option<String> {
        lock(&self.inner).active_agents.get(session_id).cloned()
    }

    /// Makes every subsequent agent switch fail with the given error.
    pub fn fail_switch_agent(&self, error: GatewayError) {
        lock(&self.inner).switch_agent_error = Some(error);
    }

    /// The model currently assigned to the session: the opened request's
    /// model, updated by every successful switch.
    pub fn active_model(&self, session_id: &str) -> Option<String> {
        lock(&self.inner).active_models.get(session_id).cloned()
    }

    /// Makes every subsequent model switch fail with the given error.
    pub fn fail_switch_model(&self, error: GatewayError) {
        lock(&self.inner).switch_error = Some(error);
    }

    /// Makes the next model switch fail once; later switches succeed.
    pub fn fail_next_switch_model(&self, error: GatewayError) {
        lock(&self.inner).next_switch_error = Some(error);
    }

    /// The sessions closed so far.
    pub fn closed(&self) -> Vec<String> {
        lock(&self.inner).closed.clone()
    }

    /// Registers an already-opened session in the stub so switches and
    /// prompts address it like a gateway-opened session (for tests that seed
    /// a reusable ledger session directly).
    pub fn track_session(&self, session_id: &str, role: ActorRole, model: Option<&str>) {
        let mut inner = lock(&self.inner);
        inner.sessions.insert(session_id.to_string());
        inner
            .active_agents
            .insert(session_id.to_string(), role.to_string());
        if let Some(model) = model {
            inner
                .active_models
                .insert(session_id.to_string(), model.to_string());
        }
    }
}

impl SessionGateway for StubSessionGateway {
    async fn open(&self, request: SessionRequest) -> Result<SessionHandle, GatewayError> {
        let mut inner = lock(&self.inner);
        if let Some(error) = inner.open_error.clone() {
            return Err(error);
        }
        inner.next_id += 1;
        let session_id = format!("stub-{}-{}", inner.next_id, request.role);
        inner.requests.push(request.clone());
        inner.sessions.insert(session_id.clone());
        inner
            .active_agents
            .insert(session_id.clone(), request.role.to_string());
        if let Some(model) = &request.model {
            inner
                .active_models
                .insert(session_id.clone(), model.clone());
        }
        Ok(SessionHandle {
            session_id,
            ticket_id: request.ticket_id,
            role: request.role,
            model: request.model,
            opened_at: unicron_core::time::now(),
        })
    }

    async fn send_prompt(&self, session_id: &str, prompt: String) -> Result<(), GatewayError> {
        let mut inner = lock(&self.inner);
        if !inner.sessions.contains(session_id) {
            return Err(GatewayError::SessionNotFound(session_id.to_string()));
        }
        inner.prompts.push((session_id.to_string(), prompt));
        inner.prompt_tool_free.push(false);
        Ok(())
    }

    async fn send_prompt_without_tools(
        &self,
        session_id: &str,
        prompt: String,
    ) -> Result<(), GatewayError> {
        let mut inner = lock(&self.inner);
        if !inner.sessions.contains(session_id) {
            return Err(GatewayError::SessionNotFound(session_id.to_string()));
        }
        if let Some(error) = inner.tool_free_error.clone() {
            return Err(error);
        }
        inner.tool_free_prompts.push(session_id.to_string());
        inner.prompts.push((session_id.to_string(), prompt));
        inner.prompt_tool_free.push(true);
        Ok(())
    }

    async fn switch_agent(&self, session_id: &str, agent: &str) -> Result<(), GatewayError> {
        let mut inner = lock(&self.inner);
        if !inner.sessions.contains(session_id) {
            return Err(GatewayError::SessionNotFound(session_id.to_string()));
        }
        if let Some(error) = inner.switch_agent_error.clone() {
            return Err(error);
        }
        inner
            .agent_switches
            .push((session_id.to_string(), agent.to_string()));
        inner
            .active_agents
            .insert(session_id.to_string(), agent.to_string());
        Ok(())
    }

    async fn switch_model(&self, session_id: &str, model: &str) -> Result<(), GatewayError> {
        let mut inner = lock(&self.inner);
        if !inner.sessions.contains(session_id) {
            return Err(GatewayError::SessionNotFound(session_id.to_string()));
        }
        if let Some(error) = inner.switch_error.clone() {
            return Err(error);
        }
        if let Some(error) = inner.next_switch_error.take() {
            return Err(error);
        }
        inner
            .model_switches
            .push((session_id.to_string(), model.to_string()));
        inner
            .active_models
            .insert(session_id.to_string(), model.to_string());
        Ok(())
    }

    async fn transcript(&self, session_id: &str) -> Result<Vec<TranscriptEntry>, GatewayError> {
        let inner = lock(&self.inner);
        if !inner.sessions.contains(session_id) {
            return Err(GatewayError::SessionNotFound(session_id.to_string()));
        }
        let session_prompts: Vec<(String, bool)> = inner
            .prompts
            .iter()
            .zip(inner.prompt_tool_free.iter())
            .filter(|((prompt_session, _), _)| prompt_session == session_id)
            .map(|((_, prompt), tool_free)| (prompt.clone(), *tool_free))
            .collect();
        if session_prompts.is_empty() {
            return Ok(inner.transcript.clone());
        }
        let mut transcript = Vec::new();
        for (prompt, tool_free) in session_prompts {
            transcript.push(TranscriptEntry {
                speaker: "user".to_string(),
                content: prompt.clone(),
                at: unicron_core::time::now(),
                model: None,
                previous_model: None,
                tools: Vec::new(),
            });
            if tool_free {
                // Classify tool-free turns strictly by fixed prompt openings,
                // never by marker strings anywhere in the prompt: ticket
                // artifacts and project context can contain markers.
                let reply = if prompt.starts_with("You are acting as the ") {
                    Some(
                        inner
                            .needfulness_reply
                            .clone()
                            .unwrap_or_else(|| format!("{NEEDFULNESS_PREFIX} needed")),
                    )
                } else {
                    None
                };
                if let Some(reply) = reply {
                    transcript.push(TranscriptEntry {
                        speaker: "assistant".to_string(),
                        content: reply,
                        at: unicron_core::time::now(),
                        model: None,
                        previous_model: None,
                        tools: Vec::new(),
                    });
                }
                transcript.push(TranscriptEntry {
                    speaker: crate::gateway::SPEAKER_IDLE.to_string(),
                    content: "run succeeded".to_string(),
                    at: unicron_core::time::now(),
                    model: None,
                    previous_model: None,
                    tools: Vec::new(),
                });
            } else {
                transcript.extend(inner.transcript.iter().cloned());
            }
        }
        Ok(transcript)
    }

    async fn close(&self, session_id: &str) -> Result<(), GatewayError> {
        let mut inner = lock(&self.inner);
        if !inner.sessions.remove(session_id) {
            return Err(GatewayError::SessionNotFound(session_id.to_string()));
        }
        inner.active_models.remove(session_id);
        inner.closed.push(session_id.to_string());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicron_core::Ticket;

    fn request(model: Option<&str>) -> SessionRequest {
        SessionRequest {
            ticket_id: Ticket::new("stub switch").id,
            role: unicron_core::ActorRole::Implementer,
            model: model.map(str::to_string),
            directory: None,
        }
    }

    #[tokio::test]
    async fn switch_model_records_switches_and_tracks_the_active_model() {
        let gateway = StubSessionGateway::new();
        let handle = gateway.open(request(Some("task/model#low"))).await.unwrap();
        assert_eq!(
            gateway.active_model(&handle.session_id).as_deref(),
            Some("task/model#low")
        );
        assert!(gateway.model_switches().is_empty());

        gateway
            .switch_model(&handle.session_id, "selection/model#fast")
            .await
            .unwrap();
        gateway
            .switch_model(&handle.session_id, "task/model#low")
            .await
            .unwrap();

        assert_eq!(
            gateway.model_switches(),
            vec![
                (
                    handle.session_id.clone(),
                    "selection/model#fast".to_string()
                ),
                (handle.session_id.clone(), "task/model#low".to_string()),
            ]
        );
        assert_eq!(
            gateway.active_model(&handle.session_id).as_deref(),
            Some("task/model#low")
        );
        assert!(matches!(
            gateway.switch_model("missing", "p/m").await,
            Err(GatewayError::SessionNotFound(_))
        ));
    }

    #[tokio::test]
    async fn transcript_classifies_turns_by_fixed_openings_not_markers() {
        let gateway = StubSessionGateway::new();
        let handle = gateway.open(request(None)).await.unwrap();

        // A task prompt whose ticket content mentions every marker gets the
        // scripted task transcript, not a synthesized tool-free reply.
        gateway.set_transcript(vec![TranscriptEntry {
            speaker: "assistant".to_string(),
            content: "unicron-verdict: ok scripted task".to_string(),
            at: unicron_core::time::now(),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        }]);
        gateway
            .send_prompt(
                &handle.session_id,
                "## Verdict protocol\n\
                 Ticket content mentions unicron-needfulness:, unicron-documents: and \
                 unicron-pieces:."
                    .to_string(),
            )
            .await
            .unwrap();
        let transcript = gateway.transcript(&handle.session_id).await.unwrap();
        assert!(
            transcript
                .iter()
                .any(|entry| entry.content == "unicron-verdict: ok scripted task"),
            "{transcript:?}"
        );
        assert!(
            !transcript.iter().any(|entry| {
                entry.speaker == "assistant" && entry.content == "unicron-needfulness: needed"
            }),
            "{transcript:?}"
        );

        // A retired document-selection opening is not classified as a
        // needfulness turn even when its project context carries the
        // needfulness marker, and no selection reply is synthesized.
        let docs = gateway.open(request(None)).await.unwrap();
        gateway
            .send_prompt_without_tools(
                &docs.session_id,
                "You are selecting best practices documents for the durable project memory of the \
                 implementer.\n\n## Project context\nAGENTS.md mentions unicron-needfulness: \
                 here.\n\nReply unicron-documents: none."
                    .to_string(),
            )
            .await
            .unwrap();
        let transcript = gateway.transcript(&docs.session_id).await.unwrap();
        assert!(
            !transcript.iter().any(|entry| {
                entry.speaker == "assistant" && entry.content == "unicron-documents: none"
            }),
            "{transcript:?}"
        );
        assert!(
            !transcript.iter().any(|entry| {
                entry.speaker == "assistant" && entry.content == "unicron-needfulness: needed"
            }),
            "{transcript:?}"
        );

        // A needfulness opening carrying another prefix's marker is classified
        // as needfulness by its opening.
        let needfulness = gateway.open(request(None)).await.unwrap();
        gateway
            .send_prompt_without_tools(
                &needfulness.session_id,
                "You are acting as the implementer for ticket stub markers.\n\
                 Ticket content mentions unicron-documents: and unicron-pieces:."
                    .to_string(),
            )
            .await
            .unwrap();
        let transcript = gateway.transcript(&needfulness.session_id).await.unwrap();
        assert!(
            transcript.iter().any(|entry| {
                entry.speaker == "assistant" && entry.content == "unicron-needfulness: needed"
            }),
            "{transcript:?}"
        );
        assert!(
            !transcript.iter().any(|entry| {
                entry.speaker == "assistant" && entry.content == "unicron-documents: none"
            }),
            "{transcript:?}"
        );
    }

    #[tokio::test]
    async fn switch_model_failures_leave_the_record_and_active_model_unchanged() {
        let gateway = StubSessionGateway::new();
        let handle = gateway.open(request(Some("task/model"))).await.unwrap();

        gateway.fail_next_switch_model(GatewayError::Backend("one-shot failure".into()));
        let error = gateway
            .switch_model(&handle.session_id, "selection/model")
            .await
            .expect_err("next switch fails");
        assert!(matches!(error, GatewayError::Backend(message) if message == "one-shot failure"));
        assert!(gateway.model_switches().is_empty());
        assert_eq!(
            gateway.active_model(&handle.session_id).as_deref(),
            Some("task/model")
        );

        // The one-shot failure was consumed: the next switch succeeds.
        gateway
            .switch_model(&handle.session_id, "selection/model")
            .await
            .unwrap();
        assert_eq!(
            gateway.model_switches(),
            vec![(handle.session_id.clone(), "selection/model".to_string())]
        );
        assert_eq!(
            gateway.active_model(&handle.session_id).as_deref(),
            Some("selection/model")
        );

        // A persistent failure rejects every switch without recording them.
        gateway.fail_switch_model(GatewayError::Backend("switch down".into()));
        assert!(matches!(
            gateway
                .switch_model(&handle.session_id, "restored/model")
                .await,
            Err(GatewayError::Backend(message)) if message == "switch down"
        ));
        assert_eq!(gateway.model_switches().len(), 1);
        assert_eq!(
            gateway.active_model(&handle.session_id).as_deref(),
            Some("selection/model")
        );
    }
}
