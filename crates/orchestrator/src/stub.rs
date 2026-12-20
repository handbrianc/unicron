//! In-memory [`SessionGateway`] stub for unit tests (no real sessions).
//!
//! Mirrors the port's semantics — unknown sessions behave like a 404
//! (`GatewayError::SessionNotFound`) — and lets tests script the transcript
//! an "agent" would produce or fail the gateway outright. The default
//! answer is an explicit `unicron-verdict: ok`: since honest-step-completion
//! a transcript without a verdict line is a failed step, so an empty default
//! would turn every unscripted test into a failure test.

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use unicron_core::{GatewayError, SessionGateway, SessionHandle, SessionRequest, TranscriptEntry};

use crate::runner::VERDICT_PREFIX;

#[derive(Debug, Default)]
struct Inner {
    requests: Vec<SessionRequest>,
    prompts: Vec<(String, String)>,
    tool_free_prompts: Vec<String>,
    transcript: Vec<TranscriptEntry>,
    open_error: Option<GatewayError>,
    tool_free_error: Option<GatewayError>,
    sessions: HashSet<String>,
    closed: Vec<String>,
    next_id: u32,
}

/// A scripted session gateway: records every request and prompt, replays a
/// fixed transcript for every session, and can fail every `open`.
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

    /// Scripts the transcript every session reports (the stub "agent" always
    /// answers the same way).
    pub fn set_transcript(&self, transcript: Vec<TranscriptEntry>) {
        lock(&self.inner).transcript = transcript;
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

    /// The sessions closed so far.
    pub fn closed(&self) -> Vec<String> {
        lock(&self.inner).closed.clone()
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
        Ok(())
    }

    async fn transcript(&self, session_id: &str) -> Result<Vec<TranscriptEntry>, GatewayError> {
        let inner = lock(&self.inner);
        if !inner.sessions.contains(session_id) {
            return Err(GatewayError::SessionNotFound(session_id.to_string()));
        }
        Ok(inner.transcript.clone())
    }

    async fn close(&self, session_id: &str) -> Result<(), GatewayError> {
        let mut inner = lock(&self.inner);
        if !inner.sessions.remove(session_id) {
            return Err(GatewayError::SessionNotFound(session_id.to_string()));
        }
        inner.closed.push(session_id.to_string());
        Ok(())
    }
}
