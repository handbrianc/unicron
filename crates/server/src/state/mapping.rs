//! Slug and DTO mapping helpers: the spellings between the domain enums and
//! the wire/board (serde snake_case slugs, transcript rendering).

use std::collections::HashSet;
use std::path::Path;

use futures_util::future::BoxFuture;
use serde_json::Value;
use unicron_core::{
    ActorRole, BlockInfo, EscalationCase, GateKind, Intake, IntentProofResult, Status, SuiteResult,
    TranscriptEntry, TranscriptModel as CoreTranscriptModel, USER_SPEAKER, VerifiedClaim,
};
use unicron_opencode_client::types::message::{
    AssistantContent, AssistantMessage, KnownContent, KnownMessage, MessageOutcome, SessionMessage,
    StructuredError, ToolPart, ToolState,
};
use unicron_opencode_client::types::session::{ListOrder, MessageListQuery, ModelRef};
use unicron_opencode_client::{ActiveSessions, OpenCodeClient};

use crate::dto::{
    BlockedInfo, IntakeInfo, IntentClaimDto, IntentProofDto, MutationError, ProofArtifactDto,
    SuiteResultDto, TranscriptMessage, TranscriptModel, TranscriptPart,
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

/// Cap on nested subagent transcript resolution: one level of child, plus
/// deeper children if an agent recursively delegates, without unbounded reads.
const MAX_TRANSCRIPT_DEPTH: usize = 2;

/// Byte cap for one live shell-output read (the server's own background shell
/// helper uses the same 1 MiB cap).
const SHELL_OUTPUT_LIMIT: u64 = 1_048_576;

/// Maximum number of child transcript pages embedded in the board response.
const MAX_CHILD_TRANSCRIPT_PAGES: usize = 50;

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
                    tool_transcript_part(client, location, active, tool, depth, enrich).await,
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

/// Map one persisted transcript entry into the fallback transcript DTO,
/// carrying model and model-switch metadata when the snapshot captured it.
pub(super) fn stored_transcript_message(entry: &TranscriptEntry) -> TranscriptMessage {
    TranscriptMessage {
        id: None,
        role: entry.speaker.clone(),
        text: entry.content.clone(),
        at: Some(entry.at.to_rfc3339()),
        parts: Vec::new(),
        model: entry.model.as_ref().map(model_from_core),
        previous_model: entry.previous_model.as_ref().map(model_from_core),
    }
}

/// Extracted tool state details, owned so they can cross await points.
struct ToolDetails {
    status: &'static str,
    input: Option<String>,
    input_value: Option<Value>,
    output: Option<String>,
    error: Option<String>,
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
            shell_id: None,
            session_id: None,
        },
        ToolState::Running { input, metadata } => ToolDetails {
            status: "running",
            input: pretty_input(input),
            input_value: Some(input.clone()),
            output: None,
            error: None,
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
            shell_id: metadata_string(metadata.as_ref(), "shellID"),
            session_id: metadata_string(metadata.as_ref(), "sessionID"),
        },
    }
}

async fn tool_transcript_part(
    client: &OpenCodeClient,
    location: Option<&str>,
    active: &ActiveSessions,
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
    let (speaker, content, model, previous_model) = match message {
        SessionMessage::Known(KnownMessage::User(user)) => {
            (USER_SPEAKER, user.text.clone(), None, None)
        }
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
            (
                "assistant",
                text,
                Some(core_transcript_model(&assistant.model)),
                None,
            )
        }
        SessionMessage::Known(KnownMessage::ModelSwitched(switched)) => {
            let current = transcript_model(&switched.model);
            let previous = switched.previous.as_ref().map(transcript_model);
            (
                "model-switched",
                model_switch_text(previous.as_ref(), &current),
                Some(core_transcript_model(&switched.model)),
                switched.previous.as_ref().map(core_transcript_model),
            )
        }
        _ => return None,
    };
    Some(TranscriptEntry {
        speaker: speaker.to_string(),
        content,
        at: unicron_core::time::now(),
        model,
        previous_model,
    })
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
