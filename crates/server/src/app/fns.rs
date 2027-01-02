//! The Leptos server functions: the data/mutation surface the islands call.
//! They share [`crate::state::AppServices`] with the JSON API, so the board
//! and the machine-facing endpoints always agree.
//!
//! Server function bodies only compile with the `ssr` feature (the `#[server]`
//! macro compiles them out of the WASM build and replaces them with fetch
//! stubs).

use leptos::prelude::*;

#[cfg(feature = "ssr")]
use unicron_core::TicketId;

use crate::dto::{
    BoardData, FileDiffDto, MutationError, ProjectData, SessionInfo, SettingsDto, TicketChangesDto,
    TicketDetail, TicketSummary, TranscriptData,
};
#[cfg(feature = "ssr")]
use crate::state::{AppServices, DASHBOARD_ACTOR};

/// The application services, provided to every request via context.
#[cfg(feature = "ssr")]
fn services() -> Result<AppServices, MutationError> {
    use_context::<AppServices>()
        .ok_or_else(|| MutationError::internal("application context not available"))
}

#[cfg(feature = "ssr")]
fn parse_ticket_id(raw: &str) -> Result<TicketId, MutationError> {
    raw.parse::<TicketId>()
        .map_err(|_| MutationError::new("invalid_input", format!("invalid ticket id `{raw}`")))
}

/// The whole board.
#[server(prefix = "/fn", endpoint = "board")]
pub async fn get_board() -> Result<BoardData, MutationError> {
    services()?.board().await
}

/// Drill-down data for one ticket.
#[server(prefix = "/fn", endpoint = "ticket_detail")]
pub async fn get_ticket_detail(id: String) -> Result<TicketDetail, MutationError> {
    let id = parse_ticket_id(&id)?;
    services()?.ticket_detail(id).await
}

/// Changed files for one ticket relative to its lifecycle/change baseline.
#[server(prefix = "/fn", endpoint = "ticket_changes")]
pub async fn get_ticket_changes(id: String) -> Result<TicketChangesDto, MutationError> {
    let id = parse_ticket_id(&id)?;
    services()?.ticket_changes(id).await
}

/// Bounded unified diff for one changed file of a ticket.
#[server(prefix = "/fn", endpoint = "file_diff")]
pub async fn get_file_diff(id: String, path: String) -> Result<FileDiffDto, MutationError> {
    let id = parse_ticket_id(&id)?;
    services()?.ticket_file_diff(id, &path).await
}

/// Create a ticket from a raw idea or an OpenSpec change. The change id is
/// optional: when absent the server derives and reserves one from the title
/// (design D2). The intake textareas arrive as raw multi-line text — the
/// browser sends the blob, the server splits it one entry per line and
/// normalizes (`Intake::from_parts` trims and drops empties).
#[server(prefix = "/fn", endpoint = "create_ticket")]
pub async fn create_ticket(
    title: String,
    change_id: Option<String>,
    goal: Option<String>,
    constraints: String,
    acceptance: String,
) -> Result<TicketSummary, MutationError> {
    services()?
        .create_ticket(
            &title,
            change_id.as_deref(),
            goal,
            intake_lines(&constraints),
            intake_lines(&acceptance),
        )
        .await
}

/// Split a raw textarea into one entry per line (the form path's list
/// spelling); empty lines are dropped later, by the intake normalization.
#[cfg(feature = "ssr")]
fn intake_lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

/// Create a factory project under the configured projects root and bind the
/// instance to it (design D5). The response carries the answer — the board
/// island refetches the board instead of waiting for an SSE event (design
/// D7).
#[server(prefix = "/fn", endpoint = "create_project")]
pub async fn create_project(name: String) -> Result<ProjectData, MutationError> {
    services()?.create_project(&name).await
}

/// Activate an existing project under the configured projects root (design
/// D6) — the board refetches after the call to show its own stories.
#[server(prefix = "/fn", endpoint = "activate_project")]
pub async fn activate_project(name: String) -> Result<ProjectData, MutationError> {
    services()?.activate_project(&name).await
}

/// Advance a ticket to the next pipeline column (gate refusals come back as
/// structured errors).
#[server(prefix = "/fn", endpoint = "advance_ticket")]
pub async fn advance_ticket(id: String, to: String) -> Result<TicketSummary, MutationError> {
    let id = parse_ticket_id(&id)?;
    let to = crate::state::parse_status_slug(&to).ok_or_else(|| {
        MutationError::new("invalid_status", format!("unknown pipeline status `{to}`"))
    })?;
    services()?.advance(id, to).await
}

/// Escalate a ticket into the blocked column.
#[server(prefix = "/fn", endpoint = "escalate_ticket")]
pub async fn escalate_ticket(
    id: String,
    case: String,
    reason: String,
    evidence: Vec<String>,
) -> Result<TicketSummary, MutationError> {
    let id = parse_ticket_id(&id)?;
    let case = crate::state::parse_case(&case).ok_or_else(|| {
        MutationError::new("invalid_case", format!("unknown escalation case `{case}`"))
    })?;
    let escalation = unicron_core::Escalation::new(case, reason).with_evidence(evidence);
    services()?.escalate(id, escalation).await
}

/// Resume a blocked ticket to its prior pipeline status.
#[server(prefix = "/fn", endpoint = "resume_ticket")]
pub async fn resume_ticket(id: String) -> Result<TicketSummary, MutationError> {
    let id = parse_ticket_id(&id)?;
    services()?.resume(id).await
}

/// Record the human approval of a ticket's proposal (the Definition of
/// Ready's approval criterion).
#[server(prefix = "/fn", endpoint = "approve_ticket")]
pub async fn approve_ticket(id: String) -> Result<TicketSummary, MutationError> {
    let id = parse_ticket_id(&id)?;
    services()?.approve(id, DASHBOARD_ACTOR).await
}

/// Record a human browser-verification decision (manual smoke sign-off or
/// waiver) for a browser-facing ticket.
#[server(prefix = "/fn", endpoint = "record_browser_verification")]
pub async fn record_browser_verification(
    id: String,
    status: String,
    summary: String,
    evidence_path: Option<String>,
    waiver_reason: Option<String>,
    human_credential: String,
) -> Result<TicketSummary, MutationError> {
    let id = parse_ticket_id(&id)?;
    let recorded_by = services()?.authorize_human_action(&human_credential)?;
    let status = match status.as_str() {
        "manual_smoke_passed" => unicron_core::BrowserVerificationStatus::ManualSmokePassed,
        "waived" => unicron_core::BrowserVerificationStatus::Waived,
        _ => {
            return Err(MutationError::new(
                "invalid_input",
                "unknown browser verification status",
            ));
        }
    };
    services()?
        .record_browser_verification(
            id,
            &recorded_by,
            status,
            &summary,
            evidence_path.as_deref(),
            waiver_reason.as_deref(),
        )
        .await
}

/// Approve a blocked ticket's pending host tool installation. The optional
/// sudo password is sent only for this request and is never stored or echoed.
#[server(prefix = "/fn", endpoint = "approve_host_tool_install")]
pub async fn approve_host_tool_install(
    id: String,
    sudo_password: Option<String>,
) -> Result<TicketSummary, MutationError> {
    let id = parse_ticket_id(&id)?;
    services()?
        .approve_host_tool_install(id, sudo_password.as_deref(), DASHBOARD_ACTOR)
        .await
}

/// Stop every open agent session linked to a ticket.
#[server(prefix = "/fn", endpoint = "stop_sessions")]
pub async fn stop_sessions(id: String) -> Result<u32, MutationError> {
    let id = parse_ticket_id(&id)?;
    services()?.stop_sessions(id).await
}

/// Open or reuse an agent session for a ticket.
#[server(prefix = "/fn", endpoint = "open_session")]
pub async fn open_session(
    id: String,
    role: Option<String>,
    model: Option<String>,
    fresh: Option<bool>,
) -> Result<SessionInfo, MutationError> {
    let id = parse_ticket_id(&id)?;
    let role = match role.as_deref() {
        Some(slug) => Some(crate::state::parse_role(slug).ok_or_else(|| {
            MutationError::new("invalid_input", format!("unknown agent role `{slug}`"))
        })?),
        None => None,
    };
    services()?
        .open_session_with_options(id, role, model, fresh.unwrap_or(false))
        .await
}

/// The transcript of a linked session (passive read).
#[server(prefix = "/fn", endpoint = "transcript")]
pub async fn get_transcript(
    id: String,
    session_id: String,
) -> Result<TranscriptData, MutationError> {
    let id = parse_ticket_id(&id)?;
    services()?.transcript(id, &session_id).await
}

/// Toggle automatic approval of linked proposals (design D1/D2); returns the
/// persisted setting value.
#[server(prefix = "/fn", endpoint = "set_auto_approve_proposals")]
pub async fn set_auto_approve_proposals(enabled: bool) -> Result<bool, MutationError> {
    Ok(services()?
        .set_auto_approve_proposals(enabled)
        .await?
        .auto_approve_proposals)
}

/// Persist the host-terminal UI opt-out and return the resolved settings
/// (effective state, persisted opt-out, and any environment override).
#[server(prefix = "/fn", endpoint = "set_terminal_opt_out")]
pub async fn set_terminal_opt_out(opt_out: bool) -> Result<SettingsDto, MutationError> {
    services()?.set_terminal_opt_out(opt_out).await
}
