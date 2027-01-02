//! The JSON API (`/api/…`): the machine-facing surface the orchestrator and
//! the test suites use. The Leptos server functions in [`crate::app`] share
//! the same [`AppServices`] operations; this module adds the HTTP semantics
//! (status codes + structured refusal payloads).

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::multipart::Field;
use axum::extract::{Multipart, Path, State};
use axum::http::HeaderMap;
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::json;
use unicron_core::prd_discovery::{MAX_PRD_FILE_BYTES, MAX_PRD_FILES, MAX_PRD_TOTAL_BYTES};
use unicron_core::{
    Escalation, HostToolInstallItem, HostToolInstallRequest, PrdError, PrdFile, Status, TicketId,
};

use crate::dto::{
    BoardData, FileDiffDto, MutationError, PrdDiscoveryPromoteRequest, PrdDiscoveryRecordDto,
    ProjectData, RuntimeMetricsDto, SessionInfo, SettingsDto, TicketChangesDto, TicketDetail,
    TicketSummary, TranscriptData,
};
use crate::state::{self, AppServices, DASHBOARD_ACTOR};

/// An API error: HTTP status + the structured payload. The refusal payloads
/// (`gate_refused`, `illegal_transition`) are part of the API contract.
pub struct ApiError {
    status: StatusCode,
    error: MutationError,
}

impl ApiError {
    fn new(status: StatusCode, error: MutationError) -> Self {
        Self { status, error }
    }

    fn from_action(error: MutationError) -> Self {
        let status = match error.code.as_str() {
            "ticket_not_found" | "not_found" | "project_not_found" => StatusCode::NOT_FOUND,
            // Conflicts with the instance's state: a refused gate, an illegal
            // move, an existing project folder, a pending project creation, a
            // ticket outside the active project, or no bound project to
            // create a ticket in (a retry after creating one can succeed).
            "gate_refused"
            | "illegal_transition"
            | "invalid_state"
            | "project_exists"
            | "project_pending"
            | "no_project"
            | "wrong_project"
            | "out_of_order"
            | "step_in_flight"
            | "host_tool_install_failed"
            | "manual_install_required" => StatusCode::CONFLICT,
            "unauthorized" => StatusCode::UNAUTHORIZED,
            "invalid_input"
            | "invalid_status"
            | "invalid_case"
            | "invalid_name"
            | "sudo_credentials_required" => StatusCode::BAD_REQUEST,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self::new(status, error)
    }
}

impl axum::response::IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        let body = json!({
            "code": self.error.code,
            "message": self.error.message,
            "gate": self.error.gate,
            "unmet_criteria": self.error.unmet_criteria,
            "from": self.error.from,
            "to": self.error.to,
            "allowed": self.error.allowed,
        });
        (self.status, Json(body)).into_response()
    }
}

type ApiResult<T> = Result<Json<T>, ApiError>;

fn parse_ticket_id(raw: &str) -> Result<TicketId, ApiError> {
    raw.parse::<TicketId>().map_err(|_| {
        ApiError::from_action(MutationError::new(
            "invalid_input",
            format!("invalid ticket id `{raw}`"),
        ))
    })
}

fn parse_status(raw: &str) -> Result<Status, ApiError> {
    state::parse_status_slug(raw).ok_or_else(|| {
        ApiError::from_action(MutationError::new(
            "invalid_status",
            format!("unknown pipeline status `{raw}`"),
        ))
    })
}

// --- handlers ---------------------------------------------------------------

pub async fn health() -> &'static str {
    "ok"
}

pub async fn board(State(services): State<AppServices>) -> ApiResult<BoardData> {
    Ok(Json(services.board().await.map_err(ApiError::from_action)?))
}

/// Runtime observability snapshot: ticket counts, oldest non-terminal age per
/// status, and optional queue metrics from the trigger sink.
pub async fn metrics(State(services): State<AppServices>) -> ApiResult<RuntimeMetricsDto> {
    let tickets =
        services.tickets.list().await.map_err(|error| {
            ApiError::from_action(MutationError::new("storage", error.to_string()))
        })?;
    let now = chrono::Utc::now();
    let active_project = services.project.get();
    let mut tickets_by_status: BTreeMap<String, usize> = BTreeMap::new();
    let mut oldest_nonterminal_age_seconds_by_status: BTreeMap<String, u64> = BTreeMap::new();
    let mut tickets_total = 0usize;
    for ticket in &tickets {
        let Some(active_project) = active_project.as_deref() else {
            continue;
        };
        if !services.ticket_in_project(ticket, active_project) {
            continue;
        }
        tickets_total += 1;
        let status = ticket.status.to_string();
        *tickets_by_status.entry(status.clone()).or_insert(0) += 1;
        if matches!(ticket.status, Status::Done | Status::Blocked) {
            continue;
        }
        let age_seconds = now
            .signed_duration_since(ticket.updated_at)
            .num_seconds()
            .max(0) as u64;
        oldest_nonterminal_age_seconds_by_status
            .entry(status)
            .and_modify(|oldest| *oldest = (*oldest).max(age_seconds))
            .or_insert(age_seconds);
    }
    let queue = match services.triggers.as_ref() {
        Some(sink) => sink
            .queue_metrics()
            .await
            .map_err(|error| ApiError::from_action(MutationError::internal(error)))?,
        None => None,
    };
    Ok(Json(RuntimeMetricsDto {
        active_project: active_project
            .as_ref()
            .map(|project| project.to_string_lossy().into_owned()),
        generated_at: now.to_rfc3339(),
        tickets_total,
        tickets_by_status,
        oldest_nonterminal_age_seconds_by_status,
        queue,
    }))
}

/// The persisted instance settings (design D1).
pub async fn get_settings(State(services): State<AppServices>) -> ApiResult<SettingsDto> {
    Ok(Json(
        services.settings().await.map_err(ApiError::from_action)?,
    ))
}

/// Partial settings update body: absent fields stay unchanged so older
/// clients that only send `auto_approve_proposals` do not reset the persisted
/// terminal opt-out (and vice versa). Turning on proposal auto-approval
/// sweeps the active project's pending proposals.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateSettingsRequest {
    #[serde(default)]
    pub auto_approve_proposals: Option<bool>,
    #[serde(default)]
    pub terminal_opt_out: Option<bool>,
}

/// Update instance settings and return the persisted resolved values.
pub async fn set_settings(
    State(services): State<AppServices>,
    Json(settings): Json<UpdateSettingsRequest>,
) -> ApiResult<SettingsDto> {
    Ok(Json(
        services
            .update_settings(settings.auto_approve_proposals, settings.terminal_opt_out)
            .await
            .map_err(ApiError::from_action)?,
    ))
}

/// The projects available under the configured projects root (design D6).
pub async fn list_projects(State(services): State<AppServices>) -> ApiResult<Vec<ProjectData>> {
    Ok(Json(
        services
            .available_projects()
            .await
            .map_err(ApiError::from_action)?,
    ))
}

#[derive(Debug, Default, Deserialize)]
pub struct CreateTicketRequest {
    pub title: String,
    /// OpenSpec change id; when the change's proposal exists on disk the
    /// ticket starts `proposed`, otherwise it starts `idea` (missing
    /// proposal). When absent, the server derives and reserves one from the
    /// title (design D2).
    #[serde(default)]
    pub change_id: Option<String>,
    /// The creator's guided intake (design D1) — the lists are pre-split
    /// arrays here (the form path sends raw text and the server splits it on
    /// newlines). All-empty intake stores as no intake.
    #[serde(default)]
    pub intake: Option<CreateIntake>,
}

/// The create request's guided-intake body (design D1).
#[derive(Debug, Default, Deserialize)]
pub struct CreateIntake {
    /// The free-text goal; `None` when omitted.
    #[serde(default)]
    pub goal: Option<String>,
    #[serde(default)]
    pub constraints: Vec<String>,
    #[serde(default)]
    pub acceptance: Vec<String>,
}

pub async fn create_ticket(
    State(services): State<AppServices>,
    Json(request): Json<CreateTicketRequest>,
) -> Result<(StatusCode, Json<TicketSummary>), ApiError> {
    let CreateIntake {
        goal,
        constraints,
        acceptance,
    } = request.intake.unwrap_or_default();
    let summary = services
        .create_ticket(
            &request.title,
            request.change_id.as_deref(),
            goal,
            constraints,
            acceptance,
        )
        .await
        .map_err(ApiError::from_action)?;
    Ok((StatusCode::CREATED, Json(summary)))
}

pub async fn ticket_detail(
    State(services): State<AppServices>,
    Path(id): Path<String>,
) -> ApiResult<TicketDetail> {
    let id = parse_ticket_id(&id)?;
    Ok(Json(
        services
            .ticket_detail(id)
            .await
            .map_err(ApiError::from_action)?,
    ))
}

pub async fn ticket_changes(
    State(services): State<AppServices>,
    Path(id): Path<String>,
) -> ApiResult<TicketChangesDto> {
    let id = parse_ticket_id(&id)?;
    Ok(Json(
        services
            .ticket_changes(id)
            .await
            .map_err(ApiError::from_action)?,
    ))
}

pub async fn ticket_file_diff(
    State(services): State<AppServices>,
    Path((id, path)): Path<(String, String)>,
) -> ApiResult<FileDiffDto> {
    let id = parse_ticket_id(&id)?;
    Ok(Json(
        services
            .ticket_file_diff(id, &path)
            .await
            .map_err(ApiError::from_action)?,
    ))
}

#[derive(Debug, Default, Deserialize)]
pub struct CreateProjectRequest {
    /// The project's name — also the top-level folder name on the projects
    /// root (design D5).
    pub name: String,
}

/// Create a factory project under the configured projects root and bind the
/// instance to it (design D5). The response carries the answer — the UI
/// refetches the board from it, no SSE event is needed.
pub async fn create_project(
    State(services): State<AppServices>,
    Json(request): Json<CreateProjectRequest>,
) -> Result<(StatusCode, Json<ProjectData>), ApiError> {
    let project = services
        .create_project(&request.name)
        .await
        .map_err(ApiError::from_action)?;
    Ok((StatusCode::CREATED, Json(project)))
}

/// Activate an existing project under the projects root, restoring its own
/// story set on the board (design D6).
pub async fn activate_project(
    State(services): State<AppServices>,
    Path(name): Path<String>,
) -> ApiResult<ProjectData> {
    Ok(Json(
        services
            .activate_project(&name)
            .await
            .map_err(ApiError::from_action)?,
    ))
}

#[derive(Debug, Deserialize)]
pub struct AdvanceRequest {
    /// Target pipeline status (snake_case).
    pub to: String,
}

pub async fn advance(
    State(services): State<AppServices>,
    Path(id): Path<String>,
    Json(request): Json<AdvanceRequest>,
) -> ApiResult<TicketSummary> {
    let id = parse_ticket_id(&id)?;
    let to = parse_status(&request.to)?;
    Ok(Json(
        services
            .advance(id, to)
            .await
            .map_err(ApiError::from_action)?,
    ))
}

#[derive(Debug, Default, Deserialize)]
pub struct ApproveRequest {
    /// Who approved (audit trail); defaults to `dashboard`.
    #[serde(default)]
    pub approved_by: Option<String>,
}

/// Records the human approval of a ticket's proposal (the Definition of
/// Ready's approval criterion — resolved ambiguity R1).
pub async fn approve(
    State(services): State<AppServices>,
    Path(id): Path<String>,
    body: Option<Json<ApproveRequest>>,
) -> ApiResult<TicketSummary> {
    let id = parse_ticket_id(&id)?;
    let approved_by = body
        .and_then(|Json(body)| body.approved_by)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| DASHBOARD_ACTOR.to_string());
    Ok(Json(
        services
            .approve(id, &approved_by)
            .await
            .map_err(ApiError::from_action)?,
    ))
}

fn bearer_credential(headers: &HeaderMap) -> Option<&str> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .trim();
    let (scheme, credential) = value.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && !credential.trim().is_empty())
        .then_some(credential.trim())
}

#[derive(Debug, Deserialize)]
pub struct BrowserVerificationRequest {
    /// `manual_smoke_passed` or `waived`.
    pub status: String,
    pub summary: String,
    #[serde(default)]
    pub evidence_path: Option<String>,
    #[serde(default)]
    pub waiver_reason: Option<String>,
}

/// Record a human-only browser-verification decision (manual smoke sign-off
/// or waiver) for a browser-facing ticket. Never accepted from agents.
pub async fn record_browser_verification(
    State(services): State<AppServices>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<BrowserVerificationRequest>,
) -> ApiResult<TicketSummary> {
    let id = parse_ticket_id(&id)?;
    let credential = bearer_credential(&headers).ok_or_else(|| {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            MutationError::new(
                "unauthorized",
                "human authorization required: send Authorization: Bearer <credential>",
            ),
        )
    })?;
    let recorded_by = services
        .authorize_human_action(credential)
        .map_err(ApiError::from_action)?;
    let status = match request.status.as_str() {
        "manual_smoke_passed" => unicron_core::BrowserVerificationStatus::ManualSmokePassed,
        "waived" => unicron_core::BrowserVerificationStatus::Waived,
        other => {
            return Err(ApiError::from_action(MutationError::new(
                "invalid_input",
                format!(
                    "unknown browser verification status `{other}`; expected `manual_smoke_passed` or `waived`"
                ),
            )));
        }
    };
    Ok(Json(
        services
            .record_browser_verification(
                id,
                &recorded_by,
                status,
                &request.summary,
                request.evidence_path.as_deref(),
                request.waiver_reason.as_deref(),
            )
            .await
            .map_err(ApiError::from_action)?,
    ))
}

#[derive(Debug, Deserialize)]
pub struct EscalateRequest {
    /// Escalation case slug (snake_case, e.g. `failing_tests`).
    pub case: String,
    pub reason: String,
    #[serde(default)]
    pub evidence: Vec<String>,
    /// Legacy typed host tool installation request for the
    /// `host_tool_installation` case (tests/machine callers).
    #[serde(default)]
    pub host_tool: Option<HostToolInstallRequest>,
    /// Summarized list of identified missing host executables with their
    /// install plans or manual guidance for the `host_tool_installation` case.
    #[serde(default)]
    pub host_tools: Vec<HostToolInstallItem>,
}

pub async fn escalate(
    State(services): State<AppServices>,
    Path(id): Path<String>,
    Json(request): Json<EscalateRequest>,
) -> ApiResult<TicketSummary> {
    let id = parse_ticket_id(&id)?;
    let case = state::parse_case(&request.case).ok_or_else(|| {
        ApiError::from_action(MutationError::new(
            "invalid_case",
            format!("unknown escalation case `{}`", request.case),
        ))
    })?;
    if request.reason.trim().is_empty() {
        return Err(ApiError::from_action(MutationError::new(
            "invalid_input",
            "escalation reason must not be empty",
        )));
    }
    let mut host_tools = request.host_tools;
    if host_tools.is_empty()
        && let Some(request) = request.host_tool.as_ref()
    {
        host_tools.push(HostToolInstallItem::planned(
            request.tool.clone(),
            request.clone(),
        ));
    }
    let escalation = Escalation {
        case,
        reason: request.reason,
        evidence: request.evidence,
        host_tool: request.host_tool,
        host_tools,
    };
    Ok(Json(
        services
            .escalate(id, escalation)
            .await
            .map_err(ApiError::from_action)?,
    ))
}

/// Approval body for a blocked host tool installation. Derives no `Debug` so
/// the optional sudo password can never leak through structured logging.
#[derive(Default, Deserialize)]
pub struct ApproveHostToolRequest {
    /// Sudo password used only for this installation (piped to `sudo -S` by
    /// the host bridge and never persisted); omitted/empty when no sudo or
    /// passwordless sudo suffices.
    #[serde(default)]
    pub sudo_password: Option<String>,
    /// Who approved the installation (audit trail); defaults to `dashboard`.
    #[serde(default)]
    pub approved_by: Option<String>,
}

/// Approve and perform a blocked ticket's host tool installation, resuming the
/// ticket on success. Failures keep the ticket blocked and return the install
/// error; the attempted sudo password is never stored or echoed.
pub async fn approve_host_tool(
    State(services): State<AppServices>,
    Path(id): Path<String>,
    body: Option<Json<ApproveHostToolRequest>>,
) -> ApiResult<TicketSummary> {
    let id = parse_ticket_id(&id)?;
    let request = body.map(|Json(body)| body).unwrap_or_default();
    let approved_by = request
        .approved_by
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| DASHBOARD_ACTOR.to_string());
    Ok(Json(
        services
            .approve_host_tool_install(id, request.sudo_password.as_deref(), &approved_by)
            .await
            .map_err(ApiError::from_action)?,
    ))
}

pub async fn resume(
    State(services): State<AppServices>,
    Path(id): Path<String>,
) -> ApiResult<TicketSummary> {
    let id = parse_ticket_id(&id)?;
    Ok(Json(
        services.resume(id).await.map_err(ApiError::from_action)?,
    ))
}

#[derive(Debug, Default, Deserialize)]
pub struct OpenSessionRequest {
    /// Agent role slug; defaults to the ticket status's configured role.
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

pub async fn open_session(
    State(services): State<AppServices>,
    Path(id): Path<String>,
    body: Option<Json<OpenSessionRequest>>,
) -> Result<(StatusCode, Json<SessionInfo>), ApiError> {
    let id = parse_ticket_id(&id)?;
    let request = body.map(|Json(body)| body).unwrap_or_default();
    let role = match request.role.as_deref() {
        Some(slug) => Some(state::parse_role(slug).ok_or_else(|| {
            ApiError::from_action(MutationError::new(
                "invalid_input",
                format!("unknown agent role `{slug}`"),
            ))
        })?),
        None => None,
    };
    let session = services
        .open_session(id, role, request.model)
        .await
        .map_err(ApiError::from_action)?;
    Ok((StatusCode::CREATED, Json(session)))
}

/// Result of stopping a blocked ticket's sessions.
#[derive(Debug, serde::Serialize)]
pub struct StopSummary {
    pub closed: u32,
}

pub async fn stop_sessions(
    State(services): State<AppServices>,
    Path(id): Path<String>,
) -> ApiResult<StopSummary> {
    let id = parse_ticket_id(&id)?;
    let closed = services
        .stop_sessions(id)
        .await
        .map_err(ApiError::from_action)?;
    Ok(Json(StopSummary { closed }))
}

pub async fn transcript(
    State(services): State<AppServices>,
    Path((id, session_id)): Path<(String, String)>,
) -> ApiResult<TranscriptData> {
    let id = parse_ticket_id(&id)?;
    Ok(Json(
        services
            .transcript(id, &session_id)
            .await
            .map_err(ApiError::from_action)?,
    ))
}

async fn read_upload_field(
    field: Field<'_>,
    filename: &str,
    total: &mut usize,
) -> Result<Vec<u8>, ApiError> {
    let mut bytes = Vec::new();
    let mut field_stream = field;
    loop {
        match field_stream.chunk().await {
            Ok(Some(chunk)) => {
                let next_len = bytes.len() + chunk.len();
                *total += chunk.len();
                if next_len > MAX_PRD_FILE_BYTES {
                    let error = PrdError::FileTooLarge {
                        filename: filename.to_string(),
                        bytes: next_len,
                    };
                    return Err(ApiError::from_action(MutationError::new(
                        "invalid_input",
                        error.to_string(),
                    )));
                }
                if *total > MAX_PRD_TOTAL_BYTES {
                    let error = PrdError::TotalTooLarge { bytes: *total };
                    return Err(ApiError::from_action(MutationError::new(
                        "invalid_input",
                        error.to_string(),
                    )));
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(error) => {
                return Err(ApiError::from_action(MutationError::new(
                    "invalid_input",
                    format!("reading PRD upload field `{filename}` failed: {error}"),
                )));
            }
        }
    }
    Ok(bytes)
}

/// Upload PRD documents as a discovery preview: extract requirement intents,
/// draft atomic ideas, verify the Lean coverage proof, and store the verified
/// record without creating tickets. Verified responses are `201 Created` with
/// the stored discovery record; refused proofs carry the structured error
/// payload. Callers promote selected candidates via the promotion endpoint.
pub async fn prd_discovery(
    State(services): State<AppServices>,
    mut multipart: Multipart,
) -> Result<(StatusCode, Json<PrdDiscoveryRecordDto>), ApiError> {
    let mut files: Vec<PrdFile> = Vec::new();
    let mut total = 0usize;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(error) => {
                return Err(ApiError::from_action(MutationError::new(
                    "invalid_input",
                    format!("malformed PRD multipart upload: {error}"),
                )));
            }
        };
        let filename = field
            .file_name()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string);
        let Some(filename) = filename else {
            let field_name = field.name().unwrap_or("(unnamed)").to_string();
            return Err(ApiError::from_action(MutationError::new(
                "invalid_input",
                format!(
                    "PRD upload part `{field_name}` has no filename; only PRD document files are accepted"
                ),
            )));
        };
        if files.len() >= MAX_PRD_FILES {
            let error = PrdError::TooManyFiles {
                count: files.len() + 1,
            };
            return Err(ApiError::from_action(MutationError::new(
                "invalid_input",
                error.to_string(),
            )));
        }
        let bytes = read_upload_field(field, &filename, &mut total).await?;
        files.push(PrdFile { filename, bytes });
    }
    let record = services
        .prd_discovery(files)
        .await
        .map_err(ApiError::from_action)?;
    Ok((StatusCode::CREATED, Json(record)))
}

/// Promote explicitly selected idea candidates from a verified PRD discovery
/// into `idea` tickets, returning the updated discovery record.
pub async fn prd_discovery_promote(
    State(services): State<AppServices>,
    Path(id): Path<String>,
    Json(request): Json<PrdDiscoveryPromoteRequest>,
) -> ApiResult<PrdDiscoveryRecordDto> {
    let record = services
        .prd_discovery_promote(&id, request.idea_ids)
        .await
        .map_err(ApiError::from_action)?;
    Ok(Json(record))
}

/// Retrieve a previously stored PRD discovery result by id.
pub async fn prd_discovery_detail(
    State(services): State<AppServices>,
    Path(id): Path<String>,
) -> ApiResult<PrdDiscoveryRecordDto> {
    Ok(Json(
        services
            .prd_discovery_detail(&id)
            .await
            .map_err(ApiError::from_action)?,
    ))
}

/// Delete an unpromoted idea candidate (and its covered document intents)
/// from a stored PRD discovery before it becomes an idea ticket.
pub async fn prd_discovery_delete_idea(
    State(services): State<AppServices>,
    Path((id, idea_id)): Path<(String, String)>,
) -> ApiResult<PrdDiscoveryRecordDto> {
    let record = services
        .prd_discovery_delete_idea(&id, &idea_id)
        .await
        .map_err(ApiError::from_action)?;
    Ok(Json(record))
}
