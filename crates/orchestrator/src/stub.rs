//! In-memory [`SessionGateway`] stub for unit tests (no real sessions).
//!
//! Mirrors the port's semantics — unknown sessions behave like a 404
//! (`GatewayError::SessionNotFound`) — and lets tests script the transcript
//! an "agent" would produce or fail the gateway outright.

use std::collections::HashSet;
use std::sync::Mutex;

use unicron_core::{GatewayError, SessionGateway, SessionHandle, SessionRequest, TranscriptEntry};

#[derive(Debug, Default)]
struct Inner {
    requests: Vec<SessionRequest>,
    prompts: Vec<(String, String)>,
    transcript: Vec<TranscriptEntry>,
    open_error: Option<GatewayError>,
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

impl StubSessionGateway {
    pub fn new() -> Self {
        Self::default()
    }

    /// The session requests received so far, in order.
    pub fn requests(&self) -> Vec<SessionRequest> {
        self.inner
            .lock()
            .expect("stub gateway poisoned")
            .requests
            .clone()
    }

    /// The `(session_id, prompt)` pairs delivered so far, in order.
    pub fn prompts(&self) -> Vec<(String, String)> {
        self.inner
            .lock()
            .expect("stub gateway poisoned")
            .prompts
            .clone()
    }

    /// Scripts the transcript every session reports (the stub "agent" always
    /// answers the same way).
    pub fn set_transcript(&self, transcript: Vec<TranscriptEntry>) {
        self.inner.lock().expect("stub gateway poisoned").transcript = transcript;
    }

    /// Makes every `open` fail with the given error (the OpenCode server is
    /// down, misconfigured, …).
    pub fn fail_open(&self, error: GatewayError) {
        self.inner.lock().expect("stub gateway poisoned").open_error = Some(error);
    }

    /// The sessions closed so far.
    pub fn closed(&self) -> Vec<String> {
        self.inner
            .lock()
            .expect("stub gateway poisoned")
            .closed
            .clone()
    }
}

impl SessionGateway for StubSessionGateway {
    async fn open(&self, request: SessionRequest) -> Result<SessionHandle, GatewayError> {
        let mut inner = self.inner.lock().expect("stub gateway poisoned");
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
        let mut inner = self.inner.lock().expect("stub gateway poisoned");
        if !inner.sessions.contains(session_id) {
            return Err(GatewayError::SessionNotFound(session_id.to_string()));
        }
        inner.prompts.push((session_id.to_string(), prompt));
        Ok(())
    }

    async fn transcript(&self, session_id: &str) -> Result<Vec<TranscriptEntry>, GatewayError> {
        let inner = self.inner.lock().expect("stub gateway poisoned");
        if !inner.sessions.contains(session_id) {
            return Err(GatewayError::SessionNotFound(session_id.to_string()));
        }
        Ok(inner.transcript.clone())
    }

    async fn close(&self, session_id: &str) -> Result<(), GatewayError> {
        let mut inner = self.inner.lock().expect("stub gateway poisoned");
        if !inner.sessions.remove(session_id) {
            return Err(GatewayError::SessionNotFound(session_id.to_string()));
        }
        inner.closed.push(session_id.to_string());
        Ok(())
    }
}
