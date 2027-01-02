//! The OpenCode event relay: subscribes to OpenCode's SSE event feed and
//! translates the events the board cares about into [`BoardEvent`]s
//! (design D3). Session activity becomes the card's active-work indicator;
//! content movement becomes a transcript refetch hint.
//!
//! This is the second fan-out source: the orchestrator's NATS lane plugs into
//! the same fan-out later without changing anything downstream.

use std::collections::HashMap;

use futures_util::StreamExt;
use unicron_opencode_client::types::event::{Event, KnownEvent, SessionStatus};

use crate::dto::BoardEvent;
use crate::state::{AppServices, RELAY_BACKOFF};

/// Relay-local session lineage: child session ID → parent session ID, learned
/// from `session.created` (`parentID`) and `experimental.job.updated`. Kept
/// across SSE reconnects; unresolved sessions fall back to `get_session`.
#[derive(Default)]
struct RelayState {
    child_parent: HashMap<String, String>,
}

/// Spawn the relay as a background task (one connection, reconnected with
/// backoff; the board degrades to manual refresh while OpenCode is down).
pub fn spawn(services: AppServices) {
    tokio::spawn(async move {
        run(services).await;
    });
}

async fn run(services: AppServices) {
    let mut state = RelayState::default();
    loop {
        match services.client.subscribe().await {
            Ok(mut stream) => {
                while let Some(item) = stream.next().await {
                    match item {
                        Ok(event) => handle(&services, &mut state, event).await,
                        Err(error) => {
                            tracing::warn!(
                                "opencode event stream failed: {error}; reconnecting in {RELAY_BACKOFF:?}"
                            );
                            break;
                        }
                    }
                }
            }
            Err(error) => {
                tracing::warn!(
                    "connecting to opencode events failed: {error}; retrying in {RELAY_BACKOFF:?}"
                );
            }
        }
        tokio::time::sleep(RELAY_BACKOFF).await;
    }
}

async fn handle(services: &AppServices, state: &mut RelayState, event: Event) {
    let kind = event.kind().to_string();
    let Some(session_id) = event.session_id().map(str::to_string) else {
        return;
    };

    match kind.as_str() {
        // Session lineage: subagent child sessions stream under their own id;
        // remember their parent so their events reach the linked transcript.
        "session.created" => {
            if let Event::Known(KnownEvent::SessionCreated(created)) = &event
                && let Some(parent) = &created.data.parent_id
            {
                state
                    .child_parent
                    .insert(created.data.session_id.clone(), parent.clone());
            }
        }
        // Generating state: session status + execution lifecycle.
        "session.status"
        | "session.execution.started"
        | "session.execution.succeeded"
        | "session.execution.failed"
        | "session.execution.interrupted" => {
            let generating = match &event {
                Event::Known(KnownEvent::SessionStatus(status)) => {
                    !matches!(status.data.status, SessionStatus::Idle)
                }
                Event::Known(KnownEvent::SessionExecutionStarted(_)) => true,
                Event::Known(_) => false,
                // Unknown payload shape: refuse to guess, tell clients to refetch.
                Event::Unknown(_) => {
                    services.fanout.publish(BoardEvent::Refresh);
                    return;
                }
            };
            announce_activity(services, &session_id, generating).await;
        }
        // Background jobs (subagent and shell): a new child session may be
        // announced here, and job start/completion changes the transcript.
        "experimental.job.updated" => {
            if let Event::Known(KnownEvent::ExperimentalJobUpdated(job)) = &event
                && let Some(child) = &job.data.info.child_session_id
            {
                state
                    .child_parent
                    .insert(child.clone(), job.data.info.session_id.clone());
            }
            publish_transcript_update(services, state, &session_id).await;
        }
        // Content movement (including streaming tool input/progress and shell
        // lifecycle): the transcript pane refetches (passive read).
        "session.text.started"
        | "session.text.delta"
        | "session.text.ended"
        | "session.reasoning.started"
        | "session.reasoning.delta"
        | "session.reasoning.ended"
        | "session.tool.input.started"
        | "session.tool.input.delta"
        | "session.tool.input.ended"
        | "session.tool.called"
        | "session.tool.durable"
        | "session.tool.progress"
        | "session.tool.success"
        | "session.tool.failed"
        | "session.message.content.updated"
        | "session.shell.started"
        | "session.shell.ended" => {
            publish_transcript_update(services, state, &session_id).await;
        }
        _ => {}
    }
}

/// Publish a transcript update hint for `session_id`, or for its nearest
/// linked ancestor when the event belongs to a subagent child session.
async fn publish_transcript_update(
    services: &AppServices,
    state: &mut RelayState,
    session_id: &str,
) {
    let mut current = session_id.to_string();
    for _ in 0..4 {
        if let Some(ticket_id) = services.registry.ticket_of(&current) {
            services.fanout.publish(BoardEvent::TranscriptUpdated {
                ticket_id: ticket_id.to_string(),
                session_id: current,
            });
            return;
        }
        let Some(parent) = resolve_parent(services, state, &current).await else {
            return;
        };
        if parent == current {
            return;
        }
        current = parent;
    }
}

async fn resolve_parent(
    services: &AppServices,
    state: &mut RelayState,
    session_id: &str,
) -> Option<String> {
    if let Some(parent) = state.child_parent.get(session_id) {
        return Some(parent.clone());
    }
    let session = services.client.get_session(session_id).await.ok()?;
    let parent = session.parent_id.unwrap_or_else(|| session_id.to_string());
    state
        .child_parent
        .insert(session_id.to_string(), parent.clone());
    Some(parent)
}

async fn announce_activity(services: &AppServices, session_id: &str, generating: bool) {
    // Only real transitions are announced (busy events repeat).
    if !services.registry.set_generating(session_id, generating) {
        return;
    }
    match services.registry.ticket_of(session_id) {
        Some(ticket_id) => services.fanout.publish(BoardEvent::SessionActivity {
            ticket_id: ticket_id.to_string(),
            session_id: session_id.to_string(),
            generating,
        }),
        None => services.fanout.publish(BoardEvent::Refresh),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use futures_util::future::BoxFuture;
    use serde_json::json;
    use unicron_core::memory::{
        InMemoryEscalationStore, InMemoryFactoryStateStore, InMemorySessionGateway,
        InMemorySessionStore, InMemoryTicketRepository, InMemoryTranscriptStore,
    };
    use unicron_core::{ActorRole, SessionHandle};
    use unicron_opencode_client::OpenCodeClient;

    use super::*;
    use crate::bootstrap::{BootstrapError, BootstrapReport, ProjectBootstrapper};
    use crate::state::{ProjectHandle, SessionRegistry};

    struct ReadyBootstrapper;

    impl ProjectBootstrapper for ReadyBootstrapper {
        fn ensure<'a>(
            &'a self,
            _project: &'a std::path::Path,
        ) -> BoxFuture<'a, Result<BootstrapReport, BootstrapError>> {
            Box::pin(async { Ok(BootstrapReport::default()) })
        }
    }

    fn services(base_url: &str) -> AppServices {
        AppServices {
            tickets: Arc::new(InMemoryTicketRepository::new()),
            human_actions: Default::default(),
            sessions: Arc::new(InMemorySessionGateway::new()),
            session_store: Arc::new(InMemorySessionStore::new()),
            transcripts: Arc::new(InMemoryTranscriptStore::new()),
            escalations: Arc::new(InMemoryEscalationStore::new()),
            factory_state: Arc::new(InMemoryFactoryStateStore::new()),
            fanout: crate::events::InMemoryFanout::shared(64),
            client: Arc::new(OpenCodeClient::new(base_url).unwrap()),
            registry: SessionRegistry::new(),
            project: ProjectHandle::new(None),
            boot_binding: None,
            binding_lock: Default::default(),
            projects_root: None,
            triggers: None,
            project_bootstrapper: Arc::new(ReadyBootstrapper),
            bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
            prd_proof_verifier: Some(Arc::new(crate::prd::StructuralPrdProofVerifier)),
            best_practices_library: None,
            active_ticket_limit: 3,
            terminal_env_override: Some(false),
            terminal_allowed_hosts: Vec::new(),
            host_tools: Arc::new(crate::hosttools::DirectHostToolBackend::new()),
        }
    }

    fn linked_parent(services: &AppServices, session_id: &str) -> uuid::Uuid {
        let ticket_id = uuid::Uuid::now_v7();
        services.registry.insert(SessionHandle {
            session_id: session_id.to_string(),
            ticket_id,
            role: ActorRole::Planner,
            model: None,
            opened_at: chrono::Utc::now(),
        });
        ticket_id
    }

    fn next_transcript_update(
        rx: &mut tokio::sync::broadcast::Receiver<BoardEvent>,
    ) -> (String, String) {
        match rx.try_recv().expect("a board event") {
            BoardEvent::TranscriptUpdated {
                ticket_id,
                session_id,
            } => (ticket_id, session_id),
            other => panic!("expected transcript update, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn tool_streaming_and_content_events_publish_transcript_updates() {
        let services = services("http://127.0.0.1:1");
        let ticket_id = linked_parent(&services, "ses_parent");
        let mut rx = services.fanout.subscribe();
        let mut state = RelayState::default();

        let events = [
            json!({"id": "e1", "type": "session.tool.input.delta",
                   "data": {"sessionID": "ses_parent", "assistantMessageID": "msg_a",
                            "id": "call_1", "delta": "{\"cmd\":\""}}),
            json!({"id": "e2", "type": "session.tool.called",
                   "data": {"sessionID": "ses_parent", "assistantMessageID": "msg_a",
                            "id": "call_1", "input": {"cmd": "echo hi"}, "executed": true}}),
            json!({"id": "e3", "type": "session.tool.progress",
                   "data": {"sessionID": "ses_parent", "assistantMessageID": "msg_a",
                            "id": "call_1", "metadata": {"shellID": "sh_1"}}}),
            json!({"id": "e4", "type": "session.tool.durable",
                   "data": {"sessionID": "ses_parent", "assistantMessageID": "msg_a",
                            "id": "call_1", "data": {"k": 1}}}),
            json!({"id": "e5", "type": "session.message.content.updated",
                   "data": {"sessionID": "ses_parent", "messageID": "msg_a",
                            "content": [{"type": "text", "text": "hi"}]}}),
            json!({"id": "e6", "type": "session.shell.started",
                   "data": {"sessionID": "ses_parent", "shell": {"id": "sh_1"}}}),
        ];
        for value in events {
            handle(&services, &mut state, Event::from(value)).await;
            assert_eq!(
                next_transcript_update(&mut rx),
                (ticket_id.to_string(), "ses_parent".to_string())
            );
        }
    }

    #[tokio::test]
    async fn child_session_events_resolve_to_the_linked_parent_via_lineage() {
        let services = services("http://127.0.0.1:1");
        let ticket_id = linked_parent(&services, "ses_parent");
        let mut rx = services.fanout.subscribe();
        let mut state = RelayState::default();

        // A job update names the parent/child pair and publishes for the parent.
        handle(
            &services,
            &mut state,
            Event::from(json!({
                "id": "e_job", "type": "experimental.job.updated",
                "data": {"info": {"kind": "subagent", "id": "ses_child",
                                  "sessionID": "ses_parent", "status": "running",
                                  "childSessionID": "ses_child"}}
            })),
        )
        .await;
        assert_eq!(
            next_transcript_update(&mut rx),
            (ticket_id.to_string(), "ses_parent".to_string())
        );

        // Child content events map up to the parent's linked ticket.
        handle(
            &services,
            &mut state,
            Event::from(json!({
                "id": "e_child", "type": "session.text.delta",
                "data": {"sessionID": "ses_child", "assistantMessageID": "msg_c",
                         "ordinal": 1, "delta": "child output"}
            })),
        )
        .await;
        assert_eq!(
            next_transcript_update(&mut rx),
            (ticket_id.to_string(), "ses_parent".to_string())
        );
    }

    #[tokio::test]
    async fn child_session_events_resolve_via_session_created_and_get_session_fallback() {
        // Stub OpenCode session detail with `parentID`.
        let app = axum::Router::new().route(
            "/api/session/{session_id}",
            axum::routing::get(|| async {
                axum::Json(json!({
                    "data": {
                        "id": "ses_child",
                        "projectID": "stub",
                        "cost": 0.0,
                        "tokens": {"input": 0.0, "output": 0.0, "reasoning": 0.0,
                                   "cache": {"read": 0.0, "write": 0.0}},
                        "time": {"created": 1700000000000.0, "updated": 1700000001000.0},
                        "location": {"directory": "/projects/demo"},
                        "parentID": "ses_parent",
                        "title": "child"
                    }
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let services = services(&base);
        let ticket_id = linked_parent(&services, "ses_parent");
        let mut rx = services.fanout.subscribe();

        let session = services
            .client
            .get_session("ses_child")
            .await
            .expect("stub session");
        assert_eq!(session.parent_id.as_deref(), Some("ses_parent"));

        // Fallback path: unknown child, lineage fetched from get_session.
        let mut state = RelayState::default();
        handle(
            &services,
            &mut state,
            Event::from(json!({
                "id": "e_child", "type": "session.tool.progress",
                "data": {"sessionID": "ses_child", "assistantMessageID": "msg_c",
                         "id": "call_c", "metadata": {"shellID": "sh_c"}}
            })),
        )
        .await;
        assert_eq!(
            next_transcript_update(&mut rx),
            (ticket_id.to_string(), "ses_parent".to_string())
        );
        assert_eq!(
            state.child_parent.get("ses_child").map(String::as_str),
            Some("ses_parent")
        );

        // session.created learns the lineage without a network lookup.
        let mut state = RelayState::default();
        handle(
            &services,
            &mut state,
            Event::from(json!({
                "id": "e_created", "type": "session.created",
                "data": {
                    "sessionID": "ses_child_2", "projectID": "stub",
                    "location": {"directory": "/projects/demo"}, "slug": "stub",
                    "version": "0", "parentID": "ses_parent"
                }
            })),
        )
        .await;
        assert_eq!(
            state.child_parent.get("ses_child_2").map(String::as_str),
            Some("ses_parent")
        );
        handle(
            &services,
            &mut state,
            Event::from(json!({
                "id": "e_child_2", "type": "session.text.delta",
                "data": {"sessionID": "ses_child_2", "assistantMessageID": "msg_c2",
                         "ordinal": 1, "delta": "more"}
            })),
        )
        .await;
        assert_eq!(
            next_transcript_update(&mut rx),
            (ticket_id.to_string(), "ses_parent".to_string())
        );

        server.abort();
    }

    #[tokio::test]
    async fn successful_root_session_lookup_is_cached_as_no_parent() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let requests = Arc::new(AtomicUsize::new(0));
        let route_requests = requests.clone();
        let app = axum::Router::new().route(
            "/api/session/{session_id}",
            axum::routing::get(move || {
                let requests = route_requests.clone();
                async move {
                    requests.fetch_add(1, Ordering::SeqCst);
                    axum::Json(json!({
                        "data": {
                            "id": "ses_root",
                            "projectID": "stub",
                            "cost": 0.0,
                            "tokens": {"input": 0.0, "output": 0.0, "reasoning": 0.0,
                                       "cache": {"read": 0.0, "write": 0.0}},
                            "time": {"created": 1700000000000.0, "updated": 1700000001000.0},
                            "location": {"directory": "/projects/demo"},
                            "parentID": null,
                            "title": "root"
                        }
                    }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let services = services(&base);
        let mut state = RelayState::default();

        assert_eq!(
            resolve_parent(&services, &mut state, "ses_root").await,
            Some("ses_root".to_string())
        );
        assert_eq!(
            resolve_parent(&services, &mut state, "ses_root").await,
            Some("ses_root".to_string())
        );
        assert_eq!(requests.load(Ordering::SeqCst), 1);

        server.abort();
    }
}
