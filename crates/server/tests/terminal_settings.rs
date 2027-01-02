//! Integration tests for the host-terminal settings API and its precedence
//! rules (change fix-factory-run-findings): default-enabled terminal, persisted
//! UI opt-out, and explicit `UNICRON_TERMINAL` environment override taking
//! precedence over the persisted state.

#![cfg(feature = "ssr")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures_util::future::BoxFuture;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use unicron_core::memory::{
    InMemoryEscalationStore, InMemoryFactoryStateStore, InMemorySessionGateway,
    InMemorySessionStore, InMemoryTicketRepository, InMemoryTranscriptStore,
};
use unicron_core::ports::FactoryStateStore;
use unicron_opencode_client::OpenCodeClient;
use unicron_server::bootstrap::{BootstrapError, BootstrapReport, ProjectBootstrapper};
use unicron_server::events::InMemoryFanout;
use unicron_server::serve::build_router;
use unicron_server::state::{AppServices, ProjectHandle, SessionRegistry};

#[derive(Default)]
struct TestBootstrap;

impl ProjectBootstrapper for TestBootstrap {
    fn ensure<'a>(
        &'a self,
        _project: &'a Path,
    ) -> BoxFuture<'a, Result<BootstrapReport, BootstrapError>> {
        Box::pin(async { Ok(BootstrapReport::default()) })
    }
}

struct TestApp {
    router: axum::Router,
    services: AppServices,
    factory_state: Arc<InMemoryFactoryStateStore>,
}

fn test_app(project: &Path, terminal_env_override: Option<bool>) -> TestApp {
    let factory_state = Arc::new(InMemoryFactoryStateStore::new());
    let services = AppServices {
        tickets: Arc::new(InMemoryTicketRepository::new()),
        human_actions: Default::default(),
        sessions: Arc::new(InMemorySessionGateway::new()),
        session_store: Arc::new(InMemorySessionStore::new()),
        transcripts: Arc::new(InMemoryTranscriptStore::new()),
        escalations: Arc::new(InMemoryEscalationStore::new()),
        factory_state: factory_state.clone(),
        fanout: InMemoryFanout::shared(64),
        client: Arc::new(
            OpenCodeClient::new("http://127.0.0.1:1").expect("client with unreachable endpoint"),
        ),
        registry: SessionRegistry::new(),
        project: ProjectHandle::new(Some(project.to_path_buf())),
        boot_binding: Some(project.to_path_buf()),
        binding_lock: Default::default(),
        projects_root: None,
        triggers: None,
        project_bootstrapper: Arc::new(TestBootstrap),
        bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
        prd_proof_verifier: Some(Arc::new(unicron_server::prd::StructuralPrdProofVerifier)),
        best_practices_library: None,
        active_ticket_limit: 3,
        terminal_env_override,
        terminal_allowed_hosts: Vec::new(),
        host_tools: Arc::new(unicron_server::hosttools::DirectHostToolBackend::new()),
    };
    let router = build_router(services.clone());
    TestApp {
        router,
        services,
        factory_state,
    }
}

fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    (dir, path)
}

async fn get(app: &TestApp, uri: &str) -> (StatusCode, Value) {
    let response = app
        .router
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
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

#[tokio::test]
async fn settings_default_to_terminal_enabled_without_opt_out_or_override() {
    let (_dir, project) = project();
    let app = test_app(&project, None);

    let (status, settings) = get(&app, "/api/settings").await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(
        settings,
        json!({
            "auto_approve_proposals": false,
            "terminal_enabled": true,
            "terminal_opt_out": false,
            "terminal_env_override": null
        })
    );

    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert_eq!(board["terminal_enabled"], true, "{board}");
    assert_eq!(board["terminal_opt_out"], false, "{board}");
    assert!(board["terminal_env_override"].is_null(), "{board}");

    // The effective state helper agrees with the API payload.
    assert!(app.services.effective_terminal_enabled().await.unwrap());
    assert!(!app.services.terminal_opt_out().await.unwrap());
}

#[tokio::test]
async fn post_terminal_opt_out_persists_and_disables_until_reverted() {
    let (_dir, project) = project();
    let app = test_app(&project, None);

    let (status, updated) = post(&app, "/api/settings", json!({"terminal_opt_out": true})).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(
        updated,
        json!({
            "auto_approve_proposals": false,
            "terminal_enabled": false,
            "terminal_opt_out": true,
            "terminal_env_override": null
        })
    );
    assert!(
        app.factory_state.get_terminal_opt_out().await.unwrap(),
        "opt-out is persisted in the factory state store"
    );

    let (status, settings) = get(&app, "/api/settings").await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["terminal_opt_out"], true, "{settings}");
    assert_eq!(settings["terminal_enabled"], false, "{settings}");

    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert_eq!(board["terminal_enabled"], false, "{board}");
    assert_eq!(board["terminal_opt_out"], true, "{board}");

    let response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/terminal")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8_lossy(&bytes);
    let lowered = body.to_ascii_lowercase();
    assert!(lowered.contains("disabled"), "{body}");
    assert!(body.contains("UNICRON_TERMINAL"), "{body}");
    assert!(
        lowered.contains("persisted") && lowered.contains("environment"),
        "{body}"
    );

    // Reverting the persisted opt-out re-enables immediately; the endpoint no
    // longer returns the disabled 404.
    let (status, updated) = post(&app, "/api/settings", json!({"terminal_opt_out": false})).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["terminal_opt_out"], false, "{updated}");
    assert_eq!(updated["terminal_enabled"], true, "{updated}");
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert_eq!(board["terminal_enabled"], true, "{board}");
    let (status, _) = get(&app, "/api/terminal").await;
    assert_ne!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn env_false_forces_terminal_off_even_when_persisted_state_says_enabled() {
    let (_dir, project) = project();
    let app = test_app(&project, Some(false));

    let (status, settings) = get(&app, "/api/settings").await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["terminal_enabled"], false, "{settings}");
    assert_eq!(settings["terminal_opt_out"], false, "{settings}");
    assert_eq!(settings["terminal_env_override"], false, "{settings}");

    // Persisted opt-out false (the default) cannot enable it under env false.
    let (status, updated) = post(&app, "/api/settings", json!({"terminal_opt_out": false})).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["terminal_opt_out"], false, "{updated}");
    assert_eq!(updated["terminal_enabled"], false, "{updated}");
    assert_eq!(updated["terminal_env_override"], false, "{updated}");

    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert_eq!(board["terminal_enabled"], false, "{board}");
    assert_eq!(board["terminal_env_override"], false, "{board}");

    let response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/terminal")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn env_true_forces_terminal_on_even_when_persisted_opt_out_is_true() {
    let (_dir, project) = project();
    let app = test_app(&project, Some(true));

    let (status, updated) = post(&app, "/api/settings", json!({"terminal_opt_out": true})).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["terminal_opt_out"], true, "{updated}");
    assert_eq!(updated["terminal_enabled"], true, "{updated}");
    assert_eq!(updated["terminal_env_override"], true, "{updated}");
    assert!(app.factory_state.get_terminal_opt_out().await.unwrap());

    let (status, settings) = get(&app, "/api/settings").await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["terminal_opt_out"], true, "{settings}");
    assert_eq!(settings["terminal_enabled"], true, "{settings}");
    assert_eq!(settings["terminal_env_override"], true, "{settings}");

    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert_eq!(board["terminal_enabled"], true, "{board}");
    assert_eq!(board["terminal_opt_out"], true, "{board}");

    let (status, _) = get(&app, "/api/terminal").await;
    assert_ne!(status, StatusCode::NOT_FOUND);
}

#[test]
fn malformed_terminal_env_refuses_config_load() {
    let (dir, _project) = project();
    let env = unicron_config::StaticEnv(&[(unicron_config::ENV_TERMINAL, "maybe")]);
    let error = unicron_config::Config::fallback_with(dir.path(), &env)
        .expect_err("malformed UNICRON_TERMINAL must refuse startup");
    let message = error.to_string();
    assert!(message.contains("UNICRON_TERMINAL"), "{message}");
    assert!(message.contains("maybe"), "{message}");
}
