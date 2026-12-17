//! Slug and DTO mapping helpers: the spellings between the domain enums and
//! the wire/board (serde snake_case slugs, transcript rendering).

use std::collections::HashSet;
use std::path::Path;

use unicron_core::{
    ActorRole, BlockInfo, EscalationCase, GateKind, Intake, IntentProofResult, Status, SuiteResult,
    TranscriptEntry, USER_SPEAKER, VerifiedClaim,
};
use unicron_opencode_client::types::message::{
    AssistantContent, KnownContent, KnownMessage, SessionMessage, ToolState,
};

use crate::dto::{
    BlockedInfo, IntakeInfo, IntentClaimDto, IntentProofDto, MutationError, ProofArtifactDto,
    SuiteResultDto, TranscriptMessage,
};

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
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
