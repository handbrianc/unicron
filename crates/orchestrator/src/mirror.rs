//! Transcript mirroring (task 5.2): session binding and persisted
//! transcripts over the OpenCode event stream (design D5, session-linkage
//! spec).
//!
//! The [`TranscriptMirror`] runs beside the session gateway as a background
//! task and does two things:
//!
//! 1. **Binding** — when a `session.created` event names a session started
//!    for a ticket (the gateway titles every session it opens, see
//!    [`crate::gateway::session_title`]), the mirror records the ticket link
//!    through [`SessionStore::record_opened`]. Sessions can also be bound
//!    explicitly with [`TranscriptMirror::watch`] (deterministic path for
//!    callers holding a [`SessionHandle`], and for sessions whose creation
//!    predates the mirror).
//! 2. **Mirroring** — events belonging to tracked sessions are projected
//!    into [`TranscriptEntry`] records and appended to the
//!    [`TranscriptStore`], so the persisted transcript survives the session
//!    and the drill-down's transcript pane reads it later (the finished
//!    session stays viewable; the live pane polls the store while the
//!    session generates).
//!
//! # Event filtering
//!
//! Only tracked sessions are mirrored (the registry is keyed by the
//! OpenCode session id). Within a tracked session, completed assistant text
//! streams map to one entry each — `session.text.ended` carries the full text,
//! so deltas need no buffering and never flood the append-only transcripts
//! table — and execution outcomes map to run markers, matching the gateway's
//! message-level rendering. Raw reasoning streams (`session.reasoning.ended`)
//! are NOT persisted by the mirror (session-linkage spec, design D5): live
//! OpenCode transcripts still expose reasoning separately, while the persisted
//! mirror omits it to avoid storing the bulk of the transcript as raw
//! reasoning. Steps, tools, permissions, and heartbeats are not part of the
//! rendered transcript. Unknown event kinds are ignored gracefully: forward
//! compatibility is a stated policy.
//!
//! # Shutdown and reconnection
//!
//! [`TranscriptMirror::run`] (or [`TranscriptMirror::spawn`]) loops until
//! the shutdown watch flips. A lost stream (transport error, server
//! restart) is re-subscribed with capped exponential backoff rather than
//! killing the mirror: per design D5/D8 the harness must degrade gracefully
//! when OpenCode is down, and a dead mirror silently loses transcripts.
//! Events during a gap are lost (SSE has no replay); that degrades
//! transcript granularity, never board correctness. Items that fail to
//! decode are logged and skipped — the client keeps the stream open on
//! decode errors, so no reconnect is needed for them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::watch;
use tracing::{debug, info, warn};
use unicron_core::{SessionHandle, SessionStore, StorageError, TranscriptEntry, TranscriptStore};
use unicron_opencode_client::{
    Event, EventStream, KnownEvent, MessageOutcome, ModelRef, OpenCodeClient,
    types::event::SessionCreatedEvent,
};

use crate::gateway::{SPEAKER_ASSISTANT, SPEAKER_IDLE, epoch_millis_to_utc, run_marker};

/// Locks a std mutex, recovering the guarded data after a poison (design
/// D2): poisoning only happens after another panic already unwound through
/// the lock, and the watched-registry map is small — recovering beats
/// killing the mirror task.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Receives the lifecycle of sessions bound by the mirror.
pub trait SessionObserver: Send + Sync {
    fn session_bound(&self, handle: &SessionHandle);
    fn session_closed(&self, session_id: &str);
}

enum Binding {
    Pending(SessionHandle, Option<String>, watch::Receiver<()>),
    Committed(SessionHandle),
}

/// Cancelling a bind releases its claim and wakes competing callers.
struct BindClaim<'a> {
    watched: &'a Mutex<HashMap<String, Binding>>,
    session_id: &'a str,
    _sender: watch::Sender<()>,
}

impl Drop for BindClaim<'_> {
    fn drop(&mut self) {
        let mut watched = lock(self.watched);
        if matches!(watched.get(self.session_id), Some(Binding::Pending(..))) {
            watched.remove(self.session_id);
        }
    }
}

/// First wait before re-subscribing after a lost or failed stream.
const RECONNECT_INITIAL_BACKOFF: Duration = Duration::from_millis(500);

/// Backoff cap: an OpenCode outage retries every 30 s, not every spin.
const RECONNECT_MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Mirrors the OpenCode event stream into the persisted transcript store and
/// binds ticket sessions (task 5.2).
///
/// Generic over the stores so the in-memory implementations run in tests and
/// the `Pg*` stores in production (the ports are not dyn-compatible, so the
/// composition is static). All methods take `&self`: the mirror is shared as
/// [`Arc`] between its run task and the callers that bind or close sessions.
pub struct TranscriptMirror<S, T> {
    client: OpenCodeClient,
    sessions: S,
    transcripts: T,
    observer: Option<Arc<dyn SessionObserver>>,
    /// Pending claims and committed sessions keyed by the OpenCode session id.
    watched: Mutex<HashMap<String, Binding>>,
}

impl<S, T> std::fmt::Debug for TranscriptMirror<S, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TranscriptMirror")
            .field("client", &self.client)
            .field("watched", &self.watched())
            .finish_non_exhaustive()
    }
}

impl<S, T> TranscriptMirror<S, T> {
    /// The session store (tests and the wiring lane share one store set).
    pub fn sessions(&self) -> &S {
        &self.sessions
    }

    /// The transcript store.
    pub fn transcripts(&self) -> &T {
        &self.transcripts
    }

    /// The watched sessions, oldest first.
    pub fn watched(&self) -> Vec<SessionHandle> {
        let mut handles: Vec<SessionHandle> = lock(&self.watched)
            .values()
            .filter_map(|binding| match binding {
                Binding::Committed(handle) => Some(handle.clone()),
                Binding::Pending(..) => None,
            })
            .collect();
        handles.sort_by_key(|handle| handle.opened_at);
        handles
    }
}

impl<S: SessionStore, T: TranscriptStore> TranscriptMirror<S, T> {
    /// A mirror for `client` persisting bindings into `sessions` and
    /// transcript entries into `transcripts`.
    pub fn new(client: OpenCodeClient, sessions: S, transcripts: T) -> Self {
        Self {
            client,
            sessions,
            transcripts,
            observer: None,
            watched: Mutex::new(HashMap::new()),
        }
    }

    /// Also publishes mirror-discovered session bindings and closes to a
    /// shared live-session registry.
    pub fn with_observer(mut self, observer: Arc<dyn SessionObserver>) -> Self {
        self.observer = Some(observer);
        self
    }

    /// Starts mirroring an already-known session and records the ticket
    /// binding (the deterministic path: the caller holds the
    /// [`SessionHandle`]). Idempotent — an already watched session is left
    /// alone. Concurrent binds wait for persistence and retry a rolled-back
    /// claim; pending sessions are not exposed as watched.
    pub async fn watch(&self, handle: &SessionHandle) -> Result<(), StorageError> {
        self.watch_in(handle, None).await
    }

    /// Like [`Self::watch`], recording the project directory the session
    /// runs in.
    pub async fn watch_in(
        &self,
        handle: &SessionHandle,
        directory: Option<&str>,
    ) -> Result<(), StorageError> {
        self.bind(handle, directory.map(str::to_string)).await?;
        info!(
            session = %handle.session_id,
            ticket = %handle.ticket_id,
            role = %handle.role,
            "watching session for ticket"
        );
        Ok(())
    }

    async fn bind(
        &self,
        handle: &SessionHandle,
        directory: Option<String>,
    ) -> Result<(), StorageError> {
        self.bind_with_shutdown(handle, directory, &mut None).await
    }

    async fn bind_with_shutdown(
        &self,
        handle: &SessionHandle,
        directory: Option<String>,
        shutdown: &mut Option<&mut watch::Receiver<bool>>,
    ) -> Result<(), StorageError> {
        loop {
            let (sender, receiver) = watch::channel(());
            let pending = {
                let mut watched = lock(&self.watched);
                match watched.get(&handle.session_id) {
                    Some(Binding::Committed(existing)) => {
                        if existing.ticket_id == handle.ticket_id && existing.role == handle.role {
                            return Ok(());
                        }
                        return Err(StorageError::Backend(format!(
                            "session {} is already bound to ticket {} as {}, not ticket {} as {}",
                            handle.session_id,
                            existing.ticket_id,
                            existing.role,
                            handle.ticket_id,
                            handle.role
                        )));
                    }
                    Some(Binding::Pending(_, _, receiver)) => Some(receiver.clone()),
                    None => {
                        watched.insert(
                            handle.session_id.clone(),
                            Binding::Pending(handle.clone(), directory.clone(), receiver),
                        );
                        None
                    }
                }
            };
            if let Some(mut receiver) = pending {
                // Sender closure means the claim committed, failed, or was cancelled.
                if !wait_for_binding(&mut receiver, shutdown).await {
                    return Err(StorageError::Backend("mirror shutting down".to_string()));
                }
                continue;
            }
            let claim = BindClaim {
                watched: &self.watched,
                session_id: &handle.session_id,
                _sender: sender,
            };
            self.sessions
                .record_opened_in(handle, directory.as_deref())
                .await?;
            lock(&self.watched).insert(
                handle.session_id.clone(),
                Binding::Committed(handle.clone()),
            );
            if let Some(observer) = &self.observer {
                observer.session_bound(handle);
            }
            drop(claim);
            return Ok(());
        }
    }

    /// Waits for an observed claim and retries its binding once on rollback.
    /// A failed retry or a session with no claim is not eligible for mirroring.
    async fn wait_until_committed(&self, session_id: &str) -> bool {
        self.wait_until_committed_with_shutdown(session_id, &mut None)
            .await
    }

    async fn wait_until_committed_with_shutdown(
        &self,
        session_id: &str,
        shutdown: &mut Option<&mut watch::Receiver<bool>>,
    ) -> bool {
        let mut pending_handle = None;
        loop {
            let receiver = {
                let watched = lock(&self.watched);
                match watched.get(session_id) {
                    Some(Binding::Committed(_)) => return true,
                    Some(Binding::Pending(handle, directory, receiver)) => {
                        pending_handle = Some((handle.clone(), directory.clone()));
                        Some(receiver.clone())
                    }
                    None => None,
                }
            };
            let Some(mut receiver) = receiver else {
                return match pending_handle {
                    // Retry only an observed claim, never an unrelated session.
                    Some((handle, directory)) => self
                        .bind_with_shutdown(&handle, directory, shutdown)
                        .await
                        .is_ok(),
                    None => false,
                };
            };
            if !wait_for_binding(&mut receiver, shutdown).await {
                return false;
            }
        }
    }

    /// Stops mirroring a session and records it closed (deleting the
    /// session's `session.deleted` event does the same). Errors for sessions
    /// that were never watched.
    pub async fn close_session(&self, session_id: &str) -> Result<(), StorageError> {
        if !self.wait_until_committed(session_id).await {
            return Err(StorageError::Backend(format!(
                "session {session_id} is not watched"
            )));
        }
        // Record the close BEFORE un-watching (design D6): a transient
        // store error leaves the session watched — it keeps mirroring and
        // the close can be retried — instead of silently severing the
        // mirror on the first error.
        self.sessions.record_closed(session_id).await?;
        lock(&self.watched).remove(session_id);
        if let Some(observer) = &self.observer {
            observer.session_closed(session_id);
        }
        Ok(())
    }

    /// Runs until `shutdown` flips to `true`, (re)subscribing to the event
    /// stream and mirroring events for tracked sessions. See the module
    /// docs for the reconnection policy.
    pub async fn run(&self, shutdown: watch::Receiver<bool>) {
        let mut shutdown = shutdown;
        let mut backoff = RECONNECT_INITIAL_BACKOFF;
        info!("transcript mirror started");
        loop {
            if *shutdown.borrow_and_update() {
                info!("transcript mirror stopped");
                return;
            }
            match self.client.subscribe().await {
                Ok(stream) => {
                    debug!("subscribed to the OpenCode event stream");
                    backoff = RECONNECT_INITIAL_BACKOFF;
                    self.pump(stream, &mut shutdown).await;
                }
                Err(error) => warn!("OpenCode event stream unavailable, retrying: {error}"),
            }
            if *shutdown.borrow_and_update() {
                info!("transcript mirror stopped");
                return;
            }
            // Capped exponential backoff between (re)connections,
            // interrupted by shutdown so stopping never waits out the sleep.
            tokio::select! {
                _ = tokio::time::sleep(backoff) => {}
                _ = shutdown.changed() => {
                    info!("transcript mirror stopped");
                    return;
                }
            }
            backoff = (backoff * 2).min(RECONNECT_MAX_BACKOFF);
        }
    }

    /// Consumes one event stream until it ends (the run loop reconnects) or
    /// shutdown fires. Per-item errors are logged and skipped: malformed
    /// frames never kill the mirror, and the client keeps the stream open on
    /// decode errors.
    async fn pump(&self, mut stream: EventStream, shutdown: &mut watch::Receiver<bool>) {
        loop {
            if *shutdown.borrow() || shutdown.has_changed().is_err() {
                return;
            }
            tokio::select! {
                _ = shutdown.changed() => return,
                item = stream.next() => match item {
                    Some(Ok(event)) => self.handle_event_with_shutdown(&event, &mut Some(shutdown)).await,
                    Some(Err(error)) => warn!("event stream item failed, continuing: {error}"),
                    None => {
                        debug!("event stream closed by the server; resubscribing");
                        return;
                    }
                },
            }
        }
    }

    #[cfg(test)]
    async fn handle_event(&self, event: &Event) {
        self.handle_event_with_shutdown(event, &mut None).await;
    }

    async fn handle_event_with_shutdown(
        &self,
        event: &Event,
        shutdown: &mut Option<&mut watch::Receiver<bool>>,
    ) {
        match event {
            Event::Known(KnownEvent::SessionCreated(created)) => {
                self.bind_created(created, shutdown).await;
            }
            Event::Known(KnownEvent::SessionDeleted(deleted)) => {
                let session_id = deleted.data.session_id.as_str();
                if !self
                    .wait_until_committed_with_shutdown(session_id, shutdown)
                    .await
                {
                    return;
                }
                // Record the close BEFORE un-watching (design D6): a
                // transient store error leaves the session watched — it
                // keeps mirroring and the close is retried on the next
                // event — instead of permanently severing the mirror.
                match self.sessions.record_closed(session_id).await {
                    Ok(()) => {
                        lock(&self.watched).remove(session_id);
                        if let Some(observer) = &self.observer {
                            observer.session_closed(session_id);
                        }
                        debug!(
                            session = session_id,
                            "session deleted; closed and unwatched"
                        );
                    }
                    Err(error) => {
                        warn!(
                            session = session_id,
                            "could not record the session close: {error}"
                        );
                    }
                }
            }
            Event::Known(kind) => {
                let Some(session_id) = kind.session_id() else {
                    return;
                };
                if !self
                    .wait_until_committed_with_shutdown(session_id, shutdown)
                    .await
                {
                    return;
                }
                if let Some(entry) = transcript_entry(kind)
                    && let Err(error) = self.transcripts.append(session_id, &entry).await
                {
                    warn!(
                        session = session_id,
                        "could not append the transcript entry: {error}"
                    );
                }
            }
            Event::Unknown(value) => {
                // Forward compatibility (session-linkage spec policy): event
                // kinds the client does not know are ignored, never fatal.
                debug!(
                    kind = value
                        .get("type")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("unknown"),
                    "ignoring unknown event kind"
                );
            }
        }
    }

    /// Binds a `session.created` event when the session was started for a
    /// ticket; other sessions are neither bound nor mirrored.
    async fn bind_created(
        &self,
        created: &SessionCreatedEvent,
        shutdown: &mut Option<&mut watch::Receiver<bool>>,
    ) {
        let Some(handle) = bind_handle(created) else {
            debug!(session = %created.data.session_id, "session.created for a non-ticket session; not tracked");
            return;
        };
        let directory = Some(created.data.location.directory.clone());
        if let Err(error) = self.bind_with_shutdown(&handle, directory, shutdown).await {
            warn!(session = %handle.session_id, "could not record the session binding: {error}");
            return;
        }

        debug!(
            session = %handle.session_id,
            ticket = %handle.ticket_id,
            role = %handle.role,
            "session bound to ticket"
        );
    }
}

async fn wait_for_binding(
    binding: &mut watch::Receiver<()>,
    shutdown: &mut Option<&mut watch::Receiver<bool>>,
) -> bool {
    if let Some(shutdown) = shutdown {
        if *shutdown.borrow() || shutdown.has_changed().is_err() {
            return false;
        }
        tokio::select! {
            biased;
            _ = shutdown.changed() => false,
            _ = binding.changed() => true,
        }
    } else {
        let _ = binding.changed().await;
        true
    }
}

impl<S: SessionStore + 'static, T: TranscriptStore + 'static> TranscriptMirror<S, T> {
    /// Spawns the mirror as a background task; flip the shutdown watch (or
    /// drop its sender) to stop it — dropping the event stream closes the
    /// SSE connection. The wiring seam for the server lane (task 7.x).
    pub fn spawn(self: Arc<Self>, shutdown: watch::Receiver<bool>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move { self.run(shutdown).await })
    }
}

/// Builds the session handle a `session.created` event binds with: role and
/// ticket from the gateway's title convention, model from the event (the
/// model applied at creation), opened time from the event envelope.
fn bind_handle(created: &SessionCreatedEvent) -> Option<SessionHandle> {
    let (role, ticket_id) = crate::gateway::parse_session_title(created.data.title.as_deref()?)?;
    let model = created.data.model.as_ref().map(model_id);
    Some(SessionHandle {
        session_id: created.data.session_id.clone(),
        ticket_id,
        role,
        model,
        opened_at: epoch_millis_to_utc(created.envelope.created),
    })
}

/// `<provider>/<model>[#<variant>]` — the config-shaped spelling the gateway sends.
fn model_id(model: &ModelRef) -> String {
    let mut id = format!("{}/{}", model.provider_id, model.id);
    if let Some(variant) = &model.variant {
        id.push('#');
        id.push_str(variant);
    }
    id
}

/// Maps one session-scoped event onto a persisted transcript entry,
/// mirroring the gateway's message-level rendering (see the module docs).
/// Reasoning streams are not mirrored: only assistant text and run markers
/// persist.
fn transcript_entry(event: &KnownEvent) -> Option<TranscriptEntry> {
    let (speaker, content, created) = match event {
        KnownEvent::SessionTextEnded(e) => {
            (SPEAKER_ASSISTANT, e.data.text.clone(), e.envelope.created)
        }
        KnownEvent::SessionReasoningEnded(_) => return None,
        KnownEvent::SessionExecutionSucceeded(e) => (
            SPEAKER_IDLE,
            run_marker(MessageOutcome::Succeeded, None),
            e.envelope.created,
        ),
        KnownEvent::SessionExecutionFailed(e) => (
            SPEAKER_IDLE,
            run_marker(MessageOutcome::Failed, Some(&e.data.error.message)),
            e.envelope.created,
        ),
        KnownEvent::SessionExecutionInterrupted(e) => (
            SPEAKER_IDLE,
            run_marker(MessageOutcome::Interrupted, None),
            e.envelope.created,
        ),
        _ => return None,
    };
    Some(TranscriptEntry {
        speaker: speaker.to_string(),
        content,
        at: epoch_millis_to_utc(created),
        model: None,
        previous_model: None,
        tools: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use serde_json::json;
    use unicron_core::ActorRole;
    use unicron_core::memory::{InMemorySessionStore, InMemoryTranscriptStore};

    fn event(value: serde_json::Value) -> Event {
        Event::Unknown(value)
    }

    fn typed_deleted() -> Event {
        serde_json::from_value(json!({
            "id":"d","type":"session.deleted","data":{"sessionID":"ses_x"}
        }))
        .expect("typed session.deleted")
    }

    #[test]
    fn ended_streams_mirror_as_single_entries_and_deltas_do_not() {
        let ended: Event = serde_json::from_str(
            r#"{"id":"e1","created":1700000000000.0,"type":"session.text.ended",
                "data":{"sessionID":"s","assistantMessageID":"m","ordinal":1,"text":"hello"}}"#,
        )
        .unwrap();
        let Event::Known(kind) = &ended else {
            panic!("expected a typed text.ended, got {ended:?}")
        };
        assert!(matches!(kind, KnownEvent::SessionTextEnded(_)));
        let entry = transcript_entry(kind).expect("entry");
        assert_eq!(entry.speaker, "assistant");
        assert_eq!(entry.content, "hello");
        assert_eq!(
            entry.at,
            DateTime::from_timestamp_millis(1_700_000_000_000).unwrap()
        );

        let delta: Event = serde_json::from_str(
            r#"{"id":"e2","created":1700000000100.0,"type":"session.text.delta",
                "data":{"sessionID":"s","assistantMessageID":"m","ordinal":1,"delta":"he"}}"#,
        )
        .unwrap();
        let Event::Known(kind) = &delta else {
            panic!("expected a typed delta, got {delta:?}")
        };
        assert!(
            transcript_entry(kind).is_none(),
            "deltas are folded into the ended entry"
        );

        let reasoning: Event = serde_json::from_str(
            r#"{"id":"e3","created":1700000000200.0,"type":"session.reasoning.ended",
                "data":{"sessionID":"s","assistantMessageID":"m","ordinal":0,"text":"thinking"}}"#,
        )
        .unwrap();
        let Event::Known(kind) = &reasoning else {
            panic!("expected a typed reasoning.ended, got {reasoning:?}")
        };
        assert!(matches!(kind, KnownEvent::SessionReasoningEnded(_)));
        assert!(
            transcript_entry(kind).is_none(),
            "raw reasoning streams are not persisted by the mirror"
        );
    }

    #[test]
    fn execution_outcomes_mirror_as_run_markers() {
        for (kind_name, expected) in [
            ("session.execution.succeeded", "run succeeded"),
            (
                "session.execution.failed",
                "run failed: the provider is down",
            ),
            ("session.execution.interrupted", "run interrupted"),
        ] {
            let raw = match kind_name {
                "session.execution.succeeded" => json!({
                    "id":"e1","created":1700000000000.0,"type":kind_name,
                    "data":{"sessionID":"s"}
                }),
                "session.execution.failed" => json!({
                    "id":"e1","created":1700000000000.0,"type":kind_name,
                    "data":{"sessionID":"s","error":{"type":"provider","message":"the provider is down"}}
                }),
                _ => json!({
                    "id":"e1","created":1700000000000.0,"type":kind_name,
                    "data":{"sessionID":"s","reason":"user"}
                }),
            };
            let event: Event = serde_json::from_value(raw).unwrap();
            let Event::Known(kind) = &event else {
                panic!("expected a typed {kind_name}, got {event:?}")
            };
            let entry = transcript_entry(kind).expect("entry");
            assert_eq!(entry.speaker, "idle");
            assert_eq!(entry.content, expected);
        }
    }

    #[test]
    fn non_transcript_events_map_to_nothing() {
        for raw in [
            json!({"id":"e1","type":"session.idle","data":{"sessionID":"s"}}),
            json!({"id":"e2","type":"session.step.started","data":{"sessionID":"s","assistantMessageID":"m","agent":"planner","model":{"id":"m","providerID":"p"},"started":0.0}}),
            json!({"id":"e3","type":"session.tool.called","data":{"sessionID":"s","assistantMessageID":"m","id":"t","input":{},"executed":true}}),
            json!({"id":"e4","type":"permission.asked","data":{"id":"p","sessionID":"s","action":"edit","resources":[]}}),
            json!({"id":"e5","type":"server.connected","data":{"stream":"x"}}),
        ] {
            let event: Event = serde_json::from_value(raw).unwrap();
            let Event::Known(kind) = &event else {
                panic!("expected a typed event, got {event:?}")
            };
            assert!(transcript_entry(kind).is_none(), "{kind:?}");
        }
    }

    #[tokio::test]
    async fn reasoning_streams_are_not_mirrored_while_text_and_run_markers_are() {
        let mirror = TranscriptMirror::new(
            OpenCodeClient::new("http://127.0.0.1:9").unwrap(),
            InMemorySessionStore::new(),
            InMemoryTranscriptStore::new(),
        );
        let handle = SessionHandle {
            session_id: "ses_reason".to_string(),
            ticket_id: unicron_core::Ticket::new("t").id,
            role: ActorRole::Implementer,
            model: None,
            opened_at: Utc::now(),
        };
        mirror.watch(&handle).await.unwrap();

        let reasoning: Event = serde_json::from_value(json!({
            "id":"e1","created":1.0,"type":"session.reasoning.ended",
            "data":{"sessionID":"ses_reason","assistantMessageID":"m","ordinal":0,"text":"hidden thought"}
        }))
        .expect("typed reasoning.ended");
        mirror.handle_event(&reasoning).await;
        assert!(
            mirror
                .transcripts()
                .read("ses_reason")
                .await
                .unwrap()
                .is_empty(),
            "reasoning event must append no stored entry"
        );

        let text: Event = serde_json::from_value(json!({
            "id":"e2","created":2.0,"type":"session.text.ended",
            "data":{"sessionID":"ses_reason","assistantMessageID":"m","ordinal":1,"text":"visible answer"}
        }))
        .expect("typed text.ended");
        mirror.handle_event(&text).await;
        let succeeded: Event = serde_json::from_value(json!({
            "id":"e3","created":3.0,"type":"session.execution.succeeded",
            "data":{"sessionID":"ses_reason"}
        }))
        .expect("typed execution.succeeded");
        mirror.handle_event(&succeeded).await;

        let transcript = mirror.transcripts().read("ses_reason").await.unwrap();
        assert_eq!(transcript.len(), 2, "text and run marker still mirror");
        assert_eq!(transcript[0].speaker, "assistant");
        assert_eq!(transcript[0].content, "visible answer");
        assert_eq!(transcript[1].speaker, "idle");
        assert_eq!(transcript[1].content, "run succeeded");
        assert!(
            transcript
                .iter()
                .all(|entry| entry.speaker != "reasoning"
                    && !entry.content.contains("hidden thought")),
            "no reasoning entry or text is persisted"
        );
    }

    #[tokio::test]
    async fn unknown_event_kinds_are_ignored_not_fatal() {
        let mirror = TranscriptMirror::new(
            OpenCodeClient::new("http://127.0.0.1:9").unwrap(),
            InMemorySessionStore::new(),
            InMemoryTranscriptStore::new(),
        );
        let handle = SessionHandle {
            session_id: "ses_x".to_string(),
            ticket_id: unicron_core::Ticket::new("t").id,
            role: ActorRole::Planner,
            model: None,
            opened_at: Utc::now(),
        };
        mirror.watch(&handle).await.unwrap();

        // A future event kind, and a kindless frame: neither appends nor panics.
        mirror
            .handle_event(&event(json!({
                "id":"e1","created":1.0,"type":"brand-new-future-kind",
                "data":{"sessionID":"ses_x","payload":42}
            })))
            .await;
        mirror
            .handle_event(&event(json!({"id":"e2","created":1.0})))
            .await;
        assert!(mirror.transcripts().read("ses_x").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn deleted_sessions_stop_being_mirrored_and_close_is_recorded() {
        let mirror = TranscriptMirror::new(
            OpenCodeClient::new("http://127.0.0.1:9").unwrap(),
            InMemorySessionStore::new(),
            InMemoryTranscriptStore::new(),
        );
        let handle = SessionHandle {
            session_id: "ses_x".to_string(),
            ticket_id: unicron_core::Ticket::new("t").id,
            role: ActorRole::Verifier,
            model: None,
            opened_at: Utc::now(),
        };
        mirror.watch(&handle).await.unwrap();

        let text_ended = |text: &str| {
            // Typed decode, as the event stream would deliver it.
            serde_json::from_value(json!({
                "id":"e","created":1.0,"type":"session.text.ended",
                "data":{"sessionID":"ses_x","assistantMessageID":"m","ordinal":0,"text":text}
            }))
            .expect("typed text.ended")
        };
        mirror.handle_event(&text_ended("before deletion")).await;
        mirror.handle_event(&typed_deleted()).await;
        mirror.handle_event(&text_ended("after deletion")).await;

        assert!(mirror.watched().is_empty(), "the session was unwatched");
        let transcript = mirror.transcripts().read("ses_x").await.unwrap();
        assert_eq!(transcript.len(), 1, "entries after deletion are ignored");
        assert_eq!(transcript[0].content, "before deletion");
        // Closing again is refused: the session is no longer watched.
        assert!(mirror.close_session("ses_x").await.is_err());
    }

    #[tokio::test]
    async fn watch_is_idempotent_and_close_session_records_the_close() {
        let mirror = TranscriptMirror::new(
            OpenCodeClient::new("http://127.0.0.1:9").unwrap(),
            InMemorySessionStore::new(),
            InMemoryTranscriptStore::new(),
        );
        let ticket = unicron_core::Ticket::new("t").id;
        let handle = SessionHandle {
            session_id: "ses_y".to_string(),
            ticket_id: ticket,
            role: ActorRole::Implementer,
            model: Some("p/m".to_string()),
            opened_at: Utc::now(),
        };
        mirror.watch(&handle).await.unwrap();
        mirror.watch(&handle).await.unwrap();
        for conflicting in [
            SessionHandle {
                ticket_id: uuid::Uuid::now_v7(),
                ..handle.clone()
            },
            SessionHandle {
                role: ActorRole::Verifier,
                ..handle.clone()
            },
        ] {
            assert!(mirror.watch(&conflicting).await.is_err());
        }
        assert_eq!(mirror.watched().len(), 1);
        assert_eq!(
            mirror
                .sessions()
                .list_for_ticket(ticket)
                .await
                .unwrap()
                .len(),
            1
        );

        mirror.close_session("ses_y").await.unwrap();
        assert!(mirror.watched().is_empty());
        assert!(mirror.close_session("ses_y").await.is_err());
    }
}
