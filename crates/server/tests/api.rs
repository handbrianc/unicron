//! Integration tests for the JSON API: endpoint inventory, refusal payloads,
//! drill-down docs, session lifecycle, and the SSE stream (task 7.1).
//!
//! The suite builds the router against the in-memory ports directly (the same
//! wiring `serve` uses), with a temp directory as the factory project.

#![cfg(feature = "ssr")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use unicron_core::memory::{
    InMemoryEscalationStore, InMemorySessionGateway, InMemorySessionStore,
    InMemoryTicketRepository, InMemoryTranscriptStore,
};
use unicron_core::{ActorRole, SessionHandle, TranscriptStore};
use unicron_opencode_client::OpenCodeClient;

use unicron_orchestrator::TranscriptMirror;
use unicron_server::state::{AppServices, SessionRegistry};
use unicron_server::{events::InMemoryFanout, serve::build_router};

/// A router + the typed stores the tests need to seed/inspect.
struct TestApp {
    router: axum::Router,
    services: AppServices,
    transcripts: Arc<InMemoryTranscriptStore>,
}

fn test_app(project: &Path) -> TestApp {
    let transcripts = Arc::new(InMemoryTranscriptStore::new());
    let services = AppServices {
        tickets: Arc::new(InMemoryTicketRepository::new()),
        sessions: Arc::new(InMemorySessionGateway::new()),
        session_store: Arc::new(InMemorySessionStore::new()),
        transcripts: transcripts.clone(),
        escalations: Arc::new(InMemoryEscalationStore::new()),
        fanout: InMemoryFanout::shared(64),
        client: Arc::new(
            OpenCodeClient::new("http://127.0.0.1:1").expect("client with unreachable endpoint"),
        ),
        registry: unicron_server::state::SessionRegistry::new(),
        project_path: project.to_path_buf(),
        openchamber: None,
        triggers: None,
    };
    let router = build_router(services.clone());
    TestApp {
        router,
        services,
        transcripts,
    }
}

/// A factory project fixture: one OpenSpec change with a proposal and a
/// supplemental doc, one change with no proposal.
fn write_project(dir: &Path) {
    let prepared = dir.join("openspec/changes/add-dashboard");
    std::fs::create_dir_all(&prepared).unwrap();
    std::fs::write(
        prepared.join("proposal.md"),
        "# Proposal\n\nINVEST-format proposal body\n",
    )
    .unwrap();
    std::fs::write(prepared.join("design.md"), "## Design\n\nthe design\n").unwrap();

    let empty = dir.join("openspec/changes/empty-change");
    std::fs::create_dir_all(&empty).unwrap();
}

async fn get(app: &TestApp, uri: &str) -> (StatusCode, Value) {
    let response = app
        .router
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body)
            .unwrap_or(Value::String(String::from_utf8_lossy(&body).into_owned()))
    };
    (status, value)
}

async fn post(app: &TestApp, uri: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (status, value)
}

fn tmp_project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    write_project(dir.path());
    let path = dir.path().to_path_buf();
    (dir, path)
}

#[tokio::test]
async fn health_and_empty_board() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let (status, body) = get(&app, "/api/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!("ok"));

    let (status, body) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["tickets"], json!([]));
}

#[tokio::test]
async fn create_raw_idea_and_gate_refusal_payload() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    // A raw idea starts in `idea` with no proposal.
    let (status, ticket) = post(&app, "/api/tickets", json!({"title": "  shiny idea  "})).await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    assert_eq!(ticket["status"], "idea");
    assert_eq!(ticket["title"], "shiny idea");
    assert_eq!(ticket["has_proposal"], false);
    let id = ticket["id"].as_str().unwrap().to_string();

    // Advancing a raw idea to `proposed` is refused by the proposal gate —
    // the refusal payload is the API contract (gate + unmet criteria).
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/advance"),
        json!({"to": "proposed"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "gate_refused");
    assert_eq!(refusal["gate"], "proposal");
    assert!(
        refusal["unmet_criteria"]
            .as_array()
            .is_some_and(|c| !c.is_empty()),
        "{refusal}"
    );

    // Illegal transitions name from/to and the allowed targets.
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/advance"),
        json!({"to": "done"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "illegal_transition");
    assert_eq!(refusal["from"], "idea");
    assert_eq!(refusal["to"], "done");
    assert_eq!(refusal["allowed"], json!(["proposed"]));

    // Unknown statuses are a 400.
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/advance"),
        json!({"to": "sideways"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert_eq!(refusal["code"], "invalid_status");

    // The refusal did not move the ticket.
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(board["tickets"][0]["status"], "idea");
}

#[tokio::test]
async fn create_from_openspec_change_with_docs() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    // The change's proposal is on disk: the ticket starts `proposed`.
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "add dashboard", "change_id": "add-dashboard"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    assert_eq!(ticket["status"], "proposed");
    assert_eq!(ticket["has_proposal"], true);
    assert_eq!(ticket["change_id"], "add-dashboard");
    let id = ticket["id"].as_str().unwrap().to_string();

    // Drill-down: proposal read from disk + supplemental docs.
    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["proposal"]["name"], "proposal.md");
    assert!(
        detail["proposal"]["content"]
            .as_str()
            .is_some_and(|c| c.contains("INVEST-format proposal body")),
        "{detail}"
    );
    assert_eq!(detail["proposal_missing"], false);
    let docs = detail["supplemental_docs"].as_array().unwrap();
    assert_eq!(docs.len(), 1, "{detail}");
    assert_eq!(docs[0]["name"], "design.md");

    // A change without a proposal on disk starts `idea` with the
    // missing-proposal state.
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "empty change", "change_id": "empty-change"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    assert_eq!(ticket["status"], "idea");
    let id = ticket["id"].as_str().unwrap().to_string();
    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["proposal_missing"], true, "{detail}");
    assert!(detail["proposal"].is_null(), "{detail}");

    // Path traversal in the change id is rejected.
    let (status, refusal) = post(
        &app,
        "/api/tickets",
        json!({"title": "evil", "change_id": "../evil"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert_eq!(refusal["code"], "invalid_input");
}

#[tokio::test]
async fn ticket_not_found_is_404() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let (status, body) = get(&app, "/api/tickets/00000000-0000-0000-0000-000000000000").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "ticket_not_found");
}

#[tokio::test]
async fn escalate_and_resume_move_the_ticket() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "stuck work"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();

    // Escalate: the ticket moves to blocked with the case + reason.
    let (status, blocked) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({"case": "failing_tests", "reason": "suite red on main", "evidence": ["test.log"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{blocked}");
    assert_eq!(blocked["status"], "blocked");
    assert_eq!(blocked["blocked"]["case"], "failing_tests");
    assert_eq!(blocked["blocked"]["case_label"], "failing tests");
    assert_eq!(blocked["blocked"]["prior_status"], "idea");
    assert_eq!(blocked["blocked"]["reason"], "suite red on main");

    // Escalating again is refused (already blocked).
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({"case": "failing_tests", "reason": "again"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "invalid_state");

    // Unknown case is a 400.
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({"case": "vibes", "reason": "off"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert_eq!(refusal["code"], "invalid_case");

    // Resume returns the ticket to its prior status.
    let (status, resumed) = post(&app, &format!("/api/tickets/{id}/resume"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(resumed["status"], "idea");
    assert!(resumed["blocked"].is_null(), "{resumed}");

    // Resuming a flowing ticket is refused.
    let (status, refusal) = post(&app, &format!("/api/tickets/{id}/resume"), json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "invalid_state");
}

#[tokio::test]
async fn session_lifecycle_and_transcript_link_check() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "with sessions"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();

    // Open a session: the default role for `idea` is planner.
    let (status, session) = post(&app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    assert_eq!(status, StatusCode::CREATED, "{session}");
    assert_eq!(session["role"], "planner");
    assert_eq!(session["closed"], false);
    let session_id = session["session_id"].as_str().unwrap().to_string();

    // Unknown role is a 400.
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/sessions"),
        json!({"role": "wizard"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");

    // Transcripts only exist for linked sessions.
    let (status, refusal) = get(
        &app,
        &format!("/api/tickets/{id}/sessions/not-linked/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{refusal}");
    assert_eq!(refusal["code"], "ticket_not_found");

    // A linked session's transcript: OpenCode is unreachable here, and the
    // mirrored store is empty, so the response carries the reason.
    let (status, transcript) = get(
        &app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    assert_eq!(transcript["session_id"], session_id);
    assert!(
        transcript["error"]
            .as_str()
            .is_some_and(|e| e.contains("unavailable")),
        "{transcript}"
    );

    // The fallback store mirrors entries when OpenCode is unreachable.
    app.transcripts
        .append(
            &session_id,
            &unicron_core::TranscriptEntry {
                speaker: "user".to_string(),
                content: "hello".to_string(),
                at: unicron_core::time::now(),
            },
        )
        .await
        .unwrap();
    let (status, transcript) = get(
        &app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    assert!(transcript["error"].is_null(), "{transcript}");
    assert_eq!(transcript["messages"][0]["text"], "hello");

    // Stop closes every open session and reports the count.
    let (status, stopped) = post(&app, &format!("/api/tickets/{id}/stop"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    assert_eq!(stopped["closed"], 1);
    let (status, stopped) = post(&app, &format!("/api/tickets/{id}/stop"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    assert_eq!(stopped["closed"], 0);
}

#[tokio::test]
async fn sse_stream_delivers_published_events() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    // Open the stream, then publish; the first matching frame is the event.
    let response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/events")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "text/event-stream");

    let mut body = response.into_body();
    app.services
        .fanout
        .publish(unicron_server::dto::BoardEvent::TicketCreated {
            ticket_id: "t-1".to_string(),
            status: "idea".to_string(),
        });
    app.services
        .fanout
        .publish(unicron_server::dto::BoardEvent::Refresh);

    // Both published events must arrive as JSON data frames.
    let mut frames = Vec::new();
    for _ in 0..2 {
        let chunk = body
            .frame()
            .await
            .expect("sse frame")
            .unwrap()
            .into_data()
            .expect("data frame");
        frames.push(String::from_utf8_lossy(&chunk).into_owned());
    }
    let joined = frames.join("\n");
    assert!(joined.contains("\"type\":\"ticket_created\""), "{joined}");
    assert!(joined.contains("t-1"), "{joined}");
    assert!(joined.contains("\"type\":\"refresh\""), "{joined}");
}

#[tokio::test]
async fn sse_stream_filters_by_ticket() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/events?ticket=t-2")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    let mut body = response.into_body();
    // Not wanted (t-1), then wanted (t-2).
    app.services
        .fanout
        .publish(unicron_server::dto::BoardEvent::TicketUpdated {
            ticket_id: "t-1".to_string(),
            status: "idea".to_string(),
        });
    app.services
        .fanout
        .publish(unicron_server::dto::BoardEvent::TicketUpdated {
            ticket_id: "t-2".to_string(),
            status: "ready".to_string(),
        });
    app.services
        .fanout
        .publish(unicron_server::dto::BoardEvent::SessionActivity {
            ticket_id: "t-1".to_string(),
            session_id: "s-1".to_string(),
            generating: true,
        });

    let chunk = body
        .frame()
        .await
        .expect("sse frame")
        .unwrap()
        .into_data()
        .expect("data frame");
    let frame = String::from_utf8_lossy(&chunk);
    assert!(
        frame.contains("t-2"),
        "expected only t-2 events, got {frame}"
    );
}

#[tokio::test]
async fn sse_refresh_reaches_session_filtered_subscribers() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/events?session=s-2")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let mut body = response.into_body();
    app.services
        .fanout
        .publish(unicron_server::dto::BoardEvent::TranscriptUpdated {
            ticket_id: "t-1".to_string(),
            session_id: "s-1".to_string(),
        });
    app.services
        .fanout
        .publish(unicron_server::dto::BoardEvent::Refresh);

    let chunk = body
        .frame()
        .await
        .expect("refresh frame")
        .unwrap()
        .into_data()
        .expect("data frame");
    let frame = String::from_utf8_lossy(&chunk);
    assert!(frame.contains("\"type\":\"refresh\""), "{frame}");
}

#[tokio::test]
async fn mirror_session_lifecycle_updates_the_shared_registry() {
    let registry = SessionRegistry::new();
    let handle = SessionHandle {
        session_id: "runner-session".to_string(),
        ticket_id: uuid::Uuid::now_v7(),
        role: ActorRole::Implementer,
        model: None,
        opened_at: chrono::Utc::now(),
    };
    registry.insert(handle.clone());
    let mirror = TranscriptMirror::new(
        OpenCodeClient::new("http://127.0.0.1:1").unwrap(),
        InMemorySessionStore::new(),
        InMemoryTranscriptStore::new(),
    )
    .with_observer(Arc::new(registry.clone()));

    mirror.watch(&handle).await.unwrap();
    assert_eq!(registry.list_for_ticket(&handle.ticket_id).len(), 1);
    assert_eq!(
        registry.ticket_of(&handle.session_id),
        Some(handle.ticket_id)
    );

    mirror.close_session(&handle.session_id).await.unwrap();
    assert!(registry.open_for_ticket(&handle.ticket_id).is_empty());
}
