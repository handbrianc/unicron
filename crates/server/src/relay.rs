//! The OpenCode event relay: subscribes to OpenCode's SSE event feed and
//! translates the events the board cares about into [`BoardEvent`]s
//! (design D3). Session activity becomes the card's active-work indicator;
//! content movement becomes a transcript refetch hint.
//!
//! This is the second fan-out source: the orchestrator's NATS lane plugs into
//! the same fan-out later without changing anything downstream.

use futures_util::StreamExt;
use unicron_opencode_client::types::event::{Event, KnownEvent, SessionStatus};

use crate::dto::BoardEvent;
use crate::state::{AppServices, RELAY_BACKOFF};

/// Spawn the relay as a background task (one connection, reconnected with
/// backoff; the board degrades to manual refresh while OpenCode is down).
pub fn spawn(services: AppServices) {
    tokio::spawn(async move {
        run(services).await;
    });
}

async fn run(services: AppServices) {
    loop {
        match services.client.subscribe().await {
            Ok(mut stream) => {
                while let Some(item) = stream.next().await {
                    match item {
                        Ok(event) => handle(&services, event).await,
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

async fn handle(services: &AppServices, event: Event) {
    let kind = event.kind();
    let Some(session_id) = event.session_id().map(str::to_string) else {
        return;
    };

    match kind {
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
        // Content movement: the transcript pane refetches (passive read).
        "session.text.started"
        | "session.text.delta"
        | "session.text.ended"
        | "session.reasoning.started"
        | "session.reasoning.delta"
        | "session.reasoning.ended"
        | "session.tool.success"
        | "session.tool.failed" => {
            if let Some(ticket_id) = services.registry.ticket_of(&session_id) {
                services.fanout.publish(BoardEvent::TranscriptUpdated {
                    ticket_id: ticket_id.to_string(),
                    session_id,
                });
            }
        }
        _ => {}
    }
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
