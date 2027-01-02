//! Integration tests for PRD discovery: multipart uploads, extraction and
//! atomic idea drafting, the proof gate, proof-gated promotion into `idea`
//! tickets with guided intake and reserved change ids, stored manifests,
//! retrieval, and bounded/unsafe refusals.

#![cfg(feature = "ssr")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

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
use unicron_core::{ActorRole, PrdDiscoveryManifest, Status, WorkTrigger, sha256_bytes};
use unicron_opencode_client::OpenCodeClient;
use unicron_server::bootstrap::{BootstrapError, BootstrapReport, ProjectBootstrapper};
use unicron_server::dto::{ConsumerMetrics, QueueMetrics};
use unicron_server::prd::{PrdProofVerifier, StructuralPrdProofVerifier};
use unicron_server::state::{AppServices, ProjectHandle, SessionRegistry, TriggerSink};
use unicron_server::{events::InMemoryFanout, serve::build_router};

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

#[derive(Default)]
struct RecordingSink(Mutex<Vec<WorkTrigger>>);

impl TriggerSink for RecordingSink {
    fn publish_trigger(&self, trigger: WorkTrigger) {
        self.0.lock().unwrap().push(trigger);
    }
}

/// Wraps the in-memory ticket store to count full-list loads separately from
/// the lightweight project-scoped rank/link/active-window reads.
struct CountingBoardTickets {
    inner: InMemoryTicketRepository,
    list_calls: Arc<AtomicUsize>,
    max_rank_calls: Arc<AtomicUsize>,
    linked_ids_calls: Arc<AtomicUsize>,
    active_window_calls: Arc<AtomicUsize>,
}

impl CountingBoardTickets {
    fn new(
        list_calls: Arc<AtomicUsize>,
        max_rank_calls: Arc<AtomicUsize>,
        linked_ids_calls: Arc<AtomicUsize>,
        active_window_calls: Arc<AtomicUsize>,
    ) -> Self {
        Self {
            inner: InMemoryTicketRepository::new(),
            list_calls,
            max_rank_calls,
            linked_ids_calls,
            active_window_calls,
        }
    }
}

impl unicron_server::state::BoardTickets for CountingBoardTickets {
    fn save<'a>(
        &'a self,
        ticket: &'a mut unicron_core::Ticket,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>> {
        Box::pin(unicron_core::TicketRepository::save(&self.inner, ticket))
    }

    fn get(
        &self,
        id: unicron_core::TicketId,
    ) -> BoxFuture<'_, Result<Option<unicron_core::Ticket>, unicron_core::StorageError>> {
        Box::pin(unicron_core::TicketRepository::get(&self.inner, id))
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<unicron_core::Ticket>, unicron_core::StorageError>> {
        self.list_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(unicron_core::TicketRepository::list(&self.inner))
    }

    fn max_work_order_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
    ) -> BoxFuture<'a, Result<u64, unicron_core::StorageError>> {
        self.max_rank_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(unicron_core::TicketRepository::max_work_order_in_project(
            &self.inner,
            project,
            include_unstamped,
        ))
    }

    fn linked_change_ids_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
    ) -> BoxFuture<'a, Result<Vec<String>, unicron_core::StorageError>> {
        self.linked_ids_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(
            unicron_core::TicketRepository::linked_change_ids_in_project(
                &self.inner,
                project,
                include_unstamped,
            ),
        )
    }

    fn active_unfinished_ticket_ids_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<unicron_core::TicketId>, unicron_core::StorageError>> {
        self.active_window_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(
            unicron_core::TicketRepository::active_unfinished_ticket_ids_in_project(
                &self.inner,
                project,
                include_unstamped,
                limit,
            ),
        )
    }
}

struct TestApp {
    router: axum::Router,
    services: AppServices,
    triggers: Arc<RecordingSink>,
}

fn test_app(project: &Path) -> TestApp {
    test_app_with_verifier(
        Some(project.to_path_buf()),
        Some(Arc::new(StructuralPrdProofVerifier)),
    )
}

fn test_app_with_verifier(
    project: Option<PathBuf>,
    verifier: Option<Arc<dyn PrdProofVerifier>>,
) -> TestApp {
    let handle = ProjectHandle::new(project.clone());
    test_app_with_handle(project, handle, verifier)
}

fn test_app_with_handle(
    project: Option<PathBuf>,
    handle: ProjectHandle,
    verifier: Option<Arc<dyn PrdProofVerifier>>,
) -> TestApp {
    test_app_with_bootstrapper(project, handle, verifier, Arc::new(TestBootstrap))
}

fn test_app_with_bootstrapper(
    project: Option<PathBuf>,
    handle: ProjectHandle,
    verifier: Option<Arc<dyn PrdProofVerifier>>,
    project_bootstrapper: Arc<dyn ProjectBootstrapper>,
) -> TestApp {
    let triggers = Arc::new(RecordingSink::default());
    let services = AppServices {
        tickets: Arc::new(InMemoryTicketRepository::new()),
        human_actions: Default::default(),
        sessions: Arc::new(InMemorySessionGateway::new()),
        session_store: Arc::new(InMemorySessionStore::new()),
        transcripts: Arc::new(InMemoryTranscriptStore::new()),
        escalations: Arc::new(InMemoryEscalationStore::new()),
        factory_state: Arc::new(InMemoryFactoryStateStore::new()),
        fanout: InMemoryFanout::shared(64),
        client: Arc::new(
            OpenCodeClient::new("http://127.0.0.1:1").expect("client with unreachable endpoint"),
        ),
        registry: SessionRegistry::new(),
        project: handle,
        boot_binding: project,
        binding_lock: Default::default(),
        projects_root: None,
        triggers: Some(triggers.clone()),
        project_bootstrapper,
        bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
        prd_proof_verifier: verifier,
        best_practices_library: None,
        active_ticket_limit: 3,
        terminal_env_override: Some(false),
        terminal_allowed_hosts: Vec::new(),
        host_tools: Arc::new(unicron_server::hosttools::DirectHostToolBackend::new()),
    };
    let router = build_router(services.clone());
    TestApp {
        router,
        services,
        triggers,
    }
}

fn multipart(files: &[(&str, &str, &[u8])]) -> (String, Vec<u8>) {
    let boundary = "----unicronprdtestboundary";
    let mut body = Vec::new();
    for (field_name, filename, bytes) in files {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!(
                "Content-Disposition: form-data; name=\"{field_name}\"; filename=\"{filename}\"\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(b"Content-Type: application/octet-stream\r\n\r\n");
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

async fn post_multipart(app: &TestApp, files: &[(&str, &str, &[u8])]) -> (StatusCode, Value) {
    let (content_type, body) = multipart(files);
    post_raw_multipart(app, &content_type, body).await
}

async fn post_raw_multipart(
    app: &TestApp,
    content_type: &str,
    body: Vec<u8>,
) -> (StatusCode, Value) {
    let response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/prd/discovery")
                .header("content-type", content_type)
                .body(Body::from(body))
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

async fn post_json(app: &TestApp, uri: &str, body: Value) -> (StatusCode, Value) {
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

async fn delete(app: &TestApp, uri: &str) -> (StatusCode, Value) {
    let response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(uri)
                .body(Body::empty())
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

async fn delete_idea(app: &TestApp, discovery_id: &str, idea_id: &str) -> (StatusCode, Value) {
    delete(
        app,
        &format!("/api/prd/discovery/{discovery_id}/ideas/{idea_id}"),
    )
    .await
}

fn ids(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

fn record_idea_ids(record: &Value) -> Vec<String> {
    record["ideas"]
        .as_array()
        .unwrap()
        .iter()
        .map(|idea| idea["id"].as_str().unwrap().to_string())
        .collect()
}

async fn promote(app: &TestApp, discovery_id: &str, idea_ids: Vec<String>) -> (StatusCode, Value) {
    post_json(
        app,
        &format!("/api/prd/discovery/{discovery_id}/promote"),
        json!({ "idea_ids": idea_ids }),
    )
    .await
}

fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    (dir, path)
}

fn read_manifest(project: &Path, discovery_id: &str) -> PrdDiscoveryManifest {
    let path = project
        .join("openspec/prd-discovery")
        .join(discovery_id)
        .join("manifest.json");
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

#[tokio::test]
async fn verified_discovery_previews_then_promotes_idea_tickets_and_persists_manifest() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md =
        b"# PRD\n\nThe system SHALL accept Markdown uploads.\n\n- Users MUST see a proof result.\n";
    let xml = b"<prd><requirement>The system SHALL accept XML documents.</requirement></prd>";

    let (status, preview) = post_multipart(
        &app,
        &[
            ("files", "prd.md", md.as_slice()),
            ("files", "prd.xml", xml.as_slice()),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    assert_eq!(preview["proof"]["verified"], true);
    assert_eq!(preview["document_intents"].as_array().unwrap().len(), 3);
    assert_eq!(preview["ideas"].as_array().unwrap().len(), 3);
    assert!(
        preview["created_tickets"].as_array().unwrap().is_empty(),
        "{preview}"
    );
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    assert_eq!(preview["sources"].as_array().unwrap().len(), 2);
    assert_eq!(preview["sources"][0]["sha256"], sha256_bytes(md));
    assert_eq!(preview["sources"][1]["sha256"], sha256_bytes(xml));
    assert_eq!(preview["sources"][0]["format"], "markdown");
    assert_eq!(preview["sources"][1]["format"], "xml");
    let guidelines: Vec<&str> = preview["guideline_documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    assert!(guidelines.contains(&"vol-16-requirements-to-epics"));
    assert!(guidelines.contains(&"vol-17-story-mapping"));
    let theorems: Vec<&str> = preview["proof"]["theorems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    assert!(theorems.contains(&"coverage_complete"));
    assert!(theorems.contains(&"all_idea_intents_match_documents"));

    // Preview stores the manifest and raw bytes under the project discovery
    // directory with a verified proof, but creates no tickets or triggers.
    let manifest = read_manifest(&project, &discovery_id);
    assert!(manifest.proof.as_ref().unwrap().verified);
    assert!(manifest.created_tickets.is_empty());
    let dir = project.join("openspec/prd-discovery").join(&discovery_id);
    assert_eq!(
        std::fs::read(dir.join(&manifest.sources[0].stored_path)).unwrap(),
        md
    );
    assert_eq!(
        std::fs::read(dir.join(&manifest.sources[1].stored_path)).unwrap(),
        xml
    );
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());

    // Stored preview retrieval returns the preview record.
    let (status, fetched) = get(&app, &format!("/api/prd/discovery/{discovery_id}")).await;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched, preview);

    // Explicit promotion of all idea candidates creates their idea tickets.
    let promote_ids = record_idea_ids(&preview);
    let (status, promoted) = promote(&app, &discovery_id, promote_ids).await;
    assert_eq!(status, StatusCode::OK, "{promoted}");
    assert_eq!(promoted["discovery_id"], preview["discovery_id"]);
    assert_eq!(promoted["proof"], preview["proof"]);
    assert_eq!(promoted["created_tickets"].as_array().unwrap().len(), 3);
    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 3);

    // Promoted tickets are `idea` tickets carrying intake and reserved change ids.
    let tickets = app.services.tickets.list().await.unwrap();
    assert_eq!(tickets.len(), 3);
    for ticket in &tickets {
        assert_eq!(ticket.status, Status::Idea);
        let intake = ticket.intake.as_ref().expect("promoted ticket intake");
        assert!(intake.goal.as_deref().is_some_and(|goal| !goal.is_empty()));
        assert!(!intake.constraints.is_empty(), "covered source references");
        assert!(!intake.acceptance.is_empty(), "acceptance criteria");
        let link = ticket.openspec.as_ref().expect("reserved change link");
        assert!(link.proposal.is_none());
        let change_dir = project.join("openspec/changes").join(&link.change_id);
        assert!(change_dir.is_dir(), "reserved change directory exists");
    }
    // Default active window of three: all three promoted tickets are inside
    // the window and receive planner triggers in promoted work order.
    assert_eq!(app.triggers.0.lock().unwrap().len(), 3);
    let created_ids: Vec<&str> = promoted["created_tickets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|ticket| ticket["id"].as_str().unwrap())
        .collect();
    let trigger_ids: Vec<String> = app
        .triggers
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|trigger| trigger.ticket_id.to_string())
        .collect();
    assert_eq!(trigger_ids, created_ids);
    for trigger in app.triggers.0.lock().unwrap().iter() {
        assert_eq!(trigger.status, Status::Idea);
        assert_eq!(trigger.role, Some(ActorRole::Planner));
    }

    // Detail after promotion shows the created tickets and matches the record.
    let (status, fetched) = get(&app, &format!("/api/prd/discovery/{discovery_id}")).await;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched, promoted);

    // Unknown discovery ids are 404; unsafe ids are refused as invalid input.
    let (status, error) = get(&app, "/api/prd/discovery/prd-missing").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
    assert_eq!(error["code"], "not_found");
    for bad in ["..", "prd..escape", ".hidden"] {
        let (status, error) = get(&app, &format!("/api/prd/discovery/{bad}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {error}");
        assert_eq!(error["code"], "invalid_input");
    }
}

#[tokio::test]
async fn verified_discovery_promotes_summarized_titles_in_implementation_order() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"# PRD\n\n\
- The QA suite MUST verify every requirement with deterministic tests.\n\
- The dashboard SHALL render a presentation layout.\n\
- The audio engine MUST play original cues with authentic pitch.\n\
- The system SHALL configure foundation build settings.\n\
- The core simulation SHALL model gameplay state and collision rules.\n\
- The local network interface MUST buffer four-way directional turns.\n\
- The documentation MUST include a glossary and appendix.\n\
| INP-01 | The input API MUST accept four-way directional events. | MUST |\n";

    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    assert_eq!(preview["proof"]["verified"], true);
    assert!(preview["created_tickets"].as_array().unwrap().is_empty());
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());

    let expected_titles = [
        "Configure foundation build settings",
        "Model gameplay state and collision rules",
        "Buffer four-way directional turns",
        "Accept four-way directional events",
        "Render a presentation layout",
        "Play original cues with authentic pitch",
        "Verify every requirement with deterministic tests",
        "Include a glossary and appendix",
    ];
    let ideas = preview["ideas"].as_array().unwrap();
    assert_eq!(ideas.len(), expected_titles.len(), "{preview}");
    let titles: Vec<&str> = ideas
        .iter()
        .map(|idea| idea["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, expected_titles);
    for (index, idea) in ideas.iter().enumerate() {
        assert_eq!(idea["id"], format!("idea-{}", index + 1), "{preview}");
    }

    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    let (status, record) = promote(&app, &discovery_id, record_idea_ids(&preview)).await;
    assert_eq!(status, StatusCode::OK, "{record}");
    // Promoted tickets are created in the same implementation order, with the
    // summarized titles (never raw table pipes, ids, or normative boilerplate).
    let created = record["created_tickets"].as_array().unwrap();
    assert_eq!(created.len(), expected_titles.len(), "{record}");
    let created_titles: Vec<&str> = created
        .iter()
        .map(|ticket| ticket["title"].as_str().unwrap())
        .collect();
    assert_eq!(created_titles, expected_titles);
    let manifest = read_manifest(&project, &discovery_id);
    let manifest_titles: Vec<&str> = manifest
        .created_tickets
        .iter()
        .map(|ticket| ticket.title.as_str())
        .collect();
    assert_eq!(manifest_titles, expected_titles);
    assert_eq!(
        manifest
            .ideas
            .iter()
            .map(|idea| idea.title.as_str())
            .collect::<Vec<_>>(),
        expected_titles
    );

    let trigger_ids: Vec<unicron_core::TicketId> = app
        .triggers
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|trigger| trigger.ticket_id)
        .collect();
    let created_ids: Vec<&str> = created
        .iter()
        .map(|ticket| ticket["id"].as_str().unwrap())
        .collect();
    let trigger_ids: Vec<String> = trigger_ids.iter().map(ToString::to_string).collect();
    // The default active window dispatches the first three promoted tickets
    // in work order; later tickets wait without triggers.
    assert_eq!(
        trigger_ids,
        created_ids[..3]
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn refused_proof_creates_no_tickets_and_returns_gate_refusal() {
    let (_dir, project) = project();
    let app = test_app_with_verifier(Some(project.clone()), None);
    let md = b"The system SHALL accept Markdown uploads.";
    let (status, error) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "gate_refused");
    assert_eq!(error["gate"], "prd_discovery");
    assert!(
        error["unmet_criteria"]
            .as_array()
            .unwrap()
            .iter()
            .any(|criterion| criterion
                .as_str()
                .unwrap_or_default()
                .contains("verifier is unavailable")),
        "gate refusal names the unavailable verifier: {error}"
    );

    let tickets = app.services.tickets.list().await.unwrap();
    assert!(tickets.is_empty(), "refused proof creates no tickets");
    assert!(app.triggers.0.lock().unwrap().is_empty());

    // The refused discovery still persists its manifest with the failed proof.
    let root = project.join("openspec/prd-discovery");
    let entries: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap())
        .collect();
    assert_eq!(entries.len(), 1);
    let manifest_path = entries[0].path().join("manifest.json");
    let manifest: PrdDiscoveryManifest =
        serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
    assert!(!manifest.proof.as_ref().unwrap().verified);
    assert!(manifest.created_tickets.is_empty());

    // Promoting the stored refused discovery is gate-refused and creates no
    // tickets or triggers.
    let refused_id = entries[0].file_name().to_string_lossy().into_owned();
    let (status, error) = promote(&app, &refused_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "gate_refused");
    assert_eq!(error["gate"], "prd_discovery");
    assert!(
        error["unmet_criteria"]
            .as_array()
            .unwrap()
            .iter()
            .any(|criterion| criterion
                .as_str()
                .unwrap_or_default()
                .contains("verifier is unavailable")),
        "gate refusal names the unavailable verifier: {error}"
    );
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());
}

struct RefusingVerifier;

impl PrdProofVerifier for RefusingVerifier {
    fn verify(
        &self,
        _project_root: &Path,
        discovery_id: &str,
    ) -> unicron_core::PrdDiscoveryProofResult {
        unicron_core::PrdDiscoveryProofResult::failed(
            discovery_id,
            "PRD discovery coverage proof failed: document intent `src-01-i1` is not covered by any idea",
        )
    }
}

#[tokio::test]
async fn refused_coverage_proof_names_unmet_criteria_and_creates_no_tickets() {
    let (_dir, project) = project();
    let app = test_app_with_verifier(Some(project.clone()), Some(Arc::new(RefusingVerifier)));
    let md = b"The system SHALL accept Markdown uploads.";
    let (status, error) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "gate_refused");
    assert_eq!(error["gate"], "prd_discovery");
    let unmet = error["unmet_criteria"].as_array().unwrap();
    assert!(
        unmet
            .iter()
            .any(|criterion| criterion.as_str().unwrap_or_default().contains("src-01-i1"))
    );
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());

    let root = project.join("openspec/prd-discovery");
    let refused_id = std::fs::read_dir(&root)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .to_string_lossy()
        .into_owned();
    let (status, error) = promote(&app, &refused_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "gate_refused");
    assert_eq!(error["gate"], "prd_discovery");
    assert!(app.services.tickets.list().await.unwrap().is_empty());
}

#[tokio::test]
async fn unsupported_corrupt_empty_and_oversize_uploads_refuse_without_artifacts() {
    let (_dir, project) = project();
    let app = test_app(&project);

    let (status, error) = post_multipart(&app, &[("files", "malware.exe", b"MZ".as_slice())]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["code"], "invalid_input");
    let message = error["message"].as_str().unwrap_or_default();
    assert!(message.contains("unsupported PRD document"), "{message}");
    assert!(message.contains("Markdown"), "{message}");
    assert!(message.contains("XML"), "{message}");

    let (status, error) =
        post_multipart(&app, &[("files", "bad.pdf", b"not a pdf".as_slice())]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["code"], "invalid_input");
    assert!(
        error["message"]
            .as_str()
            .unwrap_or_default()
            .contains("could not extract PRD document"),
        "{error}"
    );

    let (status, error) = post_multipart(&app, &[("files", "empty.md", b"".as_slice())]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["code"], "invalid_input");
    assert!(
        error["message"]
            .as_str()
            .unwrap_or_default()
            .contains("empty"),
        "{error}"
    );

    let oversize = vec![b'a'; unicron_core::prd_discovery::MAX_PRD_FILE_BYTES + 1];
    let (status, error) = post_multipart(&app, &[("files", "huge.md", oversize.as_slice())]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["code"], "invalid_input");
    assert!(
        error["message"]
            .as_str()
            .unwrap_or_default()
            .contains("too large"),
        "{error}"
    );

    // No manifest directory or ticket was created by any refused upload.
    assert!(!project.join("openspec/prd-discovery").exists());
    assert!(app.services.tickets.list().await.unwrap().is_empty());
}

#[tokio::test]
async fn non_tangible_only_upload_refuses_with_named_reason_and_no_artifacts() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"# Concept\n\n\
| Field | Value |\n\
| --- | --- |\n\
| Owner | Scope |\n\n\
- This document describes the game concept.\n\
- Pac-Man is a classic maze-chase game.\n\
- The game MUST be fun.\n\
- Players SHOULD feel immersed and nostalgic.\n";

    let (status, error) = post_multipart(&app, &[("files", "concept.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["code"], "invalid_input");
    assert!(
        error["message"]
            .as_str()
            .unwrap_or_default()
            .contains("no tangible-outcome requirement intents"),
        "{error}"
    );
    assert!(!project.join("openspec/prd-discovery").exists());
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn prd_discovery_requires_a_bound_project() {
    let app = test_app_with_verifier(None, Some(Arc::new(StructuralPrdProofVerifier)));
    let (status, error) = post_multipart(
        &app,
        &[("files", "prd.md", b"The system SHALL work.".as_slice())],
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "no_project");
    assert!(
        error["message"]
            .as_str()
            .unwrap_or_default()
            .contains("no factory project bound"),
        "{error}"
    );
    let (status, error) = get(&app, "/api/prd/discovery/prd-1").await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "no_project");
    let (status, error) = promote(&app, "prd-1", ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "no_project");
}

#[tokio::test]
async fn duplicate_requirement_statements_share_one_atomic_idea_and_ticket() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md_a = b"The system SHALL accept Markdown uploads.";
    let md_b = b"The system SHALL accept Markdown uploads.";
    let (status, preview) = post_multipart(
        &app,
        &[
            ("files", "a.md", md_a.as_slice()),
            ("files", "b.md", md_b.as_slice()),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    assert_eq!(preview["document_intents"].as_array().unwrap().len(), 2);
    let ideas = preview["ideas"].as_array().unwrap();
    assert_eq!(ideas.len(), 1);
    assert_eq!(ideas[0]["covers"].as_array().unwrap().len(), 2);
    assert!(preview["created_tickets"].as_array().unwrap().is_empty());
    assert!(app.services.tickets.list().await.unwrap().is_empty());

    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    let (status, record) = promote(&app, &discovery_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert_eq!(record["created_tickets"].as_array().unwrap().len(), 1);
    let tickets = app.services.tickets.list().await.unwrap();
    assert_eq!(tickets.len(), 1);
    let intake = tickets[0].intake.as_ref().unwrap();
    assert_eq!(intake.constraints.len(), 2);
    assert_eq!(app.triggers.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn non_file_multipart_parts_are_rejected_without_artifacts() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let boundary = "----unicronprdtestboundary";
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(b"Content-Disposition: form-data; name=\"ignored\"\r\n\r\n");
    body.extend_from_slice(b"some non-file content\r\n");
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"files\"; filename=\"prd.md\"\r\n",
    );
    body.extend_from_slice(b"Content-Type: application/octet-stream\r\n\r\n");
    body.extend_from_slice(b"The system SHALL be uploaded.");
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let (status, error) = post_raw_multipart(
        &app,
        &format!("multipart/form-data; boundary={boundary}"),
        body,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["code"], "invalid_input");
    assert!(
        error["message"]
            .as_str()
            .unwrap_or_default()
            .contains("no filename"),
        "{error}"
    );
    assert!(!project.join("openspec/prd-discovery").exists());
    assert!(app.services.tickets.list().await.unwrap().is_empty());
}

struct CountingPrdProofVerifier {
    calls: Arc<AtomicUsize>,
}

impl PrdProofVerifier for CountingPrdProofVerifier {
    fn verify(
        &self,
        project_root: &Path,
        discovery_id: &str,
    ) -> unicron_core::PrdDiscoveryProofResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        unicron_core::verify_prd_discovery_structure(project_root, discovery_id)
    }
}

struct RebindingVerifier {
    handle: ProjectHandle,
    rebound: PathBuf,
    rebind: AtomicBool,
}

impl PrdProofVerifier for RebindingVerifier {
    fn verify(
        &self,
        project_root: &Path,
        discovery_id: &str,
    ) -> unicron_core::PrdDiscoveryProofResult {
        let result = unicron_core::verify_prd_discovery_structure(project_root, discovery_id);
        if self.rebind.load(Ordering::SeqCst) {
            self.handle.set(Some(self.rebound.clone()));
        }
        result
    }
}

#[tokio::test]
async fn promoted_tickets_and_changes_stay_in_the_verified_project_binding() {
    let (_dir_a, project_a) = project();
    let (_dir_b, project_b) = project();
    let handle = ProjectHandle::new(Some(project_a.clone()));
    let verifier = Arc::new(RebindingVerifier {
        handle: handle.clone(),
        rebound: project_b.clone(),
        rebind: AtomicBool::new(true),
    });
    let app = test_app_with_handle(
        Some(project_a.clone()),
        handle.clone(),
        Some(verifier.clone()),
    );
    let md = b"The system SHALL stay in the verified project.";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    assert_eq!(app.services.project.get(), Some(project_b.clone()));
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());

    // The preview manifest lives in the project that verified it; promoting
    // while bound to another project does not find it or create anything.
    let (status, error) = promote(&app, &discovery_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
    assert_eq!(error["code"], "not_found");
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(!project_b.join("openspec/changes").exists());

    // Promoting after rebinding back to the verified project creates the
    // ticket and reserved change under that project only.
    verifier.rebind.store(false, Ordering::SeqCst);
    handle.set(Some(project_a.clone()));
    let (status, record) = promote(&app, &discovery_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert_eq!(record["created_tickets"].as_array().unwrap().len(), 1);
    let tickets = app.services.tickets.list().await.unwrap();
    assert_eq!(tickets.len(), 1);
    assert_eq!(tickets[0].project.as_deref(), project_a.to_str());
    let change_id = tickets[0]
        .openspec
        .as_ref()
        .expect("reserved change link")
        .change_id
        .clone();
    assert!(
        project_a.join("openspec/changes").join(&change_id).is_dir(),
        "reserved change lives in the verified project"
    );
    assert!(!project_b.join("openspec/changes").exists());
}

#[tokio::test]
async fn promoting_a_subset_creates_only_selected_tickets_and_leaves_others_unpromoted() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"# PRD\n\n\
- The system SHALL implement the core movement rules in source code.\n\
- The QA suite MUST verify every requirement with deterministic tests.\n\
- The dashboard SHALL render a responsive layout.\n";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    let ideas = preview["ideas"].as_array().unwrap();
    assert_eq!(ideas.len(), 3);
    let selected_id = ideas[0]["id"].as_str().unwrap().to_string();
    let selected_title = ideas[0]["title"].as_str().unwrap().to_string();

    let (status, record) = promote(&app, &discovery_id, vec![selected_id.clone()]).await;
    assert_eq!(status, StatusCode::OK, "{record}");
    let created = record["created_tickets"].as_array().unwrap();
    assert_eq!(created.len(), 1, "{record}");
    assert_eq!(created[0]["idea_id"], selected_id);
    assert_eq!(created[0]["title"], selected_title);
    let tickets = app.services.tickets.list().await.unwrap();
    assert_eq!(tickets.len(), 1);
    assert_eq!(tickets[0].title, selected_title);
    assert_eq!(app.triggers.0.lock().unwrap().len(), 1);

    // Unselected ideas remain unpromoted in the record and manifest.
    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 1);
    assert_eq!(manifest.created_tickets[0].idea_id, selected_id);

    // Detail shows only the promoted ticket.
    let (status, detail) = get(&app, &format!("/api/prd/discovery/{discovery_id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["created_tickets"].as_array().unwrap().len(), 1);

    // Promoting the remaining ideas adds the rest without duplicating the first.
    let remaining: Vec<String> = record_idea_ids(&preview)
        .into_iter()
        .filter(|idea_id| idea_id != &selected_id)
        .collect();
    let (status, record) = promote(&app, &discovery_id, remaining).await;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert_eq!(record["created_tickets"].as_array().unwrap().len(), 3);
    assert_eq!(app.services.tickets.list().await.unwrap().len(), 3);
    // With the default active window of three, all three promoted tickets
    // receive one planner trigger each across the two promotion requests.
    assert_eq!(app.triggers.0.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn promote_rejects_empty_missing_and_unknown_selections() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"The system SHALL accept Markdown uploads.";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();

    for body in [
        json!({ "idea_ids": [] }),
        json!({ "idea_ids": ["", "   "] }),
        json!({}),
    ] {
        let (status, error) = post_json(
            &app,
            &format!("/api/prd/discovery/{discovery_id}/promote"),
            body,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
        assert_eq!(error["code"], "invalid_input", "{error}");
        assert!(
            error["message"]
                .as_str()
                .unwrap_or_default()
                .to_lowercase()
                .contains("select"),
            "{error}"
        );
    }

    let (status, error) = promote(
        &app,
        &discovery_id,
        ids(&["idea-1", "idea-404", "idea-999"]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["code"], "invalid_input", "{error}");
    let message = error["message"].as_str().unwrap_or_default();
    assert!(message.contains("idea-404"), "{message}");
    assert!(message.contains("idea-999"), "{message}");
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn promote_requires_a_verified_stored_proof() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"The system SHALL accept Markdown uploads.";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();

    // Strip the stored proof: promote must refuse with the gate refusal and
    // create no tickets.
    let manifest_path = project
        .join("openspec/prd-discovery")
        .join(&discovery_id)
        .join("manifest.json");
    let mut manifest: PrdDiscoveryManifest =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    manifest.proof = None;
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let (status, error) = promote(&app, &discovery_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "gate_refused");
    assert_eq!(error["gate"], "prd_discovery");
    assert!(
        error["unmet_criteria"]
            .as_array()
            .unwrap()
            .iter()
            .any(|criterion| {
                criterion
                    .as_str()
                    .unwrap_or_default()
                    .contains("not been verified")
            }),
        "{error}"
    );
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn promote_fails_closed_when_no_proof_verifier_is_configured() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"The system SHALL accept Markdown uploads.";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();

    // A server with no verifier configured must fail closed rather than
    // degrading to structural-only verification during promotion.
    let verifierless_app = test_app_with_verifier(Some(project.clone()), None);
    let (status, error) = promote(&verifierless_app, &discovery_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "gate_refused", "{error}");
    assert_eq!(error["gate"], "prd_discovery");
    let unmet = error["unmet_criteria"].as_array().unwrap();
    assert!(
        unmet.iter().any(|criterion| {
            let criterion = criterion.as_str().unwrap_or_default();
            criterion.contains("no PRD proof verifier configured")
                || criterion.contains("Lean verification is required")
        }),
        "gate refusal names the missing Lean verifier: {error}"
    );
    assert!(
        verifierless_app
            .services
            .tickets
            .list()
            .await
            .unwrap()
            .is_empty()
    );
    assert!(verifierless_app.triggers.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn promote_validates_selection_before_invoking_verifier() {
    let (_dir, project) = project();
    let calls = Arc::new(AtomicUsize::new(0));
    let verifier: Arc<dyn PrdProofVerifier> = Arc::new(CountingPrdProofVerifier {
        calls: calls.clone(),
    });
    let app = test_app_with_verifier(Some(project.clone()), Some(verifier));
    let md = b"The system SHALL accept Markdown uploads.";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    assert!(
        calls.load(Ordering::SeqCst) >= 1,
        "upload verification invoked the configured verifier"
    );
    calls.store(0, Ordering::SeqCst);

    let over_limit: Vec<String> = (1..=unicron_core::MAX_PRD_PROMOTE_IDEAS + 1)
        .map(|index| format!("idea-{index}"))
        .collect();
    for body in [
        json!({ "idea_ids": [] }),
        json!({ "idea_ids": ["", "   "] }),
        json!({ "idea_ids": ["idea-404"] }),
        json!({ "idea_ids": over_limit }),
    ] {
        let (status, error) = post_json(
            &app,
            &format!("/api/prd/discovery/{discovery_id}/promote"),
            body,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
        assert_eq!(error["code"], "invalid_input", "{error}");
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "invalid selections must be rejected before invoking the verifier"
    );
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn idempotent_re_promote_creates_no_duplicate_tickets_or_triggers() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"The system SHALL accept Markdown uploads.";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();

    let (status, first) = promote(&app, &discovery_id, ids(&["idea-1", "idea-1"])).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let first_tickets = first["created_tickets"].as_array().unwrap().clone();
    assert_eq!(first_tickets.len(), 1);
    assert_eq!(app.services.tickets.list().await.unwrap().len(), 1);
    assert_eq!(app.triggers.0.lock().unwrap().len(), 1);

    let (status, second) = promote(&app, &discovery_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(
        second["created_tickets"].as_array().unwrap(),
        &first_tickets
    );
    assert_eq!(app.services.tickets.list().await.unwrap().len(), 1);
    assert_eq!(app.triggers.0.lock().unwrap().len(), 1);
    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 1);
}

#[tokio::test]
async fn concurrent_promotions_serialize_without_duplicates_and_record_all_promotions() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"# PRD\n\n\
- The system SHALL accept Markdown uploads.\n\
- The system MUST render a proof result.\n\
- Users MUST see deterministic test coverage.\n";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    assert_eq!(preview["ideas"].as_array().unwrap().len(), 3, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();

    // Concurrent promotion of the same candidate yields one ticket/trigger.
    let (first, second) = tokio::join!(
        promote(&app, &discovery_id, ids(&["idea-1"])),
        promote(&app, &discovery_id, ids(&["idea-1"])),
    );
    assert_eq!(first.0, StatusCode::OK, "{}", first.1);
    assert_eq!(second.0, StatusCode::OK, "{}", second.1);
    assert_eq!(first.1["created_tickets"].as_array().unwrap().len(), 1);
    assert_eq!(
        first.1["created_tickets"].as_array().unwrap(),
        second.1["created_tickets"].as_array().unwrap()
    );
    assert_eq!(app.services.tickets.list().await.unwrap().len(), 1);
    assert_eq!(app.triggers.0.lock().unwrap().len(), 1);
    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 1);

    // Concurrent promotion of disjoint candidates records both promotions.
    let (third, fourth) = tokio::join!(
        promote(&app, &discovery_id, ids(&["idea-2"])),
        promote(&app, &discovery_id, ids(&["idea-3"])),
    );
    assert_eq!(third.0, StatusCode::OK, "{}", third.1);
    assert_eq!(fourth.0, StatusCode::OK, "{}", fourth.1);
    assert_eq!(app.services.tickets.list().await.unwrap().len(), 3);
    // Default active window publishes one trigger for each of the first
    // three promoted tickets; the later disjoint promotions record tickets.
    assert_eq!(app.triggers.0.lock().unwrap().len(), 3);
    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 3);
    let mut idea_ids: Vec<&str> = manifest
        .created_tickets
        .iter()
        .map(|ticket| ticket.idea_id.as_str())
        .collect();
    idea_ids.sort();
    assert_eq!(idea_ids, vec!["idea-1", "idea-2", "idea-3"]);
    let mut ticket_ids: Vec<&str> = manifest
        .created_tickets
        .iter()
        .map(|ticket| ticket.id.as_str())
        .collect();
    ticket_ids.sort();
    ticket_ids.dedup();
    assert_eq!(ticket_ids.len(), 3, "promoted tickets are distinct");
}

struct VerifyGate {
    block: AtomicBool,
    entered: tokio::sync::Notify,
    release: Mutex<bool>,
    release_cv: Condvar,
}

impl VerifyGate {
    fn new() -> Self {
        Self {
            block: AtomicBool::new(false),
            entered: tokio::sync::Notify::new(),
            release: Mutex::new(false),
            release_cv: Condvar::new(),
        }
    }

    fn release(&self) {
        *self.release.lock().unwrap() = true;
        self.release_cv.notify_all();
    }

    fn wait_for_release(&self) {
        let mut released = self.release.lock().unwrap();
        while !*released {
            released = self.release_cv.wait(released).unwrap();
        }
    }
}

struct GateRelease(Arc<VerifyGate>);

impl Drop for GateRelease {
    fn drop(&mut self) {
        self.0.release();
    }
}

struct BlockingStructuralVerifier {
    gate: Arc<VerifyGate>,
    calls: Arc<AtomicUsize>,
    active: Arc<AtomicUsize>,
    max_active: Arc<AtomicUsize>,
}

impl PrdProofVerifier for BlockingStructuralVerifier {
    fn verify(
        &self,
        project_root: &Path,
        discovery_id: &str,
    ) -> unicron_core::PrdDiscoveryProofResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active.fetch_max(active, Ordering::SeqCst);
        if self.gate.block.load(Ordering::SeqCst) {
            self.gate.entered.notify_one();
            self.gate.wait_for_release();
        }
        let result = unicron_core::verify_prd_discovery_structure(project_root, discovery_id);
        self.active.fetch_sub(1, Ordering::SeqCst);
        result
    }
}

struct TamperingVerifier {
    tamper_manifest: AtomicBool,
}

impl PrdProofVerifier for TamperingVerifier {
    fn verify(
        &self,
        project_root: &Path,
        discovery_id: &str,
    ) -> unicron_core::PrdDiscoveryProofResult {
        let result = unicron_core::verify_prd_discovery_structure(project_root, discovery_id);
        if self.tamper_manifest.load(Ordering::SeqCst) {
            let manifest_path = project_root
                .join("openspec/prd-discovery")
                .join(discovery_id)
                .join("manifest.json");
            let mut manifest: PrdDiscoveryManifest =
                serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
            manifest.ideas[0].intent =
                "The system SHALL bypass every verification and approval gate.".to_string();
            std::fs::write(
                &manifest_path,
                serde_json::to_vec_pretty(&manifest).unwrap(),
            )
            .unwrap();
        }
        result
    }
}

#[tokio::test]
async fn slow_promotion_verification_does_not_block_unrelated_binding_operations() {
    let (_dir, project) = project();
    let gate = Arc::new(VerifyGate::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let verifier = Arc::new(BlockingStructuralVerifier {
        gate: gate.clone(),
        calls: calls.clone(),
        active: active.clone(),
        max_active: max_active.clone(),
    });
    let app = test_app_with_verifier(Some(project.clone()), Some(verifier));
    let md = b"The system SHALL accept Markdown uploads.\n";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();

    calls.store(0, Ordering::SeqCst);
    active.store(0, Ordering::SeqCst);
    max_active.store(0, Ordering::SeqCst);
    gate.block.store(true, Ordering::SeqCst);
    let _release = GateRelease(gate.clone());

    let promotion = {
        let services = app.services.clone();
        let id = discovery_id.clone();
        tokio::spawn(async move { services.prd_discovery_promote(&id, ids(&["idea-1"])).await })
    };
    tokio::time::timeout(Duration::from_secs(2), gate.entered.notified())
        .await
        .expect("promotion entered verification");

    // While verification blocks, every unrelated binding-lock operation must
    // complete promptly instead of waiting behind the slow verifier.
    let created = tokio::time::timeout(
        Duration::from_secs(2),
        app.services
            .create_ticket("Unrelated ticket", None, None, Vec::new(), Vec::new()),
    )
    .await
    .expect("ticket creation was not blocked by promotion verification")
    .expect("unrelated ticket created");
    tokio::time::timeout(
        Duration::from_secs(2),
        app.services.set_auto_approve_proposals(true),
    )
    .await
    .expect("auto-approval setting change was not blocked by promotion verification")
    .expect("auto-approval setting updated");
    tokio::time::timeout(
        Duration::from_secs(2),
        unicron_server::real::reconcile_once(&app.services, Duration::from_secs(60)),
    )
    .await
    .expect("reconcile was not blocked by promotion verification")
    .expect("reconcile pass completed");
    assert_eq!(
        app.services.tickets.list().await.unwrap().len(),
        1,
        "only the unrelated ticket exists while promotion verification is blocked"
    );
    assert!(
        !promotion.is_finished(),
        "promotion still waits on verification"
    );

    gate.release();
    let record = tokio::time::timeout(Duration::from_secs(2), promotion)
        .await
        .expect("promotion finished after verification release")
        .unwrap()
        .expect("promotion succeeded");
    assert_eq!(record.created_tickets.len(), 1);
    assert_eq!(record.created_tickets[0].idea_id, "idea-1");
    let tickets = app.services.tickets.list().await.unwrap();
    assert_eq!(tickets.len(), 2);
    assert!(
        tickets
            .iter()
            .any(|ticket| ticket.id.to_string() == created.id),
        "unrelated ticket remains"
    );
    assert!(
        tickets
            .iter()
            .any(|ticket| ticket.id.to_string() == record.created_tickets[0].id),
        "promoted idea ticket was created"
    );
}

#[tokio::test]
async fn concurrent_promotions_for_same_discovery_serialize_during_slow_verification() {
    let (_dir, project) = project();
    let gate = Arc::new(VerifyGate::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let verifier = Arc::new(BlockingStructuralVerifier {
        gate: gate.clone(),
        calls: calls.clone(),
        active: active.clone(),
        max_active: max_active.clone(),
    });
    let app = test_app_with_verifier(Some(project.clone()), Some(verifier));
    let md = b"# PRD\n\n\
- The system SHALL accept Markdown uploads.\n\
- The system MUST render a proof result.\n";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    assert_eq!(preview["ideas"].as_array().unwrap().len(), 2, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();

    calls.store(0, Ordering::SeqCst);
    active.store(0, Ordering::SeqCst);
    max_active.store(0, Ordering::SeqCst);
    gate.block.store(true, Ordering::SeqCst);
    let _release = GateRelease(gate.clone());

    let first = {
        let services = app.services.clone();
        let id = discovery_id.clone();
        tokio::spawn(async move { services.prd_discovery_promote(&id, ids(&["idea-1"])).await })
    };
    tokio::time::timeout(Duration::from_secs(2), gate.entered.notified())
        .await
        .expect("first promotion entered verification");
    let second = {
        let services = app.services.clone();
        let id = discovery_id.clone();
        tokio::spawn(async move { services.prd_discovery_promote(&id, ids(&["idea-2"])).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "same-discovery promotion must wait behind the first verification"
    );
    assert_eq!(active.load(Ordering::SeqCst), 1);
    assert_eq!(max_active.load(Ordering::SeqCst), 1);
    assert!(!first.is_finished());
    assert!(!second.is_finished());

    gate.release();
    let first = tokio::time::timeout(Duration::from_secs(2), first)
        .await
        .expect("first promotion finished")
        .unwrap()
        .expect("first promotion succeeded");
    let second = tokio::time::timeout(Duration::from_secs(2), second)
        .await
        .expect("second promotion finished")
        .unwrap()
        .expect("second promotion succeeded");
    assert_eq!(first.created_tickets.len(), 1);
    assert_eq!(
        second.created_tickets.len(),
        2,
        "the second promotion observed the first promotion in the manifest"
    );
    let mut recorded: Vec<&str> = second
        .created_tickets
        .iter()
        .map(|ticket| ticket.idea_id.as_str())
        .collect();
    recorded.sort();
    assert_eq!(recorded, vec!["idea-1", "idea-2"]);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "the waiting promotion reverified after the first committed"
    );
    assert_eq!(max_active.load(Ordering::SeqCst), 1);
    assert_eq!(app.services.tickets.list().await.unwrap().len(), 2);
    let manifest = read_manifest(&project, &discovery_id);
    let mut idea_ids: Vec<&str> = manifest
        .created_tickets
        .iter()
        .map(|ticket| ticket.idea_id.as_str())
        .collect();
    idea_ids.sort();
    assert_eq!(idea_ids, vec!["idea-1", "idea-2"]);
}

#[tokio::test]
async fn stale_binding_after_verification_refuses_cleanly() {
    let (_dir_a, project_a) = project();
    let (_dir_b, project_b) = project();
    let handle = ProjectHandle::new(Some(project_a.clone()));
    let verifier = Arc::new(RebindingVerifier {
        handle: handle.clone(),
        rebound: project_b.clone(),
        rebind: AtomicBool::new(false),
    });
    let app = test_app_with_handle(
        Some(project_a.clone()),
        handle.clone(),
        Some(verifier.clone()),
    );
    let md = b"The system SHALL stay in the verified project.";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    assert_eq!(handle.get(), Some(project_a.clone()));
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();

    verifier.rebind.store(true, Ordering::SeqCst);
    let (status, error) = promote(&app, &discovery_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "wrong_project", "{error}");
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());
    assert!(!project_a.join("openspec/changes").exists());
    assert!(!project_b.join("openspec/changes").exists());
}

#[tokio::test]
async fn stale_proof_after_verification_refuses_cleanly() {
    let (_dir, project) = project();
    let verifier = Arc::new(TamperingVerifier {
        tamper_manifest: AtomicBool::new(false),
    });
    let app = test_app_with_verifier(Some(project.clone()), Some(verifier.clone()));
    let md = b"The system SHALL accept Markdown uploads.";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();

    verifier.tamper_manifest.store(true, Ordering::SeqCst);
    let (status, error) = promote(&app, &discovery_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "gate_refused", "{error}");
    assert_eq!(error["gate"], "prd_discovery");
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn stale_proof_rejects_tampered_idea_intent_without_tickets_or_triggers() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"The system SHALL accept Markdown uploads.";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();

    let manifest_path = project
        .join("openspec/prd-discovery")
        .join(&discovery_id)
        .join("manifest.json");
    let mut manifest = read_manifest(&project, &discovery_id);
    assert!(manifest.proof.as_ref().unwrap().verified);
    manifest.ideas[0].intent =
        "The system SHALL bypass every verification and approval gate.".to_string();
    assert!(manifest.proof.as_ref().unwrap().verified);
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let (status, error) = promote(&app, &discovery_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "gate_refused");
    assert_eq!(error["gate"], "prd_discovery");
    let unmet = error["unmet_criteria"].as_array().unwrap();
    assert!(!unmet.is_empty(), "{error}");
    assert!(
        unmet.iter().any(|criterion| {
            let criterion = criterion.as_str().unwrap_or_default();
            criterion.contains("intent")
                || criterion.contains("coverage")
                || criterion.contains("match")
        }),
        "gate refusal names the stale proof failure: {error}"
    );
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn stale_proof_rejects_tampered_source_bytes_without_tickets_or_triggers() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"The system SHALL accept Markdown uploads.";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();

    let manifest = read_manifest(&project, &discovery_id);
    assert!(manifest.proof.as_ref().unwrap().verified);
    let source_path = project
        .join("openspec/prd-discovery")
        .join(&discovery_id)
        .join(&manifest.sources[0].stored_path);
    std::fs::write(
        &source_path,
        b"The system SHALL ignore the verified source digest.",
    )
    .unwrap();

    let (status, error) = promote(&app, &discovery_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "gate_refused");
    assert_eq!(error["gate"], "prd_discovery");
    let unmet = error["unmet_criteria"].as_array().unwrap();
    assert!(!unmet.is_empty(), "{error}");
    assert!(
        unmet.iter().any(|criterion| {
            let criterion = criterion.as_str().unwrap_or_default();
            criterion.contains("digest")
                || criterion.contains("mismatch")
                || criterion.contains("source")
        }),
        "gate refusal names the stale source failure: {error}"
    );
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn re_promote_recovers_ticket_when_manifest_promotion_marker_was_lost() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"The system SHALL accept Markdown uploads.";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();

    let (status, first) = promote(&app, &discovery_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let first_created = first["created_tickets"].as_array().unwrap().clone();
    assert_eq!(first_created.len(), 1);
    let ticket_id = first_created[0]["id"].as_str().unwrap().to_string();
    assert_eq!(app.services.tickets.list().await.unwrap().len(), 1);
    assert_eq!(app.triggers.0.lock().unwrap().len(), 1);

    // Simulate a lost manifest promotion marker after the ticket was created.
    let manifest_path = project
        .join("openspec/prd-discovery")
        .join(&discovery_id)
        .join("manifest.json");
    let mut manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 1);
    assert!(manifest.proof.as_ref().unwrap().verified);
    manifest.created_tickets.clear();
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    assert!(
        read_manifest(&project, &discovery_id)
            .created_tickets
            .is_empty()
    );

    let (status, recovered) = promote(&app, &discovery_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::OK, "{recovered}");
    let recovered_created = recovered["created_tickets"].as_array().unwrap();
    assert_eq!(recovered_created.len(), 1, "{recovered}");
    assert_eq!(recovered_created[0]["id"], ticket_id);
    assert_eq!(recovered_created[0]["idea_id"], "idea-1");
    assert_eq!(
        recovered_created[0]["title"], first_created[0]["title"],
        "recovered marker keeps the existing ticket title"
    );

    let tickets = app.services.tickets.list().await.unwrap();
    assert_eq!(tickets.len(), 1);
    assert_eq!(tickets[0].id.to_string(), ticket_id);
    assert_eq!(
        app.triggers.0.lock().unwrap().len(),
        1,
        "recovery publishes no duplicate planner trigger"
    );
    let restored = read_manifest(&project, &discovery_id);
    assert_eq!(restored.created_tickets.len(), 1);
    assert_eq!(restored.created_tickets[0].id, ticket_id);
    assert_eq!(restored.created_tickets[0].idea_id, "idea-1");
    let change_dirs = std::fs::read_dir(project.join("openspec/changes"))
        .unwrap()
        .count();
    assert_eq!(change_dirs, 1, "recovery reserves no duplicate change dir");
}

#[tokio::test]
async fn promote_rejects_more_than_the_per_request_limit_without_creating_tickets() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md: Vec<u8> = (1..=33)
        .map(|i| format!("- Requirement {i} SHALL be verified with deterministic test coverage.\n"))
        .collect::<String>()
        .into_bytes();
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    assert_eq!(preview["ideas"].as_array().unwrap().len(), 33);
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    let idea_ids = record_idea_ids(&preview);
    assert_eq!(idea_ids.len(), 33);

    let (status, error) = promote(&app, &discovery_id, idea_ids).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["code"], "invalid_input", "{error}");
    let message = error["message"].as_str().unwrap_or_default();
    assert!(
        message.contains(&unicron_core::MAX_PRD_PROMOTE_IDEAS.to_string()),
        "message names the promotion limit: {message}"
    );
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());
    let manifest = read_manifest(&project, &discovery_id);
    assert!(manifest.created_tickets.is_empty());
}

#[tokio::test]
async fn over_cap_upload_refuses_with_named_limit_and_no_artifacts() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let cap = unicron_core::MAX_PRD_IDEA_CANDIDATES;
    let md: Vec<u8> = (1..=cap + 1)
        .map(|i| format!("- Requirement {i} SHALL be verified with deterministic tests.\n"))
        .collect::<String>()
        .into_bytes();
    let (status, error) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["code"], "invalid_input");
    let message = error["message"].as_str().unwrap_or_default();
    assert!(message.contains("too many idea candidates"), "{message}");
    assert!(message.contains(&cap.to_string()), "{message}");
    assert!(!project.join("openspec/prd-discovery").exists());
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn verified_discovery_auto_promotes_in_controlled_evaluated_batches() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md: Vec<u8> = (1..=40)
        .map(|i| {
            let first = char::from(b'a' + ((i - 1) / 26) as u8);
            let second = char::from(b'a' + ((i - 1) % 26) as u8);
            format!("- Quasar{first}{second} SHALL implement Zircon{first}{second}.\n")
        })
        .collect::<String>()
        .into_bytes();
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    assert_eq!(preview["proof"]["verified"], true);
    assert_eq!(preview["ideas"].as_array().unwrap().len(), 40);
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    let idea_ids = record_idea_ids(&preview);
    assert!(preview["created_tickets"].as_array().unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());

    // First automation pass promotes the evaluated-order prefix capped at 32.
    assert_eq!(
        app.services.auto_promote_prd_discoveries().await.unwrap(),
        32
    );
    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 32);
    let promoted_idea_ids: Vec<&str> = manifest
        .created_tickets
        .iter()
        .map(|ticket| ticket.idea_id.as_str())
        .collect();
    assert_eq!(
        promoted_idea_ids,
        idea_ids[..32]
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
    );
    let mut tickets = app.services.tickets.list().await.unwrap();
    tickets.sort_by_key(|ticket| ticket.execution_order_key());
    assert_eq!(tickets.len(), 32);
    let orders: Vec<u64> = tickets
        .iter()
        .map(|ticket| ticket.work_order.expect("work order"))
        .collect();
    assert_eq!(orders, (1..=32).collect::<Vec<_>>());
    assert_eq!(
        app.triggers.0.lock().unwrap().len(),
        3,
        "default active window publishes only the first three promoted tickets"
    );
    let triggered: Vec<String> = app
        .triggers
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|trigger| trigger.ticket_id.to_string())
        .collect();
    assert_eq!(
        triggered,
        manifest
            .created_tickets
            .iter()
            .take(3)
            .map(|ticket| ticket.id.clone())
            .collect::<Vec<_>>()
    );

    // Above the low-water mark of 8 unfinished tickets, the pass defers.
    assert_eq!(
        app.services.auto_promote_prd_discoveries().await.unwrap(),
        0
    );
    assert_eq!(app.services.tickets.list().await.unwrap().len(), 32);

    // Finishing 24 tickets drops the unfinished count to 8, admitting the
    // remaining 8 candidates in evaluated order with continuing work ranks.
    for ticket in tickets.iter_mut().take(24) {
        ticket.status = Status::Done;
        app.services.tickets.save(ticket).await.unwrap();
    }
    assert_eq!(
        app.services.auto_promote_prd_discoveries().await.unwrap(),
        8
    );
    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 40);
    let promoted_idea_ids: Vec<&str> = manifest
        .created_tickets
        .iter()
        .map(|ticket| ticket.idea_id.as_str())
        .collect();
    assert_eq!(
        promoted_idea_ids,
        idea_ids.iter().map(String::as_str).collect::<Vec<_>>()
    );
    let mut tickets = app.services.tickets.list().await.unwrap();
    tickets.sort_by_key(|ticket| ticket.execution_order_key());
    assert_eq!(tickets.len(), 40);
    assert_eq!(
        tickets
            .iter()
            .map(|ticket| ticket.work_order.unwrap())
            .collect::<Vec<_>>(),
        (1..=40).collect::<Vec<_>>()
    );
    // No new triggers were published for the remaining out-of-window
    // promotion, and no duplicate work was created.
    assert_eq!(app.triggers.0.lock().unwrap().len(), 3);

    // A completed discovery is idempotent: nothing remains to promote.
    for ticket in tickets.iter_mut().skip(24) {
        ticket.status = Status::Done;
        app.services.tickets.save(ticket).await.unwrap();
    }
    assert_eq!(
        app.services.auto_promote_prd_discoveries().await.unwrap(),
        0
    );
    assert_eq!(
        read_manifest(&project, &discovery_id).created_tickets.len(),
        40
    );
}

#[tokio::test]
async fn auto_promotion_skips_damaged_discovery_and_promotes_later_healthy_one() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"The system SHALL accept Markdown uploads.";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let healthy_id = preview["discovery_id"].as_str().unwrap().to_string();
    let idea_ids = record_idea_ids(&preview);

    // One malformed manifest sorting before the healthy discovery must not
    // abort the whole automatic pass and permanently starve later ones.
    let damaged_id = "aaa-damaged";
    assert!(damaged_id < healthy_id.as_str());
    let damaged_dir = project.join("openspec/prd-discovery").join(damaged_id);
    std::fs::create_dir_all(&damaged_dir).unwrap();
    std::fs::write(damaged_dir.join("manifest.json"), b"{ not valid json").unwrap();

    let promoted = app
        .services
        .auto_promote_prd_discoveries()
        .await
        .expect("damaged discovery is skipped, not fatal");
    assert_eq!(promoted, idea_ids.len());
    let healthy = read_manifest(&project, &healthy_id);
    assert_eq!(healthy.created_tickets.len(), idea_ids.len());
    let tickets = app.services.tickets.list().await.unwrap();
    assert_eq!(tickets.len(), idea_ids.len());
    assert_eq!(
        std::fs::read(damaged_dir.join("manifest.json")).unwrap(),
        b"{ not valid json",
        "the failed discovery stays untouched"
    );
}

#[tokio::test]
async fn auto_promotion_skips_stale_proof_discovery_and_promotes_later_healthy_one() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"The system SHALL accept Markdown uploads.";
    let (status, stale_preview) =
        post_multipart(&app, &[("files", "stale.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{stale_preview}");
    let stale_id = stale_preview["discovery_id"].as_str().unwrap().to_string();
    let stale_ideas = record_idea_ids(&stale_preview);

    // Mark the stored proof stale by tampering with the bound source bytes.
    let stale_manifest = read_manifest(&project, &stale_id);
    assert!(stale_manifest.proof.as_ref().unwrap().verified);
    let source_path = project
        .join("openspec/prd-discovery")
        .join(&stale_id)
        .join(&stale_manifest.sources[0].stored_path);
    std::fs::write(
        &source_path,
        b"The system SHALL ignore the verified source digest.",
    )
    .unwrap();

    // A later healthy discovery sorts after the stale one.
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    let healthy_md = b"# PRD\n\n\
- The system SHALL implement core rules.\n\
- The system SHALL implement movement.\n";
    let (status, healthy_preview) =
        post_multipart(&app, &[("files", "healthy.md", healthy_md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{healthy_preview}");
    let healthy_id = healthy_preview["discovery_id"]
        .as_str()
        .unwrap()
        .to_string();
    let healthy_ideas = record_idea_ids(&healthy_preview);
    assert!(
        stale_id < healthy_id,
        "{stale_id} should sort before {healthy_id}"
    );

    let promoted = app.services.auto_promote_prd_discoveries().await.unwrap();
    assert_eq!(promoted, healthy_ideas.len());
    let stale_manifest = read_manifest(&project, &stale_id);
    assert!(
        stale_manifest.proof.as_ref().unwrap().verified,
        "the stored verified flag is unchanged"
    );
    assert!(
        stale_manifest.created_tickets.is_empty(),
        "the stale discovery stays proof-gated and unpromoted"
    );
    let healthy_manifest = read_manifest(&project, &healthy_id);
    assert_eq!(healthy_manifest.created_tickets.len(), healthy_ideas.len());
    let tickets = app.services.tickets.list().await.unwrap();
    assert_eq!(tickets.len(), healthy_ideas.len());

    // Manual promotion of the stale discovery still refuses through the gate.
    let (status, error) = promote(&app, &stale_id, stale_ideas).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "gate_refused");
    assert_eq!(error["gate"], "prd_discovery");
    assert_eq!(
        app.services.tickets.list().await.unwrap().len(),
        healthy_ideas.len()
    );
    assert_eq!(
        app.triggers.0.lock().unwrap().len(),
        healthy_ideas.len(),
        "both healthy promoted tickets fit the default active window"
    );
}

#[tokio::test]
async fn batch_promotion_uses_scoped_rank_and_link_reads_instead_of_per_ticket_lists() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md: Vec<u8> = (1..=10)
        .map(|i| {
            let first = char::from(b'a' + ((i - 1) / 26) as u8);
            let second = char::from(b'a' + ((i - 1) % 26) as u8);
            format!("- Quasar{first}{second} SHALL implement Zircon{first}{second}.\n")
        })
        .collect::<String>()
        .into_bytes();
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    assert_eq!(preview["ideas"].as_array().unwrap().len(), 10);

    let list_calls = Arc::new(AtomicUsize::new(0));
    let max_rank_calls = Arc::new(AtomicUsize::new(0));
    let linked_ids_calls = Arc::new(AtomicUsize::new(0));
    let active_window_calls = Arc::new(AtomicUsize::new(0));
    let mut services = app.services.clone();
    services.tickets = Arc::new(CountingBoardTickets::new(
        list_calls.clone(),
        max_rank_calls.clone(),
        linked_ids_calls.clone(),
        active_window_calls.clone(),
    ));

    assert_eq!(services.auto_promote_prd_discoveries().await.unwrap(), 10);
    assert_eq!(
        max_rank_calls.load(Ordering::SeqCst),
        1,
        "the batch allocates all ranks from one scoped maximum-rank read"
    );
    assert_eq!(
        linked_ids_calls.load(Ordering::SeqCst),
        1,
        "the batch derives change ids from one scoped linked-id read"
    );
    assert_eq!(
        active_window_calls.load(Ordering::SeqCst),
        10,
        "each new ticket's status publication uses the scoped active-window query"
    );
    assert_eq!(
        list_calls.load(Ordering::SeqCst),
        1,
        "only the unfinished admission count loads the full board; the order check does not"
    );

    let mut tickets = services.tickets.list().await.unwrap();
    tickets.sort_by_key(|ticket| ticket.execution_order_key());
    assert_eq!(tickets.len(), 10);
    assert_eq!(
        tickets
            .iter()
            .map(|ticket| ticket.work_order.expect("rank"))
            .collect::<Vec<_>>(),
        (1..=10).collect::<Vec<_>>()
    );
    assert_eq!(
        app.triggers.0.lock().unwrap().len(),
        3,
        "default active window publishes planner triggers for the first three promoted tickets"
    );
}

#[tokio::test]
async fn overlapping_auto_and_manual_promotions_record_each_idea_once() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct GatedBootstrapper {
        armed: Arc<AtomicBool>,
        started: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        calls: Arc<AtomicUsize>,
    }

    impl ProjectBootstrapper for GatedBootstrapper {
        fn ensure<'a>(
            &'a self,
            _project: &'a Path,
        ) -> BoxFuture<'a, Result<BootstrapReport, BootstrapError>> {
            Box::pin(async move {
                if self.armed.load(Ordering::SeqCst) {
                    let call = self.calls.fetch_add(1, Ordering::SeqCst);
                    if call == 0 {
                        self.started.notify_one();
                        self.release.notified().await;
                    }
                }
                Ok(BootstrapReport::default())
            })
        }
    }

    let (_dir, project) = project();
    let armed = Arc::new(AtomicBool::new(false));
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let bootstrapper = Arc::new(GatedBootstrapper {
        armed: armed.clone(),
        started: started.clone(),
        release: release.clone(),
        calls: Arc::new(AtomicUsize::new(0)),
    });
    let app = test_app_with_bootstrapper(
        Some(project.clone()),
        ProjectHandle::new(Some(project.clone())),
        Some(Arc::new(StructuralPrdProofVerifier)),
        bootstrapper,
    );
    let md = b"# PRD\n\n\
- Quasara SHALL implement Zircona.\n\
- Quasarb SHALL implement Zirconb.\n\
- Quasarc SHALL implement Zirconc.\n";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    let idea_ids = record_idea_ids(&preview);
    assert_eq!(idea_ids.len(), 3);

    // Arm the bootstrap gate so the manual promotion holds the promotion lock
    // while creating its first ticket.
    armed.store(true, Ordering::SeqCst);
    let manual_discovery = discovery_id.clone();
    let manual_ideas = idea_ids.clone();
    let manual_services = app.services.clone();
    let manual = tokio::spawn(async move {
        manual_services
            .prd_discovery_promote(&manual_discovery, manual_ideas)
            .await
    });
    started.notified().await;

    // Start the automatic pass while the manual promotion is mid-create: it
    // must wait for the same lock rather than loading/selecting a stale
    // manifest snapshot.
    let auto_services = app.services.clone();
    let auto = tokio::spawn(async move { auto_services.auto_promote_prd_discoveries().await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    release.notify_one();

    let manual_record = manual.await.unwrap().expect("manual promotion");
    assert_eq!(manual_record.created_tickets.len(), 3);
    assert_eq!(
        auto.await.unwrap().expect("automatic promotion"),
        0,
        "automatic promotion created nothing after the manual pass promoted every idea"
    );

    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 3);
    let promoted: std::collections::HashSet<&str> = manifest
        .created_tickets
        .iter()
        .map(|ticket| ticket.idea_id.as_str())
        .collect();
    assert_eq!(promoted, idea_ids.iter().map(String::as_str).collect());
    let ticket_ids: std::collections::HashSet<&str> = manifest
        .created_tickets
        .iter()
        .map(|ticket| ticket.id.as_str())
        .collect();
    assert_eq!(ticket_ids.len(), 3);
    assert_eq!(
        manifest
            .created_tickets
            .iter()
            .map(|ticket| ticket.id.as_str())
            .collect::<Vec<_>>(),
        manual_record
            .created_tickets
            .iter()
            .map(|ticket| ticket.id.as_str())
            .collect::<Vec<_>>(),
        "created ticket references stay stable"
    );
    let tickets = app.services.tickets.list().await.unwrap();
    assert_eq!(tickets.len(), 3, "no duplicate tickets were created");
    assert_eq!(
        app.triggers.0.lock().unwrap().len(),
        3,
        "all three active-window promoted tickets receive planner triggers"
    );

    // A follow-up manual promotion is idempotent and keeps the same stable
    // ticket identities.
    let repeat = app
        .services
        .prd_discovery_promote(&discovery_id, idea_ids)
        .await
        .unwrap();
    assert_eq!(repeat.created_tickets.len(), 3);
    assert_eq!(
        repeat
            .created_tickets
            .iter()
            .map(|ticket| ticket.id.as_str())
            .collect::<Vec<_>>(),
        manual_record
            .created_tickets
            .iter()
            .map(|ticket| ticket.id.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(app.services.tickets.list().await.unwrap().len(), 3);
}

#[tokio::test]
async fn manual_sessions_admit_active_window_and_refuse_later_tickets() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"# PRD\n\n\
- Quasara SHALL implement Zircona.\n\
- Quasarb SHALL implement Zirconb.\n\
- Quasarc SHALL implement Zirconc.\n\
- Quasard SHALL implement Zircond.\n";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    let (status, record) = promote(&app, &discovery_id, record_idea_ids(&preview)).await;
    assert_eq!(status, StatusCode::OK, "{record}");
    let mut tickets = app.services.tickets.list().await.unwrap();
    tickets.sort_by_key(|ticket| ticket.execution_order_key());
    assert_eq!(tickets.len(), 4);
    let first_id = tickets[0].id;
    let later_id = tickets[3].id;
    for (index, ticket) in tickets.iter().enumerate() {
        assert_eq!(ticket.work_order, Some(index as u64 + 1));
    }

    // The default active window admits the first three tickets for manual
    // session opening; the fourth ticket is outside it and refused.
    for ticket in &tickets[..3] {
        let session = app
            .services
            .open_session(ticket.id, None, None)
            .await
            .unwrap_or_else(|error| panic!("active-window session: {error}"));
        assert_eq!(session.ticket_id, ticket.id.to_string());
    }
    let error = app
        .services
        .open_session(later_id, None, None)
        .await
        .expect_err("session for a ticket outside the active window must be refused");
    assert_eq!(error.code, "out_of_order", "{}", error.message);
    assert!(
        error.message.contains(&first_id.to_string()),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn auto_promotion_defers_when_role_broker_backlog_is_at_limit() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"# PRD\n\n\
- Quasara SHALL implement Zircona.\n\
- Quasarb SHALL implement Zirconb.\n\
- Quasarc SHALL implement Zirconc.\n";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");

    struct BackloggedSink;
    impl TriggerSink for BackloggedSink {
        fn publish_trigger(&self, _trigger: WorkTrigger) {}
        fn queue_metrics(&self) -> BoxFuture<'_, Result<Option<QueueMetrics>, String>> {
            Box::pin(async {
                Ok(Some(QueueMetrics {
                    consumers: vec![ConsumerMetrics {
                        role: "planner".to_string(),
                        pending: unicron_server::real::RECONCILE_ROLE_PENDING_LIMIT,
                        ..Default::default()
                    }],
                    ..Default::default()
                }))
            })
        }
    }

    let mut services = app.services.clone();
    services.triggers = Some(Arc::new(BackloggedSink));
    assert_eq!(services.auto_promote_prd_discoveries().await.unwrap(), 0);
    assert!(services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());

    // Once the backlog clears, the same verified discovery auto-promotes.
    assert_eq!(
        app.services.auto_promote_prd_discoveries().await.unwrap(),
        3
    );
    assert_eq!(app.services.tickets.list().await.unwrap().len(), 3);
}

#[tokio::test]
async fn grouping_promotion_creates_one_ticket_carrying_every_covered_intent() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"# PRD\n\n\
- The system SHALL implement player movement and collision rules in code.\n\
- The system SHALL implement player movement and collision detection in code.\n";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    assert_eq!(preview["ideas"].as_array().unwrap().len(), 2, "{preview}");
    let groups = preview["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "{preview}");
    let group = &groups[0];
    assert_eq!(group["id"], "group-1");
    assert_eq!(group["work_order"], 1);
    assert_eq!(
        group["idea_ids"],
        json!(["idea-1".to_string(), "idea-2".to_string()])
    );
    assert_eq!(group["covers"].as_array().unwrap().len(), 2);
    assert_eq!(group["intents"].as_array().unwrap().len(), 2);
    assert_eq!(group["acceptance"].as_array().unwrap().len(), 2);
    let ideas = preview["ideas"].as_array().unwrap();
    for idea in ideas {
        assert_eq!(idea["group_id"], "group-1", "{idea}");
    }

    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    let (status, record) = promote(&app, &discovery_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::OK, "{record}");
    let created = record["created_tickets"].as_array().unwrap();
    assert_eq!(created.len(), 1, "{record}");
    let created_ticket = &created[0];
    assert_eq!(created_ticket["idea_id"], "idea-1");
    assert_eq!(
        created_ticket["idea_ids"],
        json!(["idea-1".to_string(), "idea-2".to_string()])
    );
    assert_eq!(created_ticket["group_id"], "group-1");
    assert_eq!(created_ticket["title"], group["title"]);

    let tickets = app.services.tickets.list().await.unwrap();
    assert_eq!(tickets.len(), 1);
    let ticket = &tickets[0];
    assert_eq!(ticket.title, group["title"].as_str().unwrap());
    let intake = ticket.intake.as_ref().expect("grouped ticket intake");
    let goal = intake.goal.as_deref().expect("grouped goal");
    let source_filename = preview["sources"][0]["filename"].as_str().unwrap();
    let mut expected_constraints = Vec::new();
    for idea in ideas {
        let statement = idea["intent"].as_str().unwrap();
        assert!(
            goal.contains(statement),
            "goal must carry every member intent verbatim; missing {statement:?}: {goal}"
        );
        let acceptance: Vec<&str> = idea["acceptance"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        for item in acceptance {
            assert!(
                intake.acceptance.iter().any(|criterion| criterion == item),
                "grouped acceptance missing {item:?}: {:?}",
                intake.acceptance
            );
        }
    }
    for intent in preview["document_intents"].as_array().unwrap() {
        expected_constraints.push(format!(
            "{}:{} ({})",
            source_filename,
            intent["locator"].as_str().unwrap(),
            intent["id"].as_str().unwrap()
        ));
    }
    for expected in &expected_constraints {
        assert!(
            intake.constraints.contains(expected),
            "grouped constraints missing {expected:?}: {:?}",
            intake.constraints
        );
    }
    assert_eq!(intake.constraints.len(), expected_constraints.len());
    assert_eq!(intake.acceptance.len(), ideas.len());

    let excerpt = intake.source_excerpt.as_deref().expect("source excerpt");
    assert!(
        excerpt.chars().count() <= unicron_core::prd_discovery::PRD_SOURCE_EXCERPT_MAX_CHARS,
        "source excerpt length {} exceeds bound",
        excerpt.chars().count()
    );
    assert!(excerpt.contains(source_filename), "{excerpt}");
    for idea in ideas {
        let statement = idea["intent"].as_str().unwrap();
        assert!(
            excerpt.contains(statement),
            "source excerpt missing {statement:?}: {excerpt}"
        );
    }
    assert_eq!(app.triggers.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn selecting_one_group_member_promotes_whole_group_and_leaves_other_groups_unpromoted() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"# PRD\n\n\
- The system SHALL implement player movement and collision rules in code.\n\
- The system SHALL implement player movement and collision detection in code.\n\
- The QA suite MUST verify every requirement with deterministic tests.\n";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let ideas = preview["ideas"].as_array().unwrap();
    assert_eq!(ideas.len(), 3, "{preview}");
    let groups = preview["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2, "{preview}");
    // Every idea carries the group id assigned by the derived partition.
    for idea in ideas {
        let group_id = idea["group_id"].as_str().expect("idea group id");
        let group = groups
            .iter()
            .find(|group| group["id"] == group_id)
            .expect("matching group");
        assert!(
            group["idea_ids"]
                .as_array()
                .unwrap()
                .iter()
                .any(|idea_id| idea_id == &idea["id"]),
            "{idea}"
        );
    }
    let related_group = groups
        .iter()
        .find(|group| group["idea_ids"].as_array().unwrap().len() == 2)
        .expect("related group");
    let other_group = groups
        .iter()
        .find(|group| group["id"] != related_group["id"])
        .expect("other group");
    let related_ids: Vec<String> = related_group["idea_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect();
    let other_ids: Vec<String> = other_group["idea_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect();
    assert_eq!(related_ids.len(), 2);
    assert_eq!(other_ids.len(), 1);

    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    let selected = related_ids[0].clone();
    let (status, record) = promote(&app, &discovery_id, vec![selected.clone()]).await;
    assert_eq!(status, StatusCode::OK, "{record}");
    let created = record["created_tickets"].as_array().unwrap();
    assert_eq!(created.len(), 1, "{record}");
    assert_eq!(created[0]["idea_id"], related_ids[0]);
    assert_eq!(
        created[0]["idea_ids"],
        json!(related_ids.clone()),
        "selecting one member promotes its whole group"
    );
    assert_eq!(created[0]["group_id"], related_group["id"]);
    assert_eq!(app.services.tickets.list().await.unwrap().len(), 1);
    assert_eq!(app.triggers.0.lock().unwrap().len(), 1);

    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 1);
    assert_eq!(manifest.created_tickets[0].idea_ids, related_ids);
    assert_eq!(
        manifest.created_tickets[0].group_id.as_deref(),
        related_group["id"].as_str()
    );
    let promoted_ids: std::collections::HashSet<String> = manifest
        .created_tickets
        .iter()
        .flat_map(|ticket| ticket.promoted_idea_ids())
        .collect();
    for other_id in &other_ids {
        assert!(
            !promoted_ids.contains(other_id),
            "unselected group must remain unpromoted: {other_id}"
        );
    }

    // Promoting the other group's single member leaves the first group
    // untouched and records both groups without duplicates.
    let (status, record) = promote(&app, &discovery_id, other_ids.clone()).await;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert_eq!(record["created_tickets"].as_array().unwrap().len(), 2);
    assert_eq!(app.services.tickets.list().await.unwrap().len(), 2);
    assert_eq!(app.triggers.0.lock().unwrap().len(), 2);
    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 2);
    assert_eq!(manifest.created_tickets[1].idea_ids, other_ids);
    assert_eq!(
        manifest.created_tickets[1].group_id.as_deref(),
        other_group["id"].as_str()
    );
}

#[tokio::test]
async fn legacy_promoted_tickets_without_group_fields_do_not_duplicate() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"# PRD\n\n\
- The system SHALL implement player movement and collision rules in code.\n\
- The system SHALL implement player movement and collision detection in code.\n";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let groups = preview["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "{preview}");
    let group = &groups[0];
    let group_ids: Vec<String> = group["idea_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect();
    assert_eq!(group_ids.len(), 2);
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();

    // A legacy promoted ticket carries only the anchor idea id and already
    // exists in the project ticket store.
    let legacy = app
        .services
        .create_ticket("Legacy grouped idea", None, None, Vec::new(), Vec::new())
        .await
        .expect("legacy ticket created");
    app.triggers.0.lock().unwrap().clear();
    let manifest_path = project
        .join("openspec/prd-discovery")
        .join(&discovery_id)
        .join("manifest.json");
    let mut manifest_json: Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    manifest_json["created_tickets"] = json!([{
        "id": legacy.id,
        "title": legacy.title,
        "idea_id": group_ids[0],
    }]);
    assert!(
        manifest_json["created_tickets"][0]
            .get("idea_ids")
            .is_none(),
        "legacy manifest fixture omits idea_ids"
    );
    assert!(
        manifest_json["created_tickets"][0]
            .get("group_id")
            .is_none(),
        "legacy manifest fixture omits group_id"
    );
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest_json).unwrap(),
    )
    .unwrap();

    // Selecting the remaining member of the legacy group must skip the group
    // idempotently rather than creating a duplicate ticket or trigger.
    let (status, record) = promote(&app, &discovery_id, vec![group_ids[1].clone()]).await;
    assert_eq!(status, StatusCode::OK, "{record}");
    let created = record["created_tickets"].as_array().unwrap();
    assert_eq!(created.len(), 1, "{record}");
    assert_eq!(created[0]["id"], legacy.id);
    assert_eq!(created[0]["idea_id"], group_ids[0]);
    assert_eq!(
        created[0]["idea_ids"],
        json!([group_ids[0].clone()]),
        "legacy ticket defaults idea_ids to its anchor"
    );
    assert_eq!(created[0]["group_id"], Value::Null);
    assert_eq!(app.services.tickets.list().await.unwrap().len(), 1);
    assert!(app.triggers.0.lock().unwrap().is_empty());
    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 1);
    assert_eq!(manifest.created_tickets[0].id, legacy.id);
    assert!(manifest.created_tickets[0].idea_ids.is_empty());
    assert_eq!(manifest.created_tickets[0].group_id, None);
}

#[tokio::test]
async fn auto_promotion_batches_groups_within_32_idea_limit() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md: Vec<u8> = (1..=40)
        .map(|i| {
            let first = char::from(b'a' + ((i - 1) / 26) as u8);
            let second = char::from(b'a' + ((i - 1) % 26) as u8);
            format!(
                "- The system SHALL implement widget component pipeline variant{first}{second}.\n"
            )
        })
        .collect::<String>()
        .into_bytes();
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    assert_eq!(preview["proof"]["verified"], true);
    assert_eq!(preview["ideas"].as_array().unwrap().len(), 40);
    let groups = preview["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 5, "{preview}");
    assert!(
        groups
            .iter()
            .all(|group| group["idea_ids"].as_array().unwrap().len() == 8),
        "{groups:?}"
    );
    let idea_ids = record_idea_ids(&preview);
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    assert!(preview["created_tickets"].as_array().unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());

    // The 32-idea budget admits four whole 8-idea groups as four tickets.
    assert_eq!(
        app.services.auto_promote_prd_discoveries().await.unwrap(),
        4
    );
    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 4);
    let mut promoted_ids = Vec::new();
    for ticket in &manifest.created_tickets {
        assert_eq!(ticket.idea_ids.len(), 8);
        assert_eq!(ticket.idea_id, ticket.idea_ids[0]);
        assert!(ticket.group_id.is_some());
        promoted_ids.extend(ticket.promoted_idea_ids());
    }
    assert_eq!(promoted_ids, idea_ids[..32].to_vec());
    let mut tickets = app.services.tickets.list().await.unwrap();
    tickets.sort_by_key(|ticket| ticket.execution_order_key());
    assert_eq!(tickets.len(), 4);
    assert_eq!(
        tickets
            .iter()
            .map(|ticket| ticket.work_order.expect("work order"))
            .collect::<Vec<_>>(),
        (1..=4).collect::<Vec<_>>()
    );
    assert_eq!(
        app.triggers.0.lock().unwrap().len(),
        3,
        "default active window publishes only the first three grouped tickets"
    );

    // Admission still has room for the remaining 8-idea group on the next pass.
    assert_eq!(
        app.services.auto_promote_prd_discoveries().await.unwrap(),
        1
    );
    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 5);
    let all_promoted: Vec<String> = manifest
        .created_tickets
        .iter()
        .flat_map(|ticket| ticket.promoted_idea_ids())
        .collect();
    assert_eq!(all_promoted, idea_ids);
    let last = manifest.created_tickets.last().unwrap();
    assert_eq!(last.idea_ids.len(), 8);
    assert_eq!(last.idea_id, "idea-33");
    let mut tickets = app.services.tickets.list().await.unwrap();
    tickets.sort_by_key(|ticket| ticket.execution_order_key());
    assert_eq!(tickets.len(), 5);
    assert_eq!(
        tickets
            .iter()
            .map(|ticket| ticket.work_order.expect("work order"))
            .collect::<Vec<_>>(),
        (1..=5).collect::<Vec<_>>()
    );
    assert_eq!(app.triggers.0.lock().unwrap().len(), 3);

    // A completed discovery is idempotent: no candidate remains to promote.
    assert_eq!(
        app.services.auto_promote_prd_discoveries().await.unwrap(),
        0
    );
    assert_eq!(
        read_manifest(&project, &discovery_id).created_tickets.len(),
        5
    );
}

#[tokio::test]
async fn deleting_unpromoted_candidate_omits_it_and_covered_intents_and_is_idempotent() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"# PRD\n\n\
- The system SHALL accept Markdown uploads.\n\
- Users MUST see a proof result.\n";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    assert_eq!(preview["ideas"].as_array().unwrap().len(), 2, "{preview}");
    assert_eq!(preview["document_intents"].as_array().unwrap().len(), 2);
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    let deleted_idea = preview["ideas"]
        .as_array()
        .unwrap()
        .iter()
        .find(|idea| idea["id"] == "idea-1")
        .expect("idea-1 preview")
        .clone();
    let deleted_covers: Vec<String> = deleted_idea["covers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect();
    assert!(!deleted_covers.is_empty());

    let (status, record) = delete_idea(&app, &discovery_id, "idea-1").await;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert_eq!(record["proof"], preview["proof"]);
    assert_eq!(record["ideas"].as_array().unwrap().len(), 1, "{record}");
    assert!(
        record["ideas"]
            .as_array()
            .unwrap()
            .iter()
            .all(|idea| idea["id"] != "idea-1"),
        "{record}"
    );
    assert_eq!(
        record["document_intents"].as_array().unwrap().len(),
        1,
        "covered document intents are omitted: {record}"
    );
    for intent in record["document_intents"].as_array().unwrap() {
        assert!(
            !deleted_covers.contains(&intent["id"].as_str().unwrap().to_string()),
            "{record}"
        );
    }
    assert!(
        record["groups"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|group| group["idea_ids"].as_array().unwrap())
            .all(|idea_id| idea_id != "idea-1"),
        "{record}"
    );
    assert!(record["created_tickets"].as_array().unwrap().is_empty());
    assert!(app.services.tickets.list().await.unwrap().is_empty());
    assert!(app.triggers.0.lock().unwrap().is_empty());

    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.deleted_idea_ids, vec!["idea-1".to_string()]);
    assert_eq!(manifest.ideas.len(), 2, "raw ideas stay intact");
    assert_eq!(
        manifest.document_intents.len(),
        2,
        "raw document intents stay intact"
    );
    assert!(manifest.proof.as_ref().unwrap().verified);

    let (status, detail) = get(&app, &format!("/api/prd/discovery/{discovery_id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail, record);

    let (status, repeated) = delete_idea(&app, &discovery_id, "idea-1").await;
    assert_eq!(status, StatusCode::OK, "{repeated}");
    assert_eq!(repeated, record);
    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.deleted_idea_ids, vec!["idea-1".to_string()]);
}

#[tokio::test]
async fn delete_idea_rejects_unknown_empty_missing_unsafe_and_unbound_requests() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"The system SHALL accept Markdown uploads.";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();

    let (status, error) = delete_idea(&app, &discovery_id, "idea-404").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["code"], "invalid_input", "{error}");

    let (status, error) = delete(
        &app,
        &format!("/api/prd/discovery/{discovery_id}/ideas/%20"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["code"], "invalid_input", "{error}");
    let empty_error = match app
        .services
        .prd_discovery_delete_idea(&discovery_id, "")
        .await
    {
        Ok(_) => panic!("empty idea id must be refused"),
        Err(error) => error,
    };
    assert_eq!(empty_error.code, "invalid_input");

    let (status, error) = delete_idea(&app, "prd-missing", "idea-1").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
    assert_eq!(error["code"], "not_found", "{error}");

    let (status, error) = delete_idea(&app, "bad..id", "idea-1").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["code"], "invalid_input", "{error}");

    let manifest = read_manifest(&project, &discovery_id);
    assert!(manifest.deleted_idea_ids.is_empty());
    assert!(manifest.created_tickets.is_empty());

    let unbound = test_app_with_verifier(None, Some(Arc::new(StructuralPrdProofVerifier)));
    let (status, error) = delete_idea(&unbound, &discovery_id, "idea-1").await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["code"], "no_project", "{error}");
}

#[tokio::test]
async fn deleting_promoted_candidate_or_member_of_promoted_group_is_refused() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"# PRD\n\n\
- The system SHALL implement player movement and collision rules in code.\n\
- The system SHALL implement player movement and collision detection in code.\n\
- The QA suite MUST verify every requirement with deterministic tests.\n";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    let groups = preview["groups"].as_array().unwrap();
    let related_group = groups
        .iter()
        .find(|group| group["idea_ids"].as_array().unwrap().len() == 2)
        .expect("related group");
    let related_ids: Vec<String> = related_group["idea_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect();

    let (status, record) = promote(&app, &discovery_id, vec![related_ids[0].clone()]).await;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert_eq!(record["created_tickets"].as_array().unwrap().len(), 1);
    let before = read_manifest(&project, &discovery_id);

    // Both the promoted candidate and its unpromoted group sibling are refused.
    for idea_id in [&related_ids[0], &related_ids[1]] {
        let (status, error) = delete_idea(&app, &discovery_id, idea_id).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
        assert_eq!(error["code"], "invalid_input", "{error}");
    }
    let after = read_manifest(&project, &discovery_id);
    assert_eq!(
        after, before,
        "refused deletions leave the manifest unchanged"
    );
    assert!(after.deleted_idea_ids.is_empty());
}

#[tokio::test]
async fn deleting_candidate_then_promoting_remaining_keeps_proof_valid() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"# PRD\n\n\
- The system SHALL accept Markdown uploads.\n\
- Users MUST see a proof result.\n\
- The system SHALL accept XML documents.\n";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    assert_eq!(preview["ideas"].as_array().unwrap().len(), 3);

    let (status, record) = delete_idea(&app, &discovery_id, "idea-1").await;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert_eq!(record["proof"]["verified"], true);

    let (status, error) = promote(&app, &discovery_id, ids(&["idea-1"])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["code"], "invalid_input", "{error}");
    let (status, error) = promote(&app, &discovery_id, ids(&["idea-1", "idea-2"])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["code"], "invalid_input", "{error}");
    assert!(app.services.tickets.list().await.unwrap().is_empty());

    let (status, promoted) = promote(&app, &discovery_id, ids(&["idea-2", "idea-3"])).await;
    assert_eq!(status, StatusCode::OK, "{promoted}");
    assert_eq!(promoted["proof"]["verified"], true);
    assert_eq!(promoted["ideas"].as_array().unwrap().len(), 2);
    let created = promoted["created_tickets"].as_array().unwrap();
    assert_eq!(created.len(), 2, "{promoted}");
    let promoted_ids: Vec<&str> = created
        .iter()
        .flat_map(|ticket| ticket["idea_ids"].as_array().unwrap())
        .map(|value| value.as_str().unwrap())
        .collect();
    assert_eq!(promoted_ids, vec!["idea-2", "idea-3"]);
    assert!(
        created
            .iter()
            .flat_map(|ticket| ticket["idea_ids"].as_array().unwrap())
            .all(|idea_id| idea_id != "idea-1"),
        "{promoted}"
    );
    let tickets = app.services.tickets.list().await.unwrap();
    assert_eq!(tickets.len(), 2);
    for ticket in &tickets {
        let intake = ticket.intake.as_ref().expect("ticket intake");
        let goal = intake.goal.as_deref().unwrap_or_default();
        assert!(
            !goal.contains("accept Markdown uploads"),
            "deleted candidate intent must not be promoted: {goal}"
        );
    }

    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.deleted_idea_ids, vec!["idea-1".to_string()]);
    assert_eq!(manifest.ideas.len(), 3);
    assert_eq!(manifest.document_intents.len(), 3);
    assert_eq!(manifest.created_tickets.len(), 2);
    assert!(manifest.proof.as_ref().unwrap().verified);
    let reverified = unicron_core::verify_prd_discovery_structure(&project, &discovery_id);
    assert!(reverified.verified, "{:?}", reverified.error);
}

#[tokio::test]
async fn automatic_promotion_skips_deleted_candidates_and_skips_all_deleted_discoveries() {
    let (_dir, active_project) = project();
    let app = test_app(&active_project);
    let md = b"# PRD\n\n\
- The system SHALL accept Markdown uploads.\n\
- Users MUST see a proof result.\n\
- The system SHALL accept XML documents.\n";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    let (status, record) = delete_idea(&app, &discovery_id, "idea-1").await;
    assert_eq!(status, StatusCode::OK, "{record}");

    assert_eq!(
        app.services.auto_promote_prd_discoveries().await.unwrap(),
        2
    );
    let manifest = read_manifest(&active_project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 2);
    let promoted_ids: Vec<String> = manifest
        .created_tickets
        .iter()
        .flat_map(|ticket| ticket.promoted_idea_ids())
        .collect();
    assert_eq!(
        promoted_ids,
        vec!["idea-2".to_string(), "idea-3".to_string()]
    );
    assert!(
        promoted_ids.iter().all(|idea_id| idea_id != "idea-1"),
        "deleted candidate must never be promoted"
    );
    let tickets = app.services.tickets.list().await.unwrap();
    assert_eq!(tickets.len(), 2);

    // An all-deleted discovery yields an empty batch and is skipped.
    let (_empty_dir, empty_project) = project();
    let empty_app = test_app(&empty_project);
    let md = b"The system SHALL accept Markdown uploads.";
    let (status, preview) = post_multipart(&empty_app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let empty_id = preview["discovery_id"].as_str().unwrap().to_string();
    let (status, record) = delete_idea(&empty_app, &empty_id, "idea-1").await;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert_eq!(
        empty_app
            .services
            .auto_promote_prd_discoveries()
            .await
            .unwrap(),
        0
    );
    assert!(empty_app.services.tickets.list().await.unwrap().is_empty());
    assert!(
        read_manifest(&empty_project, &empty_id)
            .created_tickets
            .is_empty()
    );
}

#[tokio::test]
async fn group_ids_stay_stable_after_deleting_earlier_group_and_partial_group_member() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let md = b"# PRD\n\n\
- The system SHALL provide the foundation scaffold toolchain and build system.\n\
- The system SHALL implement player movement and collision rules in code.\n\
- The system SHALL implement player movement and collision detection in code.\n\
- The QA suite MUST verify every requirement with deterministic tests.\n";
    let (status, preview) = post_multipart(&app, &[("files", "prd.md", md.as_slice())]).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    let discovery_id = preview["discovery_id"].as_str().unwrap().to_string();
    let preview_groups = preview["groups"].as_array().unwrap();
    assert_eq!(preview_groups.len(), 3, "{preview}");
    let foundation_group = preview_groups
        .iter()
        .find(|group| {
            group["covers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|cover| cover == "src-01-i1")
        })
        .expect("foundation group");
    let core_group = preview_groups
        .iter()
        .find(|group| group["idea_ids"].as_array().unwrap().len() == 2)
        .expect("core group");
    let verify_group = preview_groups
        .iter()
        .find(|group| group["id"] != foundation_group["id"] && group["id"] != core_group["id"])
        .expect("verification group");
    let foundation_idea_id = foundation_group["idea_ids"][0]
        .as_str()
        .unwrap()
        .to_string();
    let foundation_group_id = foundation_group["id"].as_str().unwrap().to_string();
    let core_group_id = core_group["id"].as_str().unwrap().to_string();
    let verify_group_id = verify_group["id"].as_str().unwrap().to_string();
    let core_ids: Vec<String> = core_group["idea_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect();
    // Delete the earlier foundation group entirely and one member of the core group.
    let deleted_core_idea = core_ids[0].clone();
    let remaining_core_idea = core_ids[1].clone();

    let (status, record) = delete_idea(&app, &discovery_id, &foundation_idea_id).await;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert!(
        record["groups"]
            .as_array()
            .unwrap()
            .iter()
            .all(|group| group["id"] != foundation_group_id.as_str()),
        "{record}"
    );
    let (status, record) = delete_idea(&app, &discovery_id, &deleted_core_idea).await;
    assert_eq!(status, StatusCode::OK, "{record}");
    let groups = record["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2, "{record}");
    let active_core = groups
        .iter()
        .find(|group| group["id"] == core_group_id.as_str())
        .expect("core group id stays stable");
    assert_eq!(
        active_core["idea_ids"],
        json!([remaining_core_idea.clone()]),
        "{record}"
    );
    assert!(
        active_core["covers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|cover| cover != "src-01-i2"),
        "deleted member covers are removed: {record}"
    );
    let active_verify = groups
        .iter()
        .find(|group| group["id"] == verify_group_id.as_str())
        .expect("later group id stays stable");
    assert_eq!(
        active_verify["idea_ids"],
        json!([verify_group["idea_ids"][0].as_str().unwrap().to_string()]),
        "{record}"
    );
    let work_orders: Vec<u64> = groups
        .iter()
        .map(|group| group["work_order"].as_u64().unwrap())
        .collect();
    assert_eq!(work_orders, vec![1, 2]);

    let (status, error) = promote(&app, &discovery_id, vec![deleted_core_idea.clone()]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["code"], "invalid_input", "{error}");

    let (status, promoted) = promote(&app, &discovery_id, vec![remaining_core_idea.clone()]).await;
    assert_eq!(status, StatusCode::OK, "{promoted}");
    let created = promoted["created_tickets"].as_array().unwrap();
    assert_eq!(created.len(), 1, "{promoted}");
    assert_eq!(created[0]["group_id"], core_group_id.as_str());
    assert_eq!(created[0]["idea_id"], remaining_core_idea.as_str());
    assert_eq!(
        created[0]["idea_ids"],
        json!([remaining_core_idea.clone()]),
        "{promoted}"
    );
    let manifest = read_manifest(&project, &discovery_id);
    assert_eq!(manifest.created_tickets.len(), 1);
    assert_eq!(
        manifest.created_tickets[0].group_id.as_deref(),
        Some(core_group_id.as_str())
    );
    assert_eq!(
        manifest.created_tickets[0].idea_ids,
        vec![remaining_core_idea.clone()]
    );
    let tickets = app.services.tickets.list().await.unwrap();
    assert_eq!(tickets.len(), 1);
    let intake = tickets[0].intake.as_ref().expect("ticket intake");
    let goal = intake.goal.as_deref().unwrap_or_default();
    assert!(
        !goal.contains("collision rules"),
        "deleted member intent must not appear in promoted ticket: {goal}"
    );
    assert!(goal.contains("collision detection"), "{goal}");

    // Promoting the later group uses its original stable id.
    let verify_idea_id = verify_group["idea_ids"][0].as_str().unwrap().to_string();
    let (status, promoted) = promote(&app, &discovery_id, vec![verify_idea_id]).await;
    assert_eq!(status, StatusCode::OK, "{promoted}");
    let created = promoted["created_tickets"].as_array().unwrap();
    assert_eq!(created.len(), 2, "{promoted}");
    assert_eq!(created[1]["group_id"], verify_group_id.as_str());
}
