//! Slug and DTO mapping helpers: the spellings between the domain enums and
//! the wire/board (serde snake_case slugs, transcript rendering).

use std::collections::HashSet;
use std::path::Path;

use futures_util::future::BoxFuture;
use serde_json::Value;
use unicron_core::{
    ActorRole, BestPracticesAudit, BlockInfo, BrowserVerification, EnvironmentPreflight,
    EscalationCase, EventKind, GateKind, HostToolInstallItem, HostToolInstallRequest, Intake,
    IntentProofResult, LifecycleReport, PlannedSuite, QaAdherence, Status, StepOutcome,
    SuiteResult, SuiteStatus, TOOL_ERROR_MAX_CHARS, TOOL_INPUT_MAX_CHARS, TOOL_OUTPUT_MAX_CHARS,
    Ticket, TranscriptEntry, TranscriptModel as CoreTranscriptModel, TranscriptToolCall,
    USER_SPEAKER, VerificationPlan, VerifiedClaim, sanitize_tool_text,
};
use unicron_opencode_client::types::message::{
    AgentSwitchedMessage, AssistantContent, AssistantMessage, CompactionMessage, CompactionStatus,
    KnownContent, KnownMessage, LocationSwitchedMessage, MessageOutcome, SessionMessage,
    ShellMessage, ShellStatus, SkillMessage, StructuredError, ToolPart, ToolState,
};
use unicron_opencode_client::types::session::{ListOrder, MessageListQuery, ModelRef};
use unicron_opencode_client::{ActiveSessions, OpenCodeClient};

use crate::dto::{
    AttestationWarningInfo, BestPracticesAuditInfo, BlockedInfo, BrowserVerificationDto,
    CompactAttestationInfo, EnvironmentPreflightDto, HostToolInstallInfo, HostToolInstallItemInfo,
    IntakeInfo, IntentClaimDto, IntentProofDto, KeptPieceInfo, LifecycleDto, MutationError,
    OmittedPieceInfo, PlannedSuiteDto, PracticeAttestationInfo, ProbedExecutableDto,
    ProofArtifactDto, QaAdherenceInfo, SuiteResultDto, TranscriptMessage, TranscriptModel,
    TranscriptPart, TurnLatencyInfo, VerificationPlanDto, compare_transcript_timestamps,
};

fn host_tool_install_info(request: &HostToolInstallRequest) -> HostToolInstallInfo {
    HostToolInstallInfo {
        tool: request.tool.clone(),
        package_manager: request.package_manager.clone(),
        packages: request.packages.clone(),
        install_command: request.install_command.clone(),
        requires_approval: request.requires_approval,
        sudo_required: request.sudo_required,
        reason: request.reason.clone(),
    }
}

fn host_tool_install_item_info(item: &HostToolInstallItem) -> HostToolInstallItemInfo {
    HostToolInstallItemInfo {
        tool: item.tool.clone(),
        plan: item.plan.as_ref().map(host_tool_install_info),
        manual_guidance: item.manual_guidance.clone(),
    }
}

pub(super) fn blocked_info(blocked: &BlockInfo) -> BlockedInfo {
    let host_tool = blocked.host_tool.as_ref().map(host_tool_install_info);
    let mut host_tools: Vec<HostToolInstallItemInfo> = blocked
        .host_tools
        .iter()
        .map(host_tool_install_item_info)
        .collect();
    // Older blocks and single-tool callers only carry the legacy request;
    // synthesize the one-item list so the UI always renders the summarized
    // list shape.
    if host_tools.is_empty()
        && let Some(request) = blocked.host_tool.as_ref()
    {
        host_tools.push(HostToolInstallItemInfo {
            tool: request.tool.clone(),
            plan: Some(host_tool_install_info(request)),
            manual_guidance: None,
        });
    }
    BlockedInfo {
        case: case_slug(blocked.case).to_string(),
        case_label: blocked.case.label().to_string(),
        reason: blocked.reason.clone(),
        evidence: blocked.evidence.clone(),
        prior_status: blocked.prior_status.to_string(),
        blocked_at: blocked.blocked_at.to_rfc3339(),
        host_tool,
        host_tools,
    }
}

/// One suite's wire result (record-test-results D1): the verifier's
/// attestation, mirrored verbatim with its honest execution status, evidence,
/// and residual risk.
pub(super) fn suite_result(suite: &SuiteResult) -> SuiteResultDto {
    SuiteResultDto {
        passed: suite.passed,
        summary: suite.summary.clone(),
        output_ref: suite.output_ref.clone(),
        status: suite_status_slug(suite.status).to_string(),
        evidence: suite.evidence.clone(),
        residual_risk: suite.residual_risk.clone(),
        browser_engine: suite.browser_engine.clone(),
        browser_runner_evidence: suite.browser_runner_evidence.clone(),
    }
}

fn suite_status_slug(status: SuiteStatus) -> &'static str {
    match status {
        SuiteStatus::Executed => "executed",
        SuiteStatus::Inapplicable => "inapplicable",
        SuiteStatus::NotRun => "not_run",
        SuiteStatus::Manual => "manual",
        SuiteStatus::Unspecified => "unspecified",
    }
}

fn planned_suite_dto(suite: &PlannedSuite) -> PlannedSuiteDto {
    PlannedSuiteDto {
        command: suite.command.clone(),
        runnable: suite.runnable,
        evidence: suite.evidence.clone(),
        test_paths: suite.test_paths.clone(),
    }
}

/// The planned verification capability's wire mirror.
pub(super) fn verification_plan(plan: &VerificationPlan) -> VerificationPlanDto {
    VerificationPlanDto {
        browser_facing: plan.browser_facing,
        unit: plan.unit.as_ref().map(planned_suite_dto),
        integration: plan.integration.as_ref().map(planned_suite_dto),
        host_e2e: plan.host_e2e.as_ref().map(planned_suite_dto),
        e2e: plan.e2e.as_ref().map(planned_suite_dto),
        environment: plan.environment.clone(),
    }
}

/// The canonical environment preflight summary's wire mirror.
pub(super) fn environment_preflight(preflight: &EnvironmentPreflight) -> EnvironmentPreflightDto {
    EnvironmentPreflightDto {
        schema: preflight.schema.clone(),
        environment: preflight.environment.clone(),
        tools: preflight
            .tools
            .iter()
            .map(|tool| ProbedExecutableDto {
                name: tool.name.clone(),
                available: tool.available,
                path: tool.path.clone(),
                version: tool.version.clone(),
                probe_command: tool.probe_command.clone(),
                exit_code: tool.exit_code,
                probe_output: tool.probe_output.clone(),
            })
            .collect(),
        missing_required: preflight.missing_required.clone(),
    }
}

/// The human browser-verification decision's wire mirror.
pub(super) fn browser_verification(verification: &BrowserVerification) -> BrowserVerificationDto {
    BrowserVerificationDto {
        status: verification.status.as_str().to_string(),
        actor: verification.actor.clone(),
        recorded_at: verification.recorded_at.to_rfc3339(),
        summary: verification.summary.clone(),
        evidence_path: verification.evidence_path.clone(),
        waiver_reason: verification.waiver_reason.clone(),
    }
}

/// The post-Done project lifecycle report's wire mirror.
pub(super) fn lifecycle(report: &LifecycleReport) -> LifecycleDto {
    LifecycleDto {
        change_id: report.change_id.clone(),
        completed: report.completed,
        archived: report.archived,
        archive_path: report.archive_path.clone(),
        specs_synced: report.specs_synced.clone(),
        committed: report.committed,
        commit_sha: report.commit_sha.clone(),
        branch: report.branch.clone(),
        cleaned: report.cleaned.clone(),
        guidance_updated: report.guidance_updated,
        codegraph_updated: report.codegraph_updated,
        proofs_verified: report.proofs_verified.clone(),
        error: report.error.clone(),
        at: report.at.to_rfc3339(),
    }
}

/// One claim's wire mirror: metadata, theorem name, bound artifact digests,
/// and required suites.
fn intent_claim(claim: &VerifiedClaim) -> IntentClaimDto {
    IntentClaimDto {
        id: claim.id.clone(),
        outcome_id: claim.outcome_id.clone(),
        statement: claim.statement.clone(),
        theorem: claim.theorem.clone(),
        artifacts: claim
            .artifacts
            .iter()
            .map(|artifact| ProofArtifactDto {
                path: artifact.path.clone(),
                kind: artifact.kind.as_str().to_string(),
                sha256: artifact.sha256.clone(),
            })
            .collect(),
        required_suites: claim.required_suites.clone(),
    }
}

/// The drill-down's view of the Lean intent-proof result: verified metadata
/// or the failure reason, always mirroring what the DoD gate evaluated.
pub(super) fn intent_proof(proof: &IntentProofResult) -> IntentProofDto {
    IntentProofDto {
        verified: proof.verified,
        change_id: proof.change_id.clone(),
        claims: proof.claims.iter().map(intent_claim).collect(),
        proposal_sha256: proof.proposal_sha256.clone(),
        error: proof.error.clone(),
        lean_version: proof.lean_version.clone(),
        output: proof.output.clone(),
        proof_kind: proof.proof_kind.clone(),
    }
}

/// Step-outcome slug matching the core audit vocabulary's serde spelling.
fn step_outcome_slug(outcome: StepOutcome) -> &'static str {
    match outcome {
        StepOutcome::Completed => "completed",
        StepOutcome::Skipped => "skipped",
        StepOutcome::Failed => "failed",
        StepOutcome::FailingTests => "failing_tests",
        StepOutcome::ContradictoryRequirements => "contradictory_requirements",
        StepOutcome::HostTool => "host_tool",
    }
}

/// One recorded step's audit record in wire form.
fn best_practices_audit(audit: &BestPracticesAudit) -> BestPracticesAuditInfo {
    BestPracticesAuditInfo {
        role: role_slug(audit.role).to_string(),
        outcome: step_outcome_slug(audit.outcome).to_string(),
        needed: audit.needed,
        needfulness_reason: audit.needfulness_reason.clone(),
        task_model: audit.task_model.clone(),
        task_effort: audit.task_effort.clone(),
        selection_model: audit.selection_model.clone(),
        selection_effort: audit.selection_effort.clone(),
        bundle_fingerprint: audit.bundle_fingerprint.clone(),
        bundle_manifest: audit.bundle_manifest.clone(),
        memory_version: audit.memory_version.clone(),
        memory_path: audit.memory_path.clone(),
        memory_reused: audit.memory_reused,
        memory_rebuilt: audit.memory_rebuilt,
        base_memory_path: audit.base_memory_path.clone(),
        base_memory_reused: audit.base_memory_reused,
        base_memory_rebuilt: audit.base_memory_rebuilt,
        role_memory_path: audit.role_memory_path.clone(),
        role_memory_reused: audit.role_memory_reused,
        role_memory_rebuilt: audit.role_memory_rebuilt,
        compact_attestations: audit
            .compact_attestations
            .iter()
            .map(|attestation| CompactAttestationInfo {
                piece_id: attestation.piece_id.clone(),
                status: attestation.status.as_str().to_string(),
                detail: attestation.detail.clone(),
            })
            .collect(),
        compact_attestation_warnings: audit
            .compact_attestation_warnings
            .iter()
            .map(|warning| AttestationWarningInfo {
                kind: serde_json::to_value(warning.kind)
                    .ok()
                    .and_then(|value| value.as_str().map(str::to_string))
                    .unwrap_or_else(|| "malformed".to_string()),
                piece_id: warning.piece_id.clone(),
                message: warning.message.clone(),
                line: warning.line.clone(),
            })
            .collect(),
        compact_report_missing: audit.compact_report_missing,
        selected_documents: audit.selected_documents.clone(),
        requested_pieces: audit.requested_pieces.clone(),
        kept_pieces: audit
            .kept_pieces
            .iter()
            .map(|piece| KeptPieceInfo {
                id: piece.id.clone(),
                document_id: piece.document_id.clone(),
                chars: piece.chars,
                attestation: PracticeAttestationInfo {
                    status: piece.attestation.status.as_str().to_string(),
                    evidence: piece.attestation.evidence.clone(),
                },
            })
            .collect(),
        omitted_pieces: audit
            .omitted_pieces
            .iter()
            .map(|piece| OmittedPieceInfo {
                id: piece.id.clone(),
                document_id: piece.document_id.clone(),
                chars: piece.chars,
                reason: piece.reason.as_str().to_string(),
            })
            .collect(),
        total_chars: audit.total_chars,
        selection_ran: audit.selection_ran,
        selection_skipped_reason: audit.selection_skipped_reason.clone(),
        failure_stage: audit.failure_stage.clone(),
        qa_adherence: audit.qa_adherence.as_ref().map(|qa| match qa {
            QaAdherence::Pass { summary } => QaAdherenceInfo {
                status: "pass".to_string(),
                detail: summary.clone(),
            },
            QaAdherence::Fail { reason } => QaAdherenceInfo {
                status: "fail".to_string(),
                detail: Some(reason.clone()),
            },
            QaAdherence::Missing => QaAdherenceInfo {
                status: "missing".to_string(),
                detail: None,
            },
        }),
        step_duration_ms: audit.step_duration_ms,
        queue_wait_ms: audit.queue_wait_ms,
        turn_latency: audit.turn_latency.as_ref().map(|latency| TurnLatencyInfo {
            assistant_turns: latency.assistant_turns,
            median_gap_ms: latency.median_gap_ms,
            p90_gap_ms: latency.p90_gap_ms,
            max_gap_ms: latency.max_gap_ms,
        }),
        timestamp: audit.timestamp.to_rfc3339(),
    }
}

/// The ticket's structured bestpractices audit records, in event order.
pub(super) fn best_practices_audit_records(ticket: &Ticket) -> Vec<BestPracticesAuditInfo> {
    ticket
        .events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::BestPracticesAudit { audit } => Some(best_practices_audit(audit)),
            _ => None,
        })
        .collect()
}

/// The drill-down's view of a ticket's guided intake (design D1).
pub(super) fn intake_info(intake: &Intake) -> IntakeInfo {
    IntakeInfo {
        goal: intake.goal.clone(),
        constraints: intake.constraints.clone(),
        acceptance: intake.acceptance.clone(),
    }
}

/// Slug of an escalation case (serde's snake_case names, mirrored here so the
/// wire format does not depend on serde round-trips).
pub fn case_slug(case: EscalationCase) -> &'static str {
    match case {
        EscalationCase::ProposalApproval => "proposal_approval",
        EscalationCase::InitialArchitecture => "initial_architecture",
        EscalationCase::HighRiskArchitectureChange => "high_risk_architecture_change",
        EscalationCase::RepeatedlyFailingLoop => "repeatedly_failing_loop",
        EscalationCase::FailingTests => "failing_tests",
        EscalationCase::ContradictoryRequirements => "contradictory_requirements",
        EscalationCase::HighRiskPullRequest => "high_risk_pull_request",
        EscalationCase::HighRiskDeployment => "high_risk_deployment",
        EscalationCase::HostToolInstallation => "host_tool_installation",
    }
}

/// Parse an escalation case slug (inverse of [`case_slug`]).
pub fn parse_case(slug: &str) -> Option<EscalationCase> {
    EscalationCase::ALL
        .into_iter()
        .find(|c| case_slug(*c) == slug)
}

/// Slug of an agent role — [`ActorRole::as_str`], the serde snake_case
/// spelling shared with the NATS subjects and the OpenCode agent names.
pub fn role_slug(role: ActorRole) -> &'static str {
    role.as_str()
}

/// Parse a role slug (inverse of [`role_slug`]), derived from
/// [`ActorRole::ALL`] so adding a role updates one match, not four.
pub fn parse_role(slug: &str) -> Option<ActorRole> {
    ActorRole::ALL
        .into_iter()
        .find(|role| role.as_str() == slug)
}

/// Parse a status slug (`proposed`, `ready`, …) into a pipeline status,
/// derived from [`Status::ALL`] and the serde spelling ([`Status`] implements
/// `Display` with the same snake_case names).
pub fn parse_status_slug(slug: &str) -> Option<Status> {
    Status::ALL
        .into_iter()
        .find(|status| status.to_string() == slug)
}

/// Slug of a gate kind (serde's snake_case names).
pub fn gate_slug(gate: GateKind) -> &'static str {
    match gate {
        GateKind::Proposal => "proposal",
        GateKind::DefinitionOfReady => "definition_of_ready",
        GateKind::DefinitionOfDone => "definition_of_done",
    }
}

/// Reject change ids that could escape the changes directory.
pub(super) fn valid_change_id(id: &str) -> Result<String, MutationError> {
    if id.is_empty()
        || id.contains('/')
        || id.contains('\\')
        || id.contains("..")
        || id.starts_with('.')
    {
        return Err(MutationError::new(
            "invalid_input",
            format!("invalid OpenSpec change id `{id}`"),
        ));
    }
    Ok(id.to_string())
}

/// Cap on a derived change id (design D2): long enough to stay recognizable,
/// short enough to stay a sane directory name (typical OpenSpec change ids
/// are kebab-case phrases far below this).
const DERIVED_CHANGE_ID_MAX_LEN: usize = 50;

/// Fallback slug for a title with nothing alphanumeric in it (`!!!`, `___`):
/// a derived id must always resolve to something linkable.
const DERIVED_CHANGE_ID_FALLBACK: &str = "ticket";

/// Slugify a title into a change-id candidate (design D2): lowercase, runs of
/// non-alphanumeric characters collapsed to one `-`, leading and trailing
/// dashes trimmed, the result capped at [`DERIVED_CHANGE_ID_MAX_LEN`]. A
/// title with nothing alphanumeric in it falls back to
/// [`DERIVED_CHANGE_ID_FALLBACK`]. The output always passes
/// [`valid_change_id`]: it holds only ASCII alphanumerics and inner dashes.
pub(super) fn slugify_title(title: &str) -> String {
    let mut slug = String::new();
    // Separator runs collapse: a dash is only ever pushed right before the
    // next alphanumeric character, so leading and trailing runs never make
    // it into the slug.
    let mut separator_pending = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            if separator_pending {
                slug.push('-');
                separator_pending = false;
            }
            slug.extend(ch.to_lowercase());
        } else if !slug.is_empty() {
            separator_pending = true;
        }
    }
    // The slug is pure ASCII, so byte length is character count.
    if slug.len() > DERIVED_CHANGE_ID_MAX_LEN {
        slug.truncate(DERIVED_CHANGE_ID_MAX_LEN);
        while slug.ends_with('-') {
            slug.pop();
        }
    }
    if slug.is_empty() {
        return DERIVED_CHANGE_ID_FALLBACK.to_string();
    }
    slug
}

/// The first change id derived from `base` that nothing else holds (design
/// D2): `base` itself when free, else `base-2`, `base-3`, … `taken` holds
/// every id a derived one must not reuse — the directories under
/// `openspec/changes/` plus the change ids tickets already link.
pub(super) fn next_free_change_id(base: &str, taken: &HashSet<String>) -> String {
    let mut n = 1;
    loop {
        let candidate = if n == 1 {
            base.to_string()
        } else {
            format!("{base}-{n}")
        };
        if !taken.contains(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// Supplemental docs of an OpenSpec change: the markdown files next to the
/// proposal, other than the proposal itself.
pub(super) async fn supplemental_doc_names(dir: &Path) -> Vec<String> {
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(".md") && name != "proposal.md" {
            names.push(name);
        }
    }
    names.sort();
    names
}

/// Cap on nested subagent transcript resolution: one level of child, plus
/// deeper children if an agent recursively delegates, without unbounded reads.
const MAX_TRANSCRIPT_DEPTH: usize = 2;

/// Byte cap for one live shell-output read (the server's own background shell
/// helper uses the same 1 MiB cap).
const SHELL_OUTPUT_LIMIT: u64 = 1_048_576;

/// Maximum number of child transcript pages embedded in the board response.
const MAX_CHILD_TRANSCRIPT_PAGES: usize = 50;

/// Render a system/synthetic message's text, falling back to its optional
/// description when the text is blank.
fn text_or_description(text: &str, description: Option<&str>) -> String {
    if !text.trim().is_empty() {
        text.to_string()
    } else {
        description.unwrap_or_default().to_string()
    }
}

fn shell_status_label(status: ShellStatus) -> &'static str {
    match status {
        ShellStatus::Running => "running",
        ShellStatus::Exited => "exited",
        ShellStatus::Timeout => "timeout",
        ShellStatus::Killed => "killed",
    }
}

fn shell_message_text(shell: &ShellMessage) -> String {
    let mut content = String::new();
    if !shell.command.trim().is_empty() {
        content.push_str("$ ");
        content.push_str(&shell.command);
    }
    if let Some(output) = &shell.output
        && !output.output.trim().is_empty()
    {
        if !content.is_empty() {
            content.push('\n');
        }
        content.push_str(&output.output);
    }
    if content.is_empty() {
        content = format!("Shell {}", shell_status_label(shell.status));
    }
    sanitize_tool_text(&content, TOOL_OUTPUT_MAX_CHARS).0
}

fn compaction_message_text(compaction: &CompactionMessage) -> String {
    if !compaction.summary.trim().is_empty() {
        compaction.summary.clone()
    } else {
        let status = match compaction.status {
            CompactionStatus::Running => "running",
            CompactionStatus::Completed => "completed",
            CompactionStatus::Failed => "failed",
        };
        format!("Compaction {status}")
    }
}

fn skill_message_text(skill: &SkillMessage) -> String {
    if !skill.text.trim().is_empty() {
        skill.text.clone()
    } else if !skill.name.trim().is_empty() {
        format!("Skill: {}", skill.name)
    } else if !skill.skill.trim().is_empty() {
        format!("Skill: {}", skill.skill)
    } else {
        String::new()
    }
}

fn agent_switch_text(agent: &AgentSwitchedMessage) -> String {
    if agent.agent.trim().is_empty() {
        return String::new();
    }
    match agent
        .previous
        .as_deref()
        .filter(|previous| !previous.trim().is_empty())
    {
        Some(previous) => format!("Agent changed from {previous} to {}", agent.agent),
        None => format!("Agent set to {}", agent.agent),
    }
}

fn location_label(value: &Value) -> Option<String> {
    if let Some(directory) = value.get("directory").and_then(Value::as_str)
        && !directory.trim().is_empty()
    {
        return Some(directory.to_string());
    }
    if let Some(directory) = value.as_str()
        && !directory.trim().is_empty()
    {
        return Some(directory.to_string());
    }
    if value.is_null() {
        return None;
    }
    Some(value.to_string())
}

fn location_switch_text(message: &LocationSwitchedMessage) -> String {
    let current = message.location.as_ref().and_then(location_label);
    let previous = message.previous.as_ref().and_then(location_label);
    match (previous, current) {
        (Some(previous), Some(current)) => {
            format!("Location changed from {previous} to {current}")
        }
        (Some(previous), None) => format!("Location changed from {previous}"),
        (None, Some(current)) => format!("Location set to {current}"),
        (None, None) => message
            .subpath
            .clone()
            .or_else(|| message.project_id.clone())
            .map(|fallback| format!("Location {fallback}"))
            .unwrap_or_default(),
    }
}

/// Map one OpenCode message into a transcript entry, enriching running shell
/// tools with live output and embedding subagent child transcripts. All
/// enrichment is passive GET reads; failures degrade to partial rendering.
pub(super) fn transcript_message<'a>(
    client: &'a OpenCodeClient,
    location: Option<&'a str>,
    active: &'a ActiveSessions,
    message: &'a SessionMessage,
    depth: usize,
) -> BoxFuture<'a, TranscriptMessage> {
    transcript_message_with_enrichment(client, location, active, message, depth, true)
}

fn transcript_message_with_enrichment<'a>(
    client: &'a OpenCodeClient,
    location: Option<&'a str>,
    active: &'a ActiveSessions,
    message: &'a SessionMessage,
    depth: usize,
    enrich: bool,
) -> BoxFuture<'a, TranscriptMessage> {
    Box::pin(async move {
        match message {
            SessionMessage::Known(KnownMessage::User(user)) => TranscriptMessage {
                id: Some(user.id.clone()),
                role: USER_SPEAKER.to_string(),
                text: user.text.clone(),
                at: Some(epoch_to_rfc3339(user.time.created)),
                parts: Vec::new(),
                model: None,
                previous_model: None,
            },
            SessionMessage::Known(KnownMessage::Assistant(assistant)) => {
                assistant_transcript(client, location, active, assistant, depth, enrich).await
            }
            SessionMessage::Known(KnownMessage::ModelSwitched(switched)) => {
                let current = transcript_model(&switched.model);
                let previous = switched.previous.as_ref().map(transcript_model);
                TranscriptMessage {
                    id: Some(switched.id.clone()),
                    role: "model-switched".to_string(),
                    text: model_switch_text(previous.as_ref(), &current),
                    at: Some(epoch_to_rfc3339(switched.time.created)),
                    parts: Vec::new(),
                    model: Some(current),
                    previous_model: previous,
                }
            }
            SessionMessage::Known(KnownMessage::System(system)) => TranscriptMessage {
                id: Some(system.id.clone()),
                role: "system".to_string(),
                text: text_or_description(&system.text, system.description.as_deref()),
                at: Some(epoch_to_rfc3339(system.time.created)),
                parts: Vec::new(),
                model: None,
                previous_model: None,
            },
            SessionMessage::Known(KnownMessage::Synthetic(synthetic)) => TranscriptMessage {
                id: Some(synthetic.id.clone()),
                role: "synthetic".to_string(),
                text: text_or_description(&synthetic.text, synthetic.description.as_deref()),
                at: Some(epoch_to_rfc3339(synthetic.time.created)),
                parts: Vec::new(),
                model: None,
                previous_model: None,
            },
            SessionMessage::Known(KnownMessage::Shell(shell)) => TranscriptMessage {
                id: Some(shell.id.clone()),
                role: "shell".to_string(),
                text: shell_message_text(shell),
                at: Some(epoch_to_rfc3339(shell.time.created)),
                parts: Vec::new(),
                model: None,
                previous_model: None,
            },
            SessionMessage::Known(KnownMessage::Compaction(compaction)) => TranscriptMessage {
                id: Some(compaction.id.clone()),
                role: "compaction".to_string(),
                text: compaction_message_text(compaction),
                at: Some(epoch_to_rfc3339(compaction.time.created)),
                parts: Vec::new(),
                model: compaction.model.as_ref().map(transcript_model),
                previous_model: None,
            },
            SessionMessage::Known(KnownMessage::Skill(skill)) => TranscriptMessage {
                id: Some(skill.id.clone()),
                role: "skill".to_string(),
                text: skill_message_text(skill),
                at: Some(epoch_to_rfc3339(skill.time.created)),
                parts: Vec::new(),
                model: None,
                previous_model: None,
            },
            SessionMessage::Known(KnownMessage::AgentSwitched(agent)) => TranscriptMessage {
                id: Some(agent.id.clone()),
                role: "agent-switched".to_string(),
                text: agent_switch_text(agent),
                at: Some(epoch_to_rfc3339(agent.time.created)),
                parts: Vec::new(),
                model: None,
                previous_model: None,
            },
            SessionMessage::Known(KnownMessage::LocationSwitched(location)) => TranscriptMessage {
                id: Some(location.id.clone()),
                role: "location-switched".to_string(),
                text: location_switch_text(location),
                at: Some(epoch_to_rfc3339(location.time.created)),
                parts: Vec::new(),
                model: None,
                previous_model: None,
            },
            SessionMessage::Known(KnownMessage::Idle(idle)) => TranscriptMessage {
                id: Some(idle.id.clone()),
                role: "idle".to_string(),
                text: idle_message_text(idle),
                at: Some(epoch_to_rfc3339(idle.time.created)),
                parts: Vec::new(),
                model: None,
                previous_model: None,
            },
            other => TranscriptMessage {
                id: other.id().map(str::to_string),
                role: other.kind().to_string(),
                text: String::new(),
                at: None,
                parts: Vec::new(),
                model: None,
                previous_model: None,
            },
        }
    })
}

/// Map a transcript message without requesting any live enrichment data.
///
/// This retains message content and structured tool/subagent state while
/// leaving live shell output and nested child messages absent.
pub(super) async fn transcript_message_fallback(
    client: &OpenCodeClient,
    message: &SessionMessage,
) -> TranscriptMessage {
    let active = ActiveSessions::default();
    transcript_message_with_enrichment(client, None, &active, message, 0, false).await
}

async fn assistant_transcript(
    client: &OpenCodeClient,
    location: Option<&str>,
    active: &ActiveSessions,
    assistant: &AssistantMessage,
    depth: usize,
    enrich: bool,
) -> TranscriptMessage {
    let mut text = String::new();
    let mut parts = Vec::new();
    for part in &assistant.content {
        match part {
            AssistantContent::Known(KnownContent::Text(text_part)) => {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&text_part.text);
                parts.push(TranscriptPart::Text {
                    text: text_part.text.clone(),
                });
            }
            AssistantContent::Known(KnownContent::Reasoning(reasoning)) => {
                if !reasoning.text.is_empty() {
                    parts.push(TranscriptPart::Reasoning {
                        text: reasoning.text.clone(),
                    });
                }
            }
            AssistantContent::Known(KnownContent::Tool(tool)) => {
                parts.push(
                    tool_transcript_part(
                        client,
                        location,
                        active,
                        &assistant.id,
                        tool,
                        depth,
                        enrich,
                    )
                    .await,
                );
            }
            AssistantContent::Unknown(_) => {}
        }
    }
    // Legacy flat text keeps the pre-parts markers for API consumers that do
    // not read structured parts.
    for part in &assistant.content {
        if let AssistantContent::Known(KnownContent::Tool(tool)) = part {
            text.push_str(&format!(
                "\n[tool {} — {}]",
                tool.name,
                tool_state_label(&tool.state)
            ));
        }
    }
    TranscriptMessage {
        id: Some(assistant.id.clone()),
        role: "assistant".to_string(),
        text,
        at: Some(epoch_to_rfc3339(assistant.time.created)),
        parts,
        model: Some(transcript_model(&assistant.model)),
        previous_model: None,
    }
}

fn transcript_model(model: &ModelRef) -> TranscriptModel {
    TranscriptModel {
        provider: model.provider_id.clone(),
        id: model.id.clone(),
        variant: model.variant.clone(),
    }
}

fn core_transcript_model(model: &ModelRef) -> CoreTranscriptModel {
    CoreTranscriptModel {
        provider: model.provider_id.clone(),
        id: model.id.clone(),
        variant: model.variant.clone(),
    }
}

fn model_from_core(model: &CoreTranscriptModel) -> TranscriptModel {
    TranscriptModel {
        provider: model.provider.clone(),
        id: model.id.clone(),
        variant: model.variant.clone(),
    }
}

fn model_switch_text(previous: Option<&TranscriptModel>, current: &TranscriptModel) -> String {
    match previous {
        Some(previous) => format!(
            "Model changed from {} to {}",
            previous.describe(),
            current.describe()
        ),
        None => format!("Model set to {}", current.describe()),
    }
}

fn stored_tool_part(tool: &TranscriptToolCall) -> TranscriptPart {
    TranscriptPart::Tool {
        id: tool.id.clone(),
        name: tool.name.clone(),
        status: tool.status.clone(),
        input: tool.input.clone(),
        output: tool.output.clone(),
        error: tool.error.clone(),
        exit: tool.exit.clone(),
        truncated: tool.output_truncated,
        output_ref: tool.output_ref.clone(),
    }
}

/// Map one persisted transcript entry into the fallback transcript DTO,
/// carrying model and model-switch metadata when the snapshot captured it and
/// reconstructing structured tool parts from stored tool calls.
pub(super) fn stored_transcript_message(entry: &TranscriptEntry) -> TranscriptMessage {
    let parts = if entry.tools.is_empty() {
        Vec::new()
    } else {
        let mut parts = Vec::new();
        if !entry.content.trim().is_empty() {
            parts.push(TranscriptPart::Text {
                text: entry.content.clone(),
            });
        }
        parts.extend(entry.tools.iter().map(stored_tool_part));
        parts
    };
    TranscriptMessage {
        id: None,
        role: entry.speaker.clone(),
        text: entry.content.clone(),
        at: Some(entry.at.to_rfc3339()),
        parts,
        model: entry.model.as_ref().map(model_from_core),
        previous_model: entry.previous_model.as_ref().map(model_from_core),
    }
}

/// Build the mirrored fallback transcript from every stored entry: raw
/// reasoning stays live-only, blank entries without tool calls are dropped, and
/// the remaining messages are sorted chronologically oldest-first.
pub(super) fn fallback_transcript_messages(entries: &[TranscriptEntry]) -> Vec<TranscriptMessage> {
    let mut messages: Vec<TranscriptMessage> = entries
        .iter()
        .filter(|entry| entry.speaker != "reasoning")
        .filter(|entry| {
            !entry.speaker.trim().is_empty()
                && (!entry.content.trim().is_empty() || !entry.tools.is_empty())
        })
        .map(stored_transcript_message)
        .filter(TranscriptMessage::is_renderable)
        .collect();
    messages.sort_by(|a, b| compare_transcript_timestamps(a.at.as_deref(), b.at.as_deref()));
    messages
}

/// Extracted tool state details, owned so they can cross await points.
struct ToolDetails {
    status: &'static str,
    input: Option<String>,
    input_value: Option<Value>,
    output: Option<String>,
    error: Option<String>,
    exit: Option<String>,
    shell_id: Option<String>,
    session_id: Option<String>,
}

fn tool_state_details(state: &ToolState) -> ToolDetails {
    match state {
        ToolState::Streaming { input } => ToolDetails {
            status: "streaming",
            input: non_empty(input.clone()),
            input_value: None,
            output: None,
            error: None,
            exit: None,
            shell_id: None,
            session_id: None,
        },
        ToolState::Running { input, metadata } => ToolDetails {
            status: "running",
            input: pretty_input(input),
            input_value: Some(input.clone()),
            output: None,
            error: None,
            exit: exit_from_metadata(metadata.as_ref()),
            shell_id: metadata_string(metadata.as_ref(), "shellID"),
            session_id: metadata_string(metadata.as_ref(), "sessionID"),
        },
        ToolState::Completed {
            input,
            content,
            metadata,
        } => ToolDetails {
            status: "completed",
            input: pretty_input(input),
            input_value: Some(input.clone()),
            output: content_text(content),
            error: None,
            exit: exit_from_metadata(metadata.as_ref()),
            shell_id: metadata_string(metadata.as_ref(), "shellID"),
            session_id: metadata_string(metadata.as_ref(), "sessionID"),
        },
        ToolState::Error {
            input,
            error,
            content,
            metadata,
        } => ToolDetails {
            status: "error",
            input: pretty_input(input),
            input_value: Some(input.clone()),
            output: content.as_deref().and_then(content_text),
            error: Some(structured_error_text(error)),
            exit: exit_from_metadata(metadata.as_ref()),
            shell_id: metadata_string(metadata.as_ref(), "shellID"),
            session_id: metadata_string(metadata.as_ref(), "sessionID"),
        },
    }
}

#[allow(clippy::too_many_arguments)]
async fn tool_transcript_part(
    client: &OpenCodeClient,
    location: Option<&str>,
    active: &ActiveSessions,
    message_id: &str,
    tool: &ToolPart,
    depth: usize,
    enrich: bool,
) -> TranscriptPart {
    if tool.name == "subagent" {
        return subagent_transcript_part(client, location, active, tool, depth, enrich).await;
    }
    let details = tool_state_details(&tool.state);
    let mut output = details.output;
    if enrich
        && details.status == "running"
        && let Some(shell_id) = details.shell_id.as_deref()
        && let Some(shell_output) = live_shell_output(client, shell_id, location).await
    {
        output = Some(shell_output);
    }
    TranscriptPart::Tool {
        id: tool.id.clone(),
        name: tool.name.clone(),
        status: details.status.to_string(),
        input: details.input,
        output,
        error: details.error,
        exit: details.exit,
        truncated: false,
        output_ref: Some(format!("opencode://message/{message_id}/tool/{}", tool.id)),
    }
}

async fn subagent_transcript_part(
    client: &OpenCodeClient,
    location: Option<&str>,
    active: &ActiveSessions,
    tool: &ToolPart,
    depth: usize,
    enrich: bool,
) -> TranscriptPart {
    let details = tool_state_details(&tool.state);
    let mut agent = None;
    let mut description = None;
    let mut prompt = None;
    let mut session_id = details.session_id.clone();
    if let Some(input) = details.input_value.as_ref() {
        agent = input_string(input, "agent");
        description = input_string(input, "description");
        prompt = input_string(input, "prompt");
        if session_id.is_none() {
            session_id = input_string(input, "sessionID");
        }
    }
    if session_id.is_none() {
        session_id = details
            .output
            .as_deref()
            .and_then(parse_subagent_session_id);
    }

    let mut transcript = Vec::new();
    let mut child_outcome = None;
    let mut child_error = None;
    let mut child_active = false;
    if enrich && let Some(child_id) = session_id.as_deref() {
        child_active = active.contains_key(child_id);
        if depth < MAX_TRANSCRIPT_DEPTH {
            let mut query = MessageListQuery {
                order: Some(ListOrder::Desc),
                ..Default::default()
            };
            let mut messages = Vec::new();
            let mut pages = 0;
            loop {
                let Ok(response) = client.list_messages(child_id, &query).await else {
                    break;
                };
                messages.extend(response.data);
                pages += 1;
                match response.cursor.next {
                    Some(cursor) if pages < MAX_CHILD_TRANSCRIPT_PAGES => {
                        query.cursor = Some(cursor);
                    }
                    _ => break,
                }
            }
            // OpenCode returns each page newest-first; pages follow their
            // next cursor toward older messages, so reversing the combined
            // list yields chronological order.
            messages.reverse();
            child_outcome = terminal_idle_outcome(&messages);
            child_error = terminal_idle_error(&messages);
            for child_message in &messages {
                transcript.push(
                    transcript_message_with_enrichment(
                        client,
                        location,
                        active,
                        child_message,
                        depth + 1,
                        enrich,
                    )
                    .await,
                );
            }
        }
    }

    let status = if details.status == "error" {
        "error".to_string()
    } else if session_id.is_some() {
        if child_active || matches!(details.status, "streaming" | "running") {
            "running".to_string()
        } else {
            match child_outcome {
                Some(MessageOutcome::Failed) => "error".to_string(),
                Some(_) => "completed".to_string(),
                None => details.status.to_string(),
            }
        }
    } else {
        details.status.to_string()
    };

    TranscriptPart::Subagent {
        id: tool.id.clone(),
        name: tool.name.clone(),
        status,
        agent,
        description,
        prompt,
        session_id,
        error: details.error.or(child_error),
        transcript,
    }
}

async fn live_shell_output(
    client: &OpenCodeClient,
    shell_id: &str,
    location: Option<&str>,
) -> Option<String> {
    let initial = client
        .get_shell_output(shell_id, 0, SHELL_OUTPUT_LIMIT, location)
        .await
        .ok()?;
    if initial.size <= SHELL_OUTPUT_LIMIT && initial.cursor >= initial.size && !initial.truncated {
        return non_empty(initial.output);
    }

    // The endpoint uses an absolute byte cursor. Read the end of the stream
    // once its total size is known instead of repeatedly showing the same
    // 1 MiB prefix while a shell is producing more output.
    let cursor = initial.size.saturating_sub(SHELL_OUTPUT_LIMIT);
    let tail = client
        .get_shell_output(shell_id, cursor, SHELL_OUTPUT_LIMIT, location)
        .await;
    let Ok(tail) = tail else {
        return non_empty(format!(
            "[... {} bytes omitted; unable to fetch shell output tail ...]\n{}",
            initial.size.saturating_sub(initial.cursor),
            initial.output
        ));
    };
    if tail.output.is_empty() {
        return Some("[... shell output tail was unavailable ...]".to_string());
    }
    let actual_start = tail.cursor.saturating_sub(tail.output.len() as u64);
    let mut output = String::new();
    if actual_start > 0 {
        output.push_str(&format!("[... {actual_start} bytes omitted ...]\n"));
    } else if initial.truncated {
        output.push_str("[... OpenCode reports omitted shell output ...]\n");
    }
    if tail.truncated {
        output.push_str("[... OpenCode reports additional truncation in the shell tail ...]\n");
    }
    output.push_str(&tail.output);
    if tail.cursor < tail.size {
        output.push_str(&format!(
            "\n[... {} newer bytes omitted ...]",
            tail.size - tail.cursor
        ));
    }
    non_empty(output)
}

/// True when any part of the shown transcript is still producing output.
/// Used to report `TranscriptData.live` so the UI polls only while needed.
pub(super) fn transcript_is_live(messages: &[TranscriptMessage]) -> bool {
    messages.iter().any(message_has_live_part)
}

fn message_has_live_part(message: &TranscriptMessage) -> bool {
    message.parts.iter().any(part_has_live)
}

fn part_has_live(part: &TranscriptPart) -> bool {
    match part {
        TranscriptPart::Tool { status, .. } => matches!(status.as_str(), "streaming" | "running"),
        TranscriptPart::Subagent {
            status, transcript, ..
        } => {
            matches!(status.as_str(), "streaming" | "running")
                || transcript.iter().any(message_has_live_part)
        }
        TranscriptPart::Text { .. } | TranscriptPart::Reasoning { .. } => false,
    }
}

fn tool_state_label(state: &ToolState) -> &'static str {
    match state {
        ToolState::Streaming { .. } => "streaming",
        ToolState::Running { .. } => "running",
        ToolState::Completed { .. } => "completed",
        ToolState::Error { .. } => "error",
    }
}

fn metadata_string(metadata: Option<&Value>, key: &str) -> Option<String> {
    metadata
        .and_then(Value::as_object)
        .and_then(|map| map.get(key))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn input_string(input: &Value, key: &str) -> Option<String> {
    metadata_string(Some(input), key)
}

fn parse_subagent_session_id(output: &str) -> Option<String> {
    let marker = "(sessionID: ";
    let start = output.find(marker)? + marker.len();
    let rest = &output[start..];
    let end = rest.find(')')?;
    let id = rest[..end].trim();
    (!id.is_empty()).then(|| id.to_string())
}

fn terminal_idle_outcome(messages: &[SessionMessage]) -> Option<MessageOutcome> {
    terminal_idle(messages).map(|idle| idle.outcome)
}

fn terminal_idle_error(messages: &[SessionMessage]) -> Option<String> {
    terminal_idle(messages)
        .and_then(|idle| idle.error.as_ref())
        .map(structured_error_text)
}

fn terminal_idle(
    messages: &[SessionMessage],
) -> Option<&unicron_opencode_client::types::message::IdleMessage> {
    messages.iter().rev().find_map(|message| match message {
        SessionMessage::Known(KnownMessage::Idle(idle)) => Some(idle),
        _ => None,
    })
}

fn idle_message_text(idle: &unicron_opencode_client::types::message::IdleMessage) -> String {
    match (idle.outcome, idle.error.as_ref()) {
        (MessageOutcome::Failed, Some(error)) => {
            format!("Run failed: {}", structured_error_text(error))
        }
        (MessageOutcome::Failed, None) => "Run failed".to_string(),
        (MessageOutcome::Succeeded, _) => "Run succeeded".to_string(),
        (MessageOutcome::Interrupted, _) => "Run interrupted".to_string(),
    }
}

fn pretty_input(input: &Value) -> Option<String> {
    if input.is_null() {
        return None;
    }
    Some(
        serde_json::to_string_pretty(input)
            .unwrap_or_else(|_| serde_json::to_string(input).unwrap_or_default()),
    )
}

fn content_text(content: &[Value]) -> Option<String> {
    let texts: Vec<&str> = content
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect();
    if texts.is_empty() {
        None
    } else {
        Some(texts.join("\n"))
    }
}

fn structured_error_text(error: &StructuredError) -> String {
    if error.message.is_empty() {
        error.kind.clone()
    } else {
        error.message.clone()
    }
}

fn non_empty(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

fn epoch_ms_to_datetime(epoch_ms: f64) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp_millis(epoch_ms as i64).unwrap_or_default()
}

fn epoch_to_rfc3339(epoch_ms: f64) -> String {
    epoch_ms_to_datetime(epoch_ms).to_rfc3339()
}

fn value_to_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string(other).unwrap_or_else(|_| other.to_string()),
    }
}

fn exit_from_metadata(metadata: Option<&Value>) -> Option<String> {
    let map = metadata?.as_object()?;
    for key in ["exit", "exitCode", "exit_code"] {
        if let Some(value) = map.get(key) {
            return Some(value_to_text(value));
        }
    }
    None
}

fn bounded_tool_text(value: Option<String>, max_chars: usize) -> Option<String> {
    let value = value.filter(|text| !text.is_empty())?;
    Some(sanitize_tool_text(&value, max_chars).0)
}

fn tool_input_text(input: &Value) -> Option<String> {
    if input.is_null() {
        return None;
    }
    match input {
        Value::String(text) => non_empty(text.clone()),
        other => Some(
            serde_json::to_string_pretty(other)
                .unwrap_or_else(|_| serde_json::to_string(other).unwrap_or_default()),
        ),
    }
}

fn tool_call_from_part(message_id: &str, tool: &ToolPart) -> TranscriptToolCall {
    let (status, input_value, output_value, error_value, metadata) = match &tool.state {
        ToolState::Streaming { input } => ("streaming", non_empty(input.clone()), None, None, None),
        ToolState::Running { input, metadata } => (
            "running",
            tool_input_text(input),
            None,
            None,
            metadata.as_ref(),
        ),
        ToolState::Completed {
            input,
            content,
            metadata,
        } => (
            "completed",
            tool_input_text(input),
            content_text(content),
            None,
            metadata.as_ref(),
        ),
        ToolState::Error {
            input,
            error,
            content,
            metadata,
        } => (
            "error",
            tool_input_text(input),
            content.as_deref().and_then(content_text),
            Some(structured_error_text(error)),
            metadata.as_ref(),
        ),
    };
    let (output, output_truncated) = match output_value {
        Some(text) => {
            let (bounded, truncated) = sanitize_tool_text(&text, TOOL_OUTPUT_MAX_CHARS);
            (Some(bounded), truncated)
        }
        None => (None, false),
    };
    let error = error_value.and_then(|text| bounded_tool_text(Some(text), TOOL_ERROR_MAX_CHARS));
    TranscriptToolCall {
        id: tool.id.clone(),
        name: tool.name.clone(),
        status: status.to_string(),
        input: input_value.and_then(|text| bounded_tool_text(Some(text), TOOL_INPUT_MAX_CHARS)),
        output,
        output_truncated,
        output_ref: Some(format!("opencode://message/{message_id}/tool/{}", tool.id)),
        exit: exit_from_metadata(metadata),
        error,
    }
}

fn shell_tool_status_label(status: ShellStatus) -> &'static str {
    match status {
        ShellStatus::Running => "running",
        ShellStatus::Exited => "completed",
        ShellStatus::Timeout => "timeout",
        ShellStatus::Killed => "killed",
    }
}

fn tool_call_from_shell(shell: &ShellMessage) -> TranscriptToolCall {
    let raw_output = shell.output.as_ref().map(|output| output.output.clone());
    let (output, mut truncated) = match raw_output {
        Some(text) => {
            let (bounded, truncated) = sanitize_tool_text(&text, TOOL_OUTPUT_MAX_CHARS);
            (Some(bounded), truncated)
        }
        None => (None, false),
    };
    if shell.output.as_ref().is_some_and(|output| output.truncated) {
        truncated = true;
    }
    TranscriptToolCall {
        id: shell.shell_id.clone(),
        name: "shell".to_string(),
        status: shell_tool_status_label(shell.status).to_string(),
        input: bounded_tool_text(Some(shell.command.clone()), TOOL_INPUT_MAX_CHARS),
        output,
        output_truncated: truncated,
        output_ref: Some(format!(
            "opencode://message/{}/shell/{}",
            shell.id, shell.shell_id
        )),
        exit: shell.exit.as_ref().map(value_to_text),
        error: None,
    }
}

/// Cap on the snapshot's dedicated ticket-context entry.
const TICKET_CONTEXT_MAX_CHARS: usize = 4_000;

fn ticket_has_meaningful_context(ticket: &Ticket) -> bool {
    ticket.intake.as_ref().is_some_and(|intake| {
        intake
            .goal
            .as_deref()
            .is_some_and(|goal| !goal.trim().is_empty())
            || !intake.constraints.is_empty()
            || !intake.acceptance.is_empty()
    }) || ticket
        .openspec
        .as_ref()
        .and_then(|link| link.proposal.as_deref())
        .is_some_and(|proposal| !proposal.trim().is_empty())
        || ticket
            .current_state_doc
            .as_deref()
            .is_some_and(|doc| !doc.trim().is_empty())
}

fn bounded_excerpt(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut excerpt: String = trimmed.chars().take(max_chars).collect();
    excerpt.push_str("\n[... excerpt truncated ...]");
    excerpt
}

/// Bounded ticket-context summary for the saved transcript's context entry.
pub(super) fn ticket_context_summary(ticket: &Ticket) -> Option<String> {
    if !ticket_has_meaningful_context(ticket) {
        return None;
    }
    let mut sections = vec![format!("Ticket: {} [{}]", ticket.title, ticket.status)];
    if let Some(change_id) = ticket
        .openspec
        .as_ref()
        .map(|link| link.change_id.as_str())
        .filter(|change_id| !change_id.trim().is_empty())
    {
        sections.push(format!("OpenSpec change: {change_id}"));
    }
    if let Some(intake) = &ticket.intake {
        let mut lines = Vec::new();
        if let Some(goal) = intake
            .goal
            .as_deref()
            .map(str::trim)
            .filter(|goal| !goal.is_empty())
        {
            lines.push(format!("Goal: {goal}"));
        }
        if !intake.constraints.is_empty() {
            lines.push(format!("Constraints: {}", intake.constraints.join("; ")));
        }
        if !intake.acceptance.is_empty() {
            lines.push(format!("Acceptance: {}", intake.acceptance.join("; ")));
        }
        if !lines.is_empty() {
            sections.push(format!("Intake:\n{}", lines.join("\n")));
        }
    }
    if let Some(proposal) = ticket
        .openspec
        .as_ref()
        .and_then(|link| link.proposal.as_deref())
        .map(str::trim)
        .filter(|proposal| !proposal.is_empty())
    {
        sections.push(format!(
            "Proposal excerpt:\n{}",
            bounded_excerpt(proposal, 1_200)
        ));
    }
    if let Some(current) = ticket
        .current_state_doc
        .as_deref()
        .map(str::trim)
        .filter(|doc| !doc.is_empty())
    {
        sections.push(format!(
            "Current state excerpt:\n{}",
            bounded_excerpt(current, 1_200)
        ));
    }
    let summary = sections.join("\n\n");
    let (bounded, _) = sanitize_tool_text(&summary, TICKET_CONTEXT_MAX_CHARS);
    Some(bounded)
}

/// The dedicated ticket-context transcript entry for a session snapshot.
pub(super) fn ticket_context_entry(
    ticket: &Ticket,
    opened_at: Option<chrono::DateTime<chrono::Utc>>,
    earliest_entry_at: Option<chrono::DateTime<chrono::Utc>>,
) -> Option<TranscriptEntry> {
    let content = ticket_context_summary(ticket)?;
    let at = match (opened_at, earliest_entry_at) {
        (Some(opened), Some(earliest)) => opened.min(earliest),
        (Some(opened), None) => opened,
        (None, Some(earliest)) => earliest,
        (None, None) => chrono::Utc::now(),
    };
    Some(TranscriptEntry {
        speaker: "context".to_string(),
        content,
        at,
        model: None,
        previous_model: None,
        tools: Vec::new(),
    })
}

/// Map one OpenCode message to its durable transcript mirror entry using the
/// message's own creation timestamp. Blank/unrenderable kinds and raw
/// reasoning are dropped; assistant tool/action summaries are retained as
/// `[tool <name> — <status>]` lines even when the assistant text is empty.
pub(super) fn store_entry(message: &SessionMessage) -> Option<TranscriptEntry> {
    let entry = match message {
        SessionMessage::Known(KnownMessage::User(user)) => TranscriptEntry {
            speaker: USER_SPEAKER.to_string(),
            content: user.text.clone(),
            at: epoch_ms_to_datetime(user.time.created),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        },
        SessionMessage::Known(KnownMessage::Assistant(assistant)) => {
            let mut text = assistant
                .content
                .iter()
                .filter_map(|part| match part {
                    AssistantContent::Known(KnownContent::Text(text_part)) => {
                        Some(text_part.text.clone())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            let text_blank = text.trim().is_empty();
            let mut tool_lines: Vec<String> = assistant
                .content
                .iter()
                .filter_map(|part| match part {
                    AssistantContent::Known(KnownContent::Tool(tool)) => Some(format!(
                        "[tool {} — {}]",
                        tool.name,
                        tool_state_label(&tool.state)
                    )),
                    _ => None,
                })
                .collect();
            if text_blank {
                text.clear();
                tool_lines.retain(|line| !line.trim().is_empty());
                text = tool_lines.join("\n");
            } else if !tool_lines.is_empty() {
                text.push('\n');
                text.push_str(&tool_lines.join("\n"));
            }
            let tools = assistant
                .content
                .iter()
                .filter_map(|part| match part {
                    AssistantContent::Known(KnownContent::Tool(tool)) => {
                        Some(tool_call_from_part(&assistant.id, tool))
                    }
                    _ => None,
                })
                .collect();
            TranscriptEntry {
                speaker: "assistant".to_string(),
                content: text,
                at: epoch_ms_to_datetime(assistant.time.created),
                model: Some(core_transcript_model(&assistant.model)),
                previous_model: None,
                tools,
            }
        }
        SessionMessage::Known(KnownMessage::ModelSwitched(switched)) => {
            let current = transcript_model(&switched.model);
            let previous = switched.previous.as_ref().map(transcript_model);
            TranscriptEntry {
                speaker: "model-switched".to_string(),
                content: model_switch_text(previous.as_ref(), &current),
                at: epoch_ms_to_datetime(switched.time.created),
                model: Some(core_transcript_model(&switched.model)),
                previous_model: switched.previous.as_ref().map(core_transcript_model),
                tools: Vec::new(),
            }
        }
        SessionMessage::Known(KnownMessage::System(system)) => TranscriptEntry {
            speaker: "system".to_string(),
            content: text_or_description(&system.text, system.description.as_deref()),
            at: epoch_ms_to_datetime(system.time.created),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        },
        SessionMessage::Known(KnownMessage::Synthetic(synthetic)) => TranscriptEntry {
            speaker: "synthetic".to_string(),
            content: text_or_description(&synthetic.text, synthetic.description.as_deref()),
            at: epoch_ms_to_datetime(synthetic.time.created),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        },
        SessionMessage::Known(KnownMessage::Shell(shell)) => TranscriptEntry {
            speaker: "shell".to_string(),
            content: shell_message_text(shell),
            at: epoch_ms_to_datetime(shell.time.created),
            model: None,
            previous_model: None,
            tools: vec![tool_call_from_shell(shell)],
        },
        SessionMessage::Known(KnownMessage::Compaction(compaction)) => TranscriptEntry {
            speaker: "compaction".to_string(),
            content: compaction_message_text(compaction),
            at: epoch_ms_to_datetime(compaction.time.created),
            model: compaction.model.as_ref().map(core_transcript_model),
            previous_model: None,
            tools: Vec::new(),
        },
        SessionMessage::Known(KnownMessage::Skill(skill)) => TranscriptEntry {
            speaker: "skill".to_string(),
            content: skill_message_text(skill),
            at: epoch_ms_to_datetime(skill.time.created),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        },
        SessionMessage::Known(KnownMessage::AgentSwitched(agent)) => TranscriptEntry {
            speaker: "agent-switched".to_string(),
            content: agent_switch_text(agent),
            at: epoch_ms_to_datetime(agent.time.created),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        },
        SessionMessage::Known(KnownMessage::LocationSwitched(location)) => TranscriptEntry {
            speaker: "location-switched".to_string(),
            content: location_switch_text(location),
            at: epoch_ms_to_datetime(location.time.created),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        },
        SessionMessage::Known(KnownMessage::Idle(idle)) => TranscriptEntry {
            speaker: "idle".to_string(),
            content: idle_message_text(idle),
            at: epoch_ms_to_datetime(idle.time.created),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        },
        _ => return None,
    };
    if entry.content.trim().is_empty() && entry.tools.is_empty() {
        return None;
    }
    Some(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transcript_model_describes_effort_with_default_fallback() {
        let model = TranscriptModel {
            provider: "litellm".to_string(),
            id: "deepseek-ai/DeepSeek-V4-Flash".to_string(),
            variant: None,
        };
        assert_eq!(model.model_ref(), "litellm/deepseek-ai/DeepSeek-V4-Flash");
        assert_eq!(model.effort(), "default");
        assert_eq!(
            model.describe(),
            "litellm/deepseek-ai/DeepSeek-V4-Flash (effort default)"
        );

        let low = TranscriptModel {
            variant: Some("low".to_string()),
            ..model
        };
        assert_eq!(low.effort(), "low");
        assert_eq!(
            low.describe(),
            "litellm/deepseek-ai/DeepSeek-V4-Flash (effort low)"
        );
    }

    #[test]
    fn store_entry_captures_assistant_model_and_model_switches() {
        let assistant: SessionMessage = serde_json::from_value(json!({
            "id": "msg_a_1",
            "type": "assistant",
            "time": {"created": 1700000001000i64},
            "agent": "stub",
            "model": {"providerID": "litellm", "id": "deepseek-ai/DeepSeek-V4-Flash"},
            "content": [{"type": "text", "text": "answered"}]
        }))
        .expect("assistant message");
        let stored = store_entry(&assistant).expect("assistant entry");
        assert_eq!(stored.speaker, "assistant");
        let model = stored.model.as_ref().expect("assistant model captured");
        assert_eq!(model.provider, "litellm");
        assert_eq!(model.id, "deepseek-ai/DeepSeek-V4-Flash");
        assert_eq!(model.variant, None, "missing variant stays absent");
        let dto = stored_transcript_message(&stored);
        assert_eq!(dto.role, "assistant");
        assert_eq!(dto.model.expect("fallback model").effort(), "default");

        let switched: SessionMessage = serde_json::from_value(json!({
            "id": "msg_switch_1",
            "type": "model-switched",
            "time": {"created": 1700000002000i64},
            "model": {"providerID": "litellm", "id": "deepseek-ai/DeepSeek-V4-Flash", "variant": "low"},
            "previous": {"providerID": "litellm", "id": "deepseek-ai/DeepSeek-V4-Flash", "variant": "default"}
        }))
        .expect("model switch message");
        let stored = store_entry(&switched).expect("model-switch entry");
        assert_eq!(stored.speaker, "model-switched");
        assert_eq!(
            stored.content,
            "Model changed from litellm/deepseek-ai/DeepSeek-V4-Flash (effort default) \
             to litellm/deepseek-ai/DeepSeek-V4-Flash (effort low)"
        );
        assert_eq!(
            stored.model.as_ref().and_then(|m| m.variant.as_deref()),
            Some("low")
        );
        assert_eq!(
            stored
                .previous_model
                .as_ref()
                .and_then(|m| m.variant.as_deref()),
            Some("default")
        );
        let dto = stored_transcript_message(&stored);
        assert_eq!(dto.role, "model-switched");
        assert_eq!(dto.model.expect("current").effort(), "low");
        assert_eq!(dto.previous_model.expect("previous").effort(), "default");

        let switched_without_previous: SessionMessage = serde_json::from_value(json!({
            "id": "msg_switch_2",
            "type": "model-switched",
            "time": {"created": 1700000003000i64},
            "model": {"providerID": "anthropic", "id": "claude-sonnet-4", "variant": "high"}
        }))
        .expect("model switch without previous");
        let stored = store_entry(&switched_without_previous).expect("model-switch entry");
        assert_eq!(
            stored.content,
            "Model set to anthropic/claude-sonnet-4 (effort high)"
        );
        assert!(stored.previous_model.is_none());
    }

    #[test]
    fn store_entry_uses_message_time_and_keeps_system_and_tool_summaries() {
        let system: SessionMessage = serde_json::from_value(json!({
            "type": "system",
            "id": "msg_sys_1",
            "time": {"created": 1700000001500i64},
            "text": "You are a careful engineer."
        }))
        .expect("system message");
        let stored = store_entry(&system).expect("system entry");
        assert_eq!(stored.speaker, "system");
        assert_eq!(stored.content, "You are a careful engineer.");
        assert_eq!(stored.at.timestamp_millis(), 1_700_000_001_500);

        let tool_only: SessionMessage = serde_json::from_value(json!({
            "type": "assistant",
            "id": "msg_tool_1",
            "time": {"created": 1700000002000i64},
            "agent": "stub",
            "model": {"providerID": "litellm", "id": "model-a", "variant": "high"},
            "content": [
                {"type": "reasoning", "text": "secret thinking"},
                {"type": "tool", "id": "call_1", "name": "shell",
                 "state": {"status": "completed", "input": {"command": "ls"},
                           "content": [{"type": "text", "text": "ok"}], "metadata": {}},
                 "time": {"created": 1700000002000i64}}
            ]
        }))
        .expect("tool-only assistant");
        let stored = store_entry(&tool_only).expect("tool-only assistant entry");
        assert_eq!(stored.speaker, "assistant");
        assert_eq!(stored.content, "[tool shell — completed]");
        assert!(!stored.content.contains("secret thinking"));
        assert_eq!(stored.at.timestamp_millis(), 1_700_000_002_000);
        assert_eq!(
            stored.model.as_ref().map(|model| model.effort()),
            Some("high")
        );

        let text_and_tool: SessionMessage = serde_json::from_value(json!({
            "type": "assistant",
            "id": "msg_tool_2",
            "time": {"created": 1700000003000i64},
            "agent": "stub",
            "model": {"providerID": "litellm", "id": "model-a"},
            "content": [
                {"type": "text", "text": "running checks"},
                {"type": "tool", "id": "call_2", "name": "read",
                 "state": {"status": "error", "input": {"path": "a"},
                           "error": {"type": "provider_error", "message": "boom"},
                           "metadata": {}},
                 "time": {"created": 1700000003000i64}}
            ]
        }))
        .expect("text and tool assistant");
        let stored = store_entry(&text_and_tool).expect("text and tool entry");
        assert_eq!(stored.content, "running checks\n[tool read — error]");

        // Reasoning-only assistant, blank user, and unknown messages are
        // unrenderable and dropped; raw reasoning is never mirrored.
        let reasoning_only: SessionMessage = serde_json::from_value(json!({
            "type": "assistant",
            "id": "msg_reason_1",
            "time": {"created": 1700000004000i64},
            "agent": "stub",
            "model": {"providerID": "litellm", "id": "model-a"},
            "content": [{"type": "reasoning", "text": "just thoughts"}]
        }))
        .expect("reasoning-only assistant");
        assert!(store_entry(&reasoning_only).is_none());
        let blank_user: SessionMessage = serde_json::from_value(json!({
            "type": "user",
            "id": "msg_blank",
            "time": {"created": 1700000005000i64},
            "text": "   "
        }))
        .expect("blank user");
        assert!(store_entry(&blank_user).is_none());
        let unknown: SessionMessage =
            serde_json::from_value(json!({"type": "mystery", "id": "msg_unknown"}))
                .expect("unknown message");
        assert!(store_entry(&unknown).is_none());
    }

    #[test]
    fn fallback_filters_reasoning_and_blanks_and_sorts_chronologically() {
        let entry = |speaker: &str, content: &str, epoch_ms: i64| TranscriptEntry {
            speaker: speaker.to_string(),
            content: content.to_string(),
            at: chrono::DateTime::from_timestamp_millis(epoch_ms).unwrap(),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        };
        let entries = vec![
            entry("assistant", "third", 1_700_000_003_000),
            entry("reasoning", "private", 1_700_000_001_500),
            entry("blank", "  ", 1_700_000_001_800),
            entry("user", "first", 1_700_000_001_000),
            entry("idle", "Run succeeded", 1_700_000_005_000),
            entry("assistant", "second", 1_700_000_002_000),
        ];
        let messages = fallback_transcript_messages(&entries);
        let contents: Vec<&str> = messages
            .iter()
            .map(|message| message.text.as_str())
            .collect();
        assert_eq!(contents, vec!["first", "second", "third", "Run succeeded"]);
        let roles: Vec<&str> = messages
            .iter()
            .map(|message| message.role.as_str())
            .collect();
        assert_eq!(roles, vec!["user", "assistant", "assistant", "idle"]);
        let timestamps: Vec<&str> = messages
            .iter()
            .map(|message| message.at.as_deref().unwrap())
            .collect();
        let mut sorted = timestamps.clone();
        sorted.sort();
        assert_eq!(timestamps, sorted);
    }

    #[test]
    fn store_entry_records_redacted_bounded_assistant_tool_calls() {
        let secret_output = format!(
            "head\n{}secret_token=ghp_abcdefghijklmnopqrstuvwxyz123456\n{}",
            "a".repeat(5_000),
            "z".repeat(5_000)
        );
        let assistant: SessionMessage = serde_json::from_value(json!({
            "type": "assistant",
            "id": "msg_tool_sec",
            "time": {"created": 1700000002000i64},
            "agent": "stub",
            "model": {"providerID": "litellm", "id": "model-a"},
            "content": [{
                "type": "tool",
                "id": "call_sec",
                "name": "bash",
                "state": {
                    "status": "completed",
                    "input": {
                        "command": "curl -H 'Authorization: Bearer topsecret' https://user:pass@example.com",
                        "api_key": "supersecret"
                    },
                    "content": [{"type": "text", "text": secret_output}],
                    "metadata": {"exitCode": 0}
                },
                "time": {"created": 1700000002000i64}
            }]
        }))
        .expect("assistant with secret tool");
        let stored = store_entry(&assistant).expect("assistant entry");
        assert_eq!(stored.tools.len(), 1);
        let tool = &stored.tools[0];
        assert_eq!(tool.id, "call_sec");
        assert_eq!(tool.name, "bash");
        assert_eq!(tool.status, "completed");
        assert_eq!(tool.exit.as_deref(), Some("0"));
        assert_eq!(
            tool.output_ref.as_deref(),
            Some("opencode://message/msg_tool_sec/tool/call_sec")
        );
        assert!(tool.output_truncated);
        let input = tool.input.as_deref().expect("bounded input");
        let output = tool.output.as_deref().expect("bounded output");
        assert!(input.contains("[REDACTED]"), "{input}");
        assert!(output.contains("characters omitted"), "{output}");
        for secret in [
            "topsecret",
            "supersecret",
            "user:pass",
            "ghp_abcdefghijklmnopqrstuvwxyz123456",
        ] {
            assert!(
                !input.contains(secret),
                "`{secret}` leaked in input: {input}"
            );
            assert!(
                !output.contains(secret),
                "`{secret}` leaked in output: {output}"
            );
            assert!(!stored.content.contains(secret), "leaked in content");
        }
        assert!(tool.output.as_deref().unwrap().chars().count() <= TOOL_OUTPUT_MAX_CHARS + 64);

        let dto = stored_transcript_message(&stored);
        let tool_parts: Vec<_> = dto
            .parts
            .iter()
            .filter(|part| matches!(part, TranscriptPart::Tool { .. }))
            .collect();
        assert_eq!(tool_parts.len(), 1);
        assert!(matches!(
            tool_parts[0],
            TranscriptPart::Tool {
                name,
                status,
                exit,
                truncated,
                output_ref,
                ..
            } if name == "bash"
                && status == "completed"
                && exit.as_deref() == Some("0")
                && *truncated
                && output_ref.as_deref()
                    == Some("opencode://message/msg_tool_sec/tool/call_sec")
        ));
    }

    #[test]
    fn store_entry_records_shell_tool_call_with_exit_and_truncation() {
        let long_output = format!("{}\n{}", "x".repeat(9_000), "tail");
        let shell: SessionMessage = serde_json::from_value(json!({
            "type": "shell",
            "id": "msg_shell_1",
            "time": {"created": 1700000004000i64},
            "shellID": "sh_1",
            "command": "echo MY_API_KEY=supersecretvalue",
            "status": "exited",
            "exit": 7,
            "output": {
                "output": long_output,
                "cursor": 9004,
                "size": 9004,
                "truncated": false
            }
        }))
        .expect("shell message");
        let stored = store_entry(&shell).expect("shell entry");
        assert_eq!(stored.speaker, "shell");
        assert!(stored.content.starts_with("$ echo MY_API_KEY="));
        assert!(
            !stored.content.contains("supersecretvalue"),
            "{:?}",
            stored.content
        );
        assert_eq!(stored.tools.len(), 1);
        let tool = &stored.tools[0];
        assert_eq!(tool.id, "sh_1");
        assert_eq!(tool.name, "shell");
        assert_eq!(tool.status, "completed");
        assert_eq!(tool.exit.as_deref(), Some("7"));
        assert!(tool.output_truncated);
        assert_eq!(
            tool.output_ref.as_deref(),
            Some("opencode://message/msg_shell_1/shell/sh_1")
        );
        let input = tool.input.as_deref().unwrap();
        let output = tool.output.as_deref().unwrap();
        assert!(input.contains("[REDACTED]"), "{input}");
        assert!(!input.contains("supersecretvalue"), "{input}");
        assert!(output.contains("characters omitted"), "{output}");
        assert!(tool.error.is_none());

        // OpenCode's own truncation flag is honored even when our cap did not
        // truncate the output.
        let short_truncated: SessionMessage = serde_json::from_value(json!({
            "type": "shell",
            "id": "msg_shell_2",
            "time": {"created": 1700000005000i64},
            "shellID": "sh_2",
            "command": "echo ok",
            "status": "timeout",
            "exit": null,
            "output": {"output": "partial", "cursor": 7, "size": 100, "truncated": true}
        }))
        .expect("truncated shell");
        let stored = store_entry(&short_truncated).expect("shell entry");
        let tool = &stored.tools[0];
        assert_eq!(tool.status, "timeout");
        assert_eq!(tool.output.as_deref(), Some("partial"));
        assert!(tool.output_truncated);
        assert!(tool.exit.is_none());
    }

    #[test]
    fn fallback_keeps_blank_tool_entries_and_reconstructs_tool_parts() {
        let entry = TranscriptEntry {
            speaker: "assistant".to_string(),
            content: "   ".to_string(),
            at: chrono::DateTime::from_timestamp_millis(1_700_000_003_000).unwrap(),
            model: None,
            previous_model: None,
            tools: vec![TranscriptToolCall {
                id: "call_1".to_string(),
                name: "read".to_string(),
                status: "completed".to_string(),
                input: Some("{\"path\": \"a\"}".to_string()),
                output: Some("file body".to_string()),
                output_truncated: true,
                output_ref: Some("opencode://message/msg_1/tool/call_1".to_string()),
                exit: Some("0".to_string()),
                error: None,
            }],
        };
        let messages = fallback_transcript_messages(&[entry]);
        assert_eq!(messages.len(), 1, "blank content with tools is kept");
        assert!(messages[0].text.trim().is_empty());
        let TranscriptPart::Tool {
            id,
            name,
            status,
            input,
            output,
            exit,
            truncated,
            output_ref,
            ..
        } = &messages[0].parts[0]
        else {
            panic!("expected reconstructed tool part");
        };
        assert_eq!(id, "call_1");
        assert_eq!(name, "read");
        assert_eq!(status, "completed");
        assert!(input.as_deref().is_some_and(|input| input.contains("path")));
        assert_eq!(output.as_deref(), Some("file body"));
        assert_eq!(exit.as_deref(), Some("0"));
        assert!(*truncated);
        assert_eq!(
            output_ref.as_deref(),
            Some("opencode://message/msg_1/tool/call_1")
        );
    }

    #[test]
    fn context_entry_summarizes_meaningful_ticket_context_and_skips_raw_tickets() {
        let raw = Ticket::new("raw ticket");
        assert!(ticket_context_entry(&raw, None, None).is_none());

        let mut ticket = Ticket::new("Ship widget");
        ticket.intake = Intake::from_parts(
            Some("ship the widget".to_string()),
            vec!["keep the old route".to_string()],
            vec!["widget persists".to_string()],
        );
        ticket.attach_openspec(
            "add-widget",
            "# Proposal\n\nINVEST: deliver the widget as one outcome",
            Vec::new(),
        );
        ticket.write_current_state_doc("# Current state\n\nwidgets are manual");
        let opened_at = chrono::DateTime::from_timestamp_millis(1_700_000_000_000).unwrap();
        let later = chrono::DateTime::from_timestamp_millis(1_700_000_009_000).unwrap();
        let context = ticket_context_entry(&ticket, Some(opened_at), Some(later))
            .expect("context entry for meaningful ticket");
        assert_eq!(context.speaker, "context");
        assert_eq!(context.at, opened_at, "context sits at opened_at");
        assert!(context.model.is_none());
        assert!(context.previous_model.is_none());
        assert!(context.tools.is_empty());
        for expected in [
            "Ship widget",
            "add-widget",
            "ship the widget",
            "keep the old route",
            "widget persists",
            "INVEST: deliver the widget",
            "widgets are manual",
        ] {
            assert!(
                context.content.contains(expected),
                "missing {expected:?}: {}",
                context.content
            );
        }
        assert!(context.content.chars().count() <= TICKET_CONTEXT_MAX_CHARS + 64);

        // Long excerpts stay bounded.
        let mut long = Ticket::new("Long context");
        long.write_current_state_doc("detail ".repeat(3_000));
        let context = ticket_context_entry(&long, None, Some(opened_at)).expect("context");
        assert!(context.content.chars().count() <= TICKET_CONTEXT_MAX_CHARS + 64);
        assert!(
            context.content.contains("excerpt truncated")
                || context.content.contains("characters omitted")
        );
        assert_eq!(
            context.at, opened_at,
            "falls back to earliest entry timestamp"
        );
    }

    #[test]
    fn blocked_info_maps_host_tool_list_and_legacy_request_fallback() {
        let plan = HostToolInstallRequest {
            tool: "zip".to_string(),
            package_manager: "apt-get".to_string(),
            packages: vec!["zip".to_string()],
            install_command: "sudo apt-get install -y --no-install-recommends zip".to_string(),
            requires_approval: true,
            sudo_required: true,
            reason: Some("needs sudo".to_string()),
        };
        let guidance =
            "unsupported host tool `ripgrep`: no known package mapping; install manually";
        let blocked_at = chrono::Utc::now();
        let list_block = BlockInfo {
            case: EscalationCase::HostToolInstallation,
            reason: "missing `zip` and `ripgrep`".to_string(),
            evidence: vec!["host-tool:zip".to_string(), "host-tool:ripgrep".to_string()],
            prior_status: Status::Verifying,
            blocked_at,
            host_tool: None,
            host_tools: vec![
                HostToolInstallItem::planned("zip", plan.clone()),
                HostToolInstallItem::manual("ripgrep", guidance),
            ],
        };
        let mapped = blocked_info(&list_block);
        assert!(mapped.host_tool.is_none());
        assert_eq!(mapped.host_tools.len(), 2);
        assert_eq!(mapped.host_tools[0].tool, "zip");
        let mapped_plan = mapped.host_tools[0].plan.as_ref().expect("planned item");
        assert_eq!(mapped_plan.tool, "zip");
        assert_eq!(mapped_plan.package_manager, "apt-get");
        assert_eq!(mapped_plan.packages, vec!["zip"]);
        assert_eq!(
            mapped_plan.install_command,
            "sudo apt-get install -y --no-install-recommends zip"
        );
        assert!(mapped_plan.requires_approval);
        assert!(mapped_plan.sudo_required);
        assert_eq!(mapped_plan.reason.as_deref(), Some("needs sudo"));
        assert!(mapped.host_tools[0].manual_guidance.is_none());
        assert_eq!(mapped.host_tools[1].tool, "ripgrep");
        assert!(mapped.host_tools[1].plan.is_none());
        assert_eq!(
            mapped.host_tools[1].manual_guidance.as_deref(),
            Some(guidance)
        );

        // Legacy single-request blocks still map the legacy field and
        // synthesize a one-item list for the list renderer.
        let legacy_block = BlockInfo {
            case: EscalationCase::HostToolInstallation,
            reason: "missing `zip`".to_string(),
            evidence: Vec::new(),
            prior_status: Status::Verifying,
            blocked_at,
            host_tool: Some(plan.clone()),
            host_tools: Vec::new(),
        };
        let legacy = blocked_info(&legacy_block);
        let legacy_request = legacy.host_tool.as_ref().expect("legacy host_tool");
        assert_eq!(legacy_request.tool, "zip");
        assert_eq!(legacy.host_tools.len(), 1);
        assert_eq!(legacy.host_tools[0].tool, "zip");
        assert_eq!(
            legacy.host_tools[0]
                .plan
                .as_ref()
                .map(|plan| plan.install_command.as_str()),
            Some("sudo apt-get install -y --no-install-recommends zip")
        );
        assert!(legacy.host_tools[0].manual_guidance.is_none());

        // Older BlockedInfo payloads without the new list still decode.
        let decoded: BlockedInfo = serde_json::from_value(json!({
            "case": "host_tool_installation",
            "case_label": "host tool installation",
            "reason": "missing `zip`",
            "evidence": [],
            "prior_status": "verifying",
            "blocked_at": blocked_at.to_rfc3339(),
            "host_tool": {
                "tool": "zip",
                "package_manager": "apt-get",
                "packages": ["zip"],
                "install_command": "sudo apt-get install -y --no-install-recommends zip",
                "requires_approval": true,
                "sudo_required": true
            }
        }))
        .expect("legacy blocked info payload");
        assert!(decoded.host_tools.is_empty());
        assert_eq!(decoded.host_tool.expect("legacy request").tool, "zip");
    }

    #[test]
    fn dto_mappers_mirror_suites_plans_lifecycle_and_audit_reuse() {
        let suite = unicron_core::test_support::passing_suite("12 passed");
        let dto = suite_result(&suite);
        assert_eq!(dto.status, "executed");
        assert_eq!(dto.evidence, suite.evidence);
        assert_eq!(dto.residual_risk, suite.residual_risk);

        let plan = unicron_core::test_support::passing_verification_plan(false);
        let plan_dto = verification_plan(&plan);
        assert_eq!(
            plan_dto.unit.as_ref().map(|unit| unit.command.as_str()),
            Some("cargo test --unit")
        );
        assert!(plan_dto.unit.as_ref().is_some_and(|unit| unit.runnable));
        assert!(plan_dto.e2e.is_none());
        assert_eq!(plan_dto.environment, plan.environment);

        let report = unicron_core::test_support::passing_lifecycle("add-login");
        let lifecycle_dto = lifecycle(&report);
        assert_eq!(lifecycle_dto.change_id, "add-login");
        assert!(lifecycle_dto.completed);
        assert!(lifecycle_dto.archived);
        assert_eq!(lifecycle_dto.specs_synced, vec!["demo-capability"]);
        assert_eq!(lifecycle_dto.branch.as_deref(), Some("main"));
        assert_eq!(lifecycle_dto.proofs_verified, vec!["add-login"]);
        assert!(lifecycle_dto.codegraph_updated);
        assert_eq!(lifecycle_dto.at, report.at.to_rfc3339());

        let mut audit = BestPracticesAudit::new(ActorRole::Implementer);
        audit.memory_version = Some("sha256:abc".to_string());
        audit.memory_path = Some(".unicron/memory/implementer.md".to_string());
        audit.memory_reused = true;
        audit.memory_rebuilt = false;
        let audit_dto = best_practices_audit(&audit);
        assert_eq!(audit_dto.memory_version.as_deref(), Some("sha256:abc"));
        assert_eq!(
            audit_dto.memory_path.as_deref(),
            Some(".unicron/memory/implementer.md")
        );
        assert!(audit_dto.memory_reused);
        assert!(!audit_dto.memory_rebuilt);
        assert_eq!(audit_dto.needed, None);
        assert_eq!(audit_dto.needfulness_reason, None);

        let mut skipped = BestPracticesAudit::new(ActorRole::PrivacyComplianceEngineer);
        skipped.outcome = StepOutcome::Skipped;
        skipped.needed = Some(false);
        skipped.needfulness_reason = Some("no privacy surface changed".to_string());
        let skipped_dto = best_practices_audit(&skipped);
        assert_eq!(skipped_dto.role, "privacy_compliance_engineer");
        assert_eq!(skipped_dto.outcome, "skipped");
        assert_eq!(skipped_dto.needed, Some(false));
        assert_eq!(
            skipped_dto.needfulness_reason.as_deref(),
            Some("no privacy surface changed")
        );

        skipped.outcome = StepOutcome::Completed;
        skipped.needed = Some(true);
        skipped.needfulness_reason = None;
        let needed_dto = best_practices_audit(&skipped);
        assert_eq!(needed_dto.outcome, "completed");
        assert_eq!(needed_dto.needed, Some(true));
        assert_eq!(needed_dto.needfulness_reason, None);
    }

    #[test]
    fn slugify_lowercases_and_collapses_separator_runs() {
        assert_eq!(slugify_title("Add Cookie Login"), "add-cookie-login");
        assert_eq!(
            slugify_title("  Add   Cookie -- Login!!  "),
            "add-cookie-login",
            "runs of separators collapse to one dash, edges trimmed"
        );
        assert_eq!(slugify_title("already-kebab"), "already-kebab");
        assert_eq!(slugify_title("v2: reload & retry"), "v2-reload-retry");
        // Non-ASCII is separator material: the slug keeps the ASCII skeleton.
        assert_eq!(slugify_title("Übercoole Idee"), "bercoole-idee");
    }

    #[test]
    fn slugify_caps_the_length_and_never_ends_with_a_dash() {
        assert_eq!(
            slugify_title(&"b".repeat(80)),
            "b".repeat(DERIVED_CHANGE_ID_MAX_LEN),
        );
        // A separator run caught by the cap is trimmed away, not left dangling.
        assert_eq!(
            slugify_title(&format!(
                "{} tail",
                "b".repeat(DERIVED_CHANGE_ID_MAX_LEN - 1)
            )),
            "b".repeat(DERIVED_CHANGE_ID_MAX_LEN - 1),
        );
    }

    #[test]
    fn slugify_falls_back_when_nothing_alphanumeric_survives() {
        for title in ["!!!", "___", "🙂", ""] {
            assert_eq!(slugify_title(title), DERIVED_CHANGE_ID_FALLBACK, "{title}");
        }
    }

    #[test]
    fn slugs_always_pass_valid_change_id() {
        for title in [
            "!!!",
            "Add Cookie Login",
            "Übercoole Idee",
            "a/b/c",
            "..dot-dot",
            ".hidden",
            "back\\slash",
            &"x".repeat(200),
        ] {
            let slug = slugify_title(title);
            assert!(
                valid_change_id(&slug).is_ok(),
                "`{title}` slugified to `{slug}`"
            );
        }
    }

    #[test]
    fn next_free_change_id_suffixes_on_collision() {
        let mut taken = HashSet::new();
        assert_eq!(next_free_change_id("idea", &taken), "idea");
        taken.insert("idea".to_string());
        assert_eq!(next_free_change_id("idea", &taken), "idea-2");
        taken.insert("idea-2".to_string());
        taken.insert("idea-3".to_string());
        assert_eq!(next_free_change_id("idea", &taken), "idea-4");
    }
}
