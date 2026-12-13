//! Slug and DTO mapping helpers: the spellings between the domain enums and
//! the wire/board (serde snake_case slugs, transcript rendering).

use std::path::Path;

use unicron_core::{
    ActorRole, BlockInfo, EscalationCase, GateKind, Status, SuiteResult, TranscriptEntry,
    USER_SPEAKER,
};
use unicron_opencode_client::types::message::{
    AssistantContent, KnownContent, KnownMessage, SessionMessage, ToolState,
};

use crate::dto::{BlockedInfo, MutationError, SuiteResultDto, TranscriptMessage};

pub(super) fn blocked_info(blocked: &BlockInfo) -> BlockedInfo {
    BlockedInfo {
        case: case_slug(blocked.case).to_string(),
        case_label: blocked.case.label().to_string(),
        reason: blocked.reason.clone(),
        evidence: blocked.evidence.clone(),
        prior_status: blocked.prior_status.to_string(),
        blocked_at: blocked.blocked_at.to_rfc3339(),
    }
}

/// One suite's wire result (record-test-results D1): the verifier's
/// attestation, mirrored verbatim.
pub(super) fn suite_result(suite: &SuiteResult) -> SuiteResultDto {
    SuiteResultDto {
        passed: suite.passed,
        summary: suite.summary.clone(),
        output_ref: suite.output_ref.clone(),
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

/// Map one OpenCode message into a transcript entry.
pub(super) fn transcript_message(message: &SessionMessage) -> TranscriptMessage {
    match message {
        SessionMessage::Known(KnownMessage::User(user)) => TranscriptMessage {
            id: Some(user.id.clone()),
            role: USER_SPEAKER.to_string(),
            text: user.text.clone(),
            at: Some(epoch_to_rfc3339(user.time.created)),
        },
        SessionMessage::Known(KnownMessage::Assistant(assistant)) => {
            let mut text = String::new();
            for part in &assistant.content {
                let AssistantContent::Known(KnownContent::Text(text_part)) = part else {
                    continue;
                };
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&text_part.text);
            }
            for part in &assistant.content {
                let AssistantContent::Known(KnownContent::Tool(tool)) = part else {
                    continue;
                };
                text.push_str(&format!(
                    "\n[tool {} — {}]",
                    tool.name,
                    tool_state_label(&tool.state)
                ));
            }
            TranscriptMessage {
                id: Some(assistant.id.clone()),
                role: "assistant".to_string(),
                text,
                at: Some(epoch_to_rfc3339(assistant.time.created)),
            }
        }
        other => TranscriptMessage {
            id: other.id().map(str::to_string),
            role: other.kind().to_string(),
            text: String::new(),
            at: None,
        },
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

fn epoch_to_rfc3339(epoch_ms: f64) -> String {
    chrono::DateTime::from_timestamp_millis(epoch_ms as i64)
        .unwrap_or_default()
        .to_rfc3339()
}

/// Best-effort transcript mirror entry for the store (user/assistant text
/// only; the full history lives in OpenCode). The caller owns the session id
/// the entry is keyed under — a message's own id is a message id, not a
/// session id.
pub(super) fn store_entry(message: &SessionMessage) -> Option<TranscriptEntry> {
    let (speaker, content) = match message {
        SessionMessage::Known(KnownMessage::User(user)) => (USER_SPEAKER, user.text.clone()),
        SessionMessage::Known(KnownMessage::Assistant(assistant)) => {
            let text = assistant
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
            if text.is_empty() {
                return None;
            }
            ("assistant", text)
        }
        _ => return None,
    };
    Some(TranscriptEntry {
        speaker: speaker.to_string(),
        content,
        at: unicron_core::time::now(),
    })
}
