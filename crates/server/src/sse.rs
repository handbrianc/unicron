//! `GET /api/events` — the board's live event stream (design D3).
//!
//! Every [`BoardEvent`] published into the fan-out is streamed as an SSE
//! `data:` frame (JSON). Optional query filters narrow a connection's events:
//! `?ticket=<id>` only ticket events for that ticket, `?session=<id>` only
//! events for that session. A `refresh` event is always delivered — it is the
//! "you fell behind (or something ambiguous happened), refetch" hint that
//! keeps clients correct even when they cannot consume fast enough.

use std::convert::Infallible;

use axum::extract::{Query, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::stream::{Stream, StreamExt};
use serde::Deserialize;
use tokio_stream::wrappers::BroadcastStream;

use crate::dto::BoardEvent;
use crate::state::AppServices;

#[derive(Debug, Default, Clone, Deserialize)]
pub struct EventFilters {
    /// Only events for this ticket id.
    pub ticket: Option<String>,
    /// Only events for this session id.
    pub session: Option<String>,
}

/// Whether the connection wants this event, given its filters.
fn ticket_of(event: &BoardEvent) -> Option<&str> {
    match event {
        BoardEvent::TicketCreated { ticket_id, .. }
        | BoardEvent::TicketUpdated { ticket_id, .. }
        | BoardEvent::SessionActivity { ticket_id, .. }
        | BoardEvent::TranscriptUpdated { ticket_id, .. } => Some(ticket_id),
        BoardEvent::Refresh => None,
    }
}

fn session_of(event: &BoardEvent) -> Option<&str> {
    match event {
        BoardEvent::SessionActivity { session_id, .. }
        | BoardEvent::TranscriptUpdated { session_id, .. } => Some(session_id),
        _ => None,
    }
}

fn wanted(filters: &EventFilters, event: &BoardEvent) -> bool {
    if matches!(event, BoardEvent::Refresh) {
        return true;
    }
    if let Some(want) = &filters.ticket
        && ticket_of(event).is_some_and(|id| id != want)
    {
        return false;
    }
    if let Some(want) = &filters.session {
        match session_of(event) {
            Some(id) if id == want => {}
            _ => return false,
        }
    }
    true
}

pub async fn events(
    State(services): State<AppServices>,
    Query(filters): Query<EventFilters>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = services.fanout.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(move |item| {
        let filters = filters.clone();
        async move {
            match item {
                Ok(event) if wanted(&filters, &event) => {
                    // Unnamed events arrive via `onmessage` in the browser.
                    Some(Ok(Event::default().json_data(event).ok()?))
                }
                // A slow consumer lagged: send the refetch hint instead of
                // replaying events it cannot trust.
                Err(tokio_stream::wrappers::errors::BroadcastStreamRecvError::Lagged(_)) => {
                    Some(Ok(Event::default().json_data(BoardEvent::Refresh).ok()?))
                }
                Ok(_) => None,
            }
        }
    });

    Sse::new(stream).keep_alive(KeepAlive::default())
}
