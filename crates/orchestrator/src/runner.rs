//! Role runner (task 6.2): the observer-pattern worker.
//!
//! Consume a work trigger → open an OpenCode session with the role's agent
//! definition and configured model → deliver the ticket's proposal and
//! documentation as context → read the transcript → publish the step's result
//! events (audit + board fan-out), advancing the pipeline and delegating to
//! the next role when the step completes.
//!
//! # Needfulness-first turn and project memory
//!
//! Immediately after the session opens, every role step delivers a tool-free
//! needfulness turn asking the agent whether working its role's goal to
//! conclusion adds valuable outcomes worth the time and tokens for the ticket.
//! A `unicron-needfulness: needed` answer proceeds; `not-needed: <reason>`
//! yields a skipped outcome without any memory or task prompt. An errored run
//! or missing/malformed marker fails the step with a `needfulness_*` stage.
//!
//! After a needed decision, a non-empty bestpractices library and validated
//! sidecar `bundles.json` manifest are resolved for the run (via
//! [`RunnerOptions::bestpractices_provider`] when configured, else the static
//! [`RunnerOptions::library`] and [`RunnerOptions::bundles`] fallback). The
//! shared schema 2 base memory `.unicron/memory/base.md` and role overlay
//! `.unicron/memory/<role>.md` are reused when their fingerprint, scope,
//! metadata, markers, body digests, and base digest match; otherwise they are
//! built deterministically from the manifest's universal and role bundles and
//! written atomically before the task prompt. No LLM document/piece selection
//! turns or selection-model switches run: the whole step uses the configured
//! task model. Memory application is skipped with a recorded reason when no
//! library is configured or it is empty.
//!
//! # Prompt economy
//!
//! The task prompt always carries the full ticket context once (deduplicated
//! artifacts) plus the applied base + role project-memory guardrails, kept
//! piece ids, optional bounded lookup-library path, and compact compliance
//! report request. Task prompts carry concise stable operating rules (pinned
//! versions, single-default decisions, no re-deriving context, bounded
//! environment probes, batching shell/build/test actions, avoiding redundant
//! workflow-guide reads and duplicate build/test runs, CodeGraph scope with
//! direct-read fallback, byte-check tools, repository-only evidence), with
//! planner prompts pinning exact versions in `design.md` for downstream roles.
//! Role-invariant verdict protocol and operating rules form a stable leading
//! prefix before dynamic guardrails, preflight summary, ticket context, and
//! step asks. Planner/role asks state non-overlapping ownership boundaries and
//! single-owner task annotations.
//!
//! # Step outcomes and the verdict protocol
//!
//! The baseline runner judges what it can observe mechanically: a step is
//! completed only when the run itself finished cleanly (the transcript's
//! terminal idle marker reports no failure) and the last assistant message
//! carries an explicit verdict line (see [`VERDICT_PREFIX`]). An errored or
//! interrupted run, a transcript with no assistant message, and an assistant
//! message without a verdict line are all failed steps (honest-step-
//! completion D1/D2) — they feed the [`EscalationEngine`] like any failure.
//! The runner parses the last such line of the last assistant message and
//! passes the verdict to the engine; a verdict line wrapped in one matching
//! pair of inline-code backticks is normalized before parsing. The planner's
//! `ok` may name the change it drafted (`unicron-verdict: ok: <change-id>`),
//! which the runner attaches to the ticket before the advance attempt
//! (D3–D5).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use tracing::{debug, info, warn};
use unicron_config::{
    BestPracticesProvider, BundleManifest, MemoryPiece, PROJECT_MEMORY_SCHEMA,
    ProjectMemoryMetadata, Role, SessionScope, SidecarContext, SidecarLibrary, base_memory_path,
    body_sha256, materialize_lookup_library, memory_path, read_base_project_memory,
    read_project_memory, render_memory_body, write_project_memory,
};
use unicron_core::{
    ActionOutcome, Actor, ActorRole, AttestationWarning, AttestationWarningKind,
    BestPracticesAudit, BrowserVerification, CompactAttestation, DEFAULT_FAILURE_THRESHOLD,
    DomainEvent, EnvironmentPreflight, EventKind, GateKind, GateResult, GatewayError,
    HostToolInstallItem, Intake, IntentProofResult, KeptPieceAudit, LifecycleReport,
    OmittedPieceAudit, PracticeAttestation, PracticeAttestationStatus, QaAdherence,
    RuleBasedGateDecider, SessionGateway, SessionHandle, SessionRequest, Status, StepOutcome,
    StorageError, Ticket, TicketId, TicketRepository, TranscriptEntry, TransitionError,
    TurnLatencySummary, WorkQueue, WorkTrigger, apply_change_artifacts, change_ids_on_disk,
    check_definition_of_done_without_lifecycle, escalate, machine, proposal_awaiting_approval,
    read_change_artifacts, read_environment_preflight, read_environment_preflight_detailed,
    read_project_preflight, read_test_results, read_verification_plan, valid_change_id,
    validate_host_tool_name, write_project_preflight,
};

use crate::engine::{EscalationEngine, OutcomeKind, RoleOutcome};
use crate::error::OrchestrationError;
use crate::fanout::EventFanout;
use crate::gateway::{SPEAKER_IDLE, run_marker_failure};
use crate::models::{RoleModels, config_role};
use unicron_core::ports::StoredSession;

/// Prefix of the machine-readable verdict line an agent ends its final
/// message with (see the module docs for the grammar).
pub const VERDICT_PREFIX: &str = "unicron-verdict:";

/// Prefix of the machine-readable needfulness answer line the role agent
/// answers the tool-free needfulness turn with.
pub const NEEDFULNESS_PREFIX: &str = "unicron-needfulness:";

/// Prefix of the per-piece bestpractices attestation lines required in a
/// role's final assistant message (audit-factory-runs design D4).
pub const PRACTICE_PREFIX: &str = "unicron-practice:";

/// Prefix of the verifier QA adherence line required for verifier steps in
/// `verifying`.
pub const QA_PREFIX: &str = "unicron-qa:";

/// The actor name recorded in the audit trail when a step's outcome carries
/// no session id (the gateway never opened one): one spelling for every
/// fallback site.
pub const NO_SESSION_ACTOR: &str = "no-session";
const MAX_VERIFIER_REQUEST_BYTES: usize = 64 * 1024;
const MAX_VERIFIER_RESPONSE_BYTES: usize = 1024 * 1024;
const VERIFIER_SOCKET_TIMEOUT: Duration = Duration::from_secs(125);
const PRE_SAVE_SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(30);

/// Verifies one change's Lean intent proof through the isolated verifier
/// worker's private Unix socket. Blocking; callers run it off Tokio executor
/// threads. Shared by the runner's verifier completion and the server's
/// post-Done project lifecycle.
pub fn verify_intent_proof_over_socket(
    socket_path: &Path,
    project_root: &Path,
    change_id: &str,
) -> IntentProofResult {
    #[cfg(unix)]
    {
        let failed = |error: String| IntentProofResult::failed(change_id, error);
        let mut stream = match UnixStream::connect(socket_path) {
            Ok(stream) => stream,
            Err(error) => {
                return failed(format!(
                    "isolated intent proof verifier is unavailable: {error}"
                ));
            }
        };
        let _ = stream.set_read_timeout(Some(VERIFIER_SOCKET_TIMEOUT));
        let _ = stream.set_write_timeout(Some(VERIFIER_SOCKET_TIMEOUT));
        let request = serde_json::json!({
            "project_root": project_root.to_string_lossy(),
            "change_id": change_id,
        });
        let request = match serde_json::to_vec(&request) {
            Ok(request) if request.len() <= MAX_VERIFIER_REQUEST_BYTES => request,
            Ok(_) => return failed("intent proof verifier request exceeded size limit".into()),
            Err(error) => return failed(format!("could not encode verifier request: {error}")),
        };
        if let Err(error) = stream
            .write_all(&(request.len() as u32).to_be_bytes())
            .and_then(|_| stream.write_all(&request))
        {
            return failed(format!(
                "could not send intent proof verifier request: {error}"
            ));
        }
        let mut response_length = [0; 4];
        if let Err(error) = stream.read_exact(&mut response_length) {
            return failed(format!(
                "could not read intent proof verifier response: {error}"
            ));
        }
        let response_length = u32::from_be_bytes(response_length) as usize;
        if response_length > MAX_VERIFIER_RESPONSE_BYTES {
            return failed("intent proof verifier response exceeded size limit".into());
        }
        let mut response = vec![0; response_length];
        if let Err(error) = stream.read_exact(&mut response) {
            return failed(format!(
                "could not read intent proof verifier response: {error}"
            ));
        }
        serde_json::from_slice(&response)
            .unwrap_or_else(|error| failed(format!("invalid verifier response: {error}")))
    }
    #[cfg(not(unix))]
    {
        let _ = (socket_path, project_root);
        IntentProofResult::failed(
            change_id,
            "isolated intent proof verifier requires a Unix runtime",
        )
    }
}

/// The verdict an agent reported for its step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// An explicit `ok`. The planner's `ok` may name the OpenSpec change it
    /// drafted (`unicron-verdict: ok: <change-id>`); every other role's
    /// detail is ignored by the runner.
    Completed { change_id: Option<String> },
    /// `unicron-verdict: failed: <summary>`
    Failed { summary: String },
    /// `unicron-verdict: failing-tests: <summary>` (verifier)
    FailingTests { summary: String },
    /// `unicron-verdict: contradictory-requirements: <reason>` (gatekeeper)
    ContradictoryRequirements { reason: String },
    /// `unicron-verdict: host-tool-missing: <tool>`: a required host tool is
    /// unavailable, so the runner asks the host bridge to provide it.
    HostToolMissing { tool: String },
}

/// The role agent's answer to the needfulness-first turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NeedfulnessDecision {
    /// `unicron-needfulness: needed`
    Needed,
    /// `unicron-needfulness: not-needed: <reason>`
    NotNeeded { reason: String },
}

/// Parses the needfulness answer out of the transcript slice after the
/// needfulness prompt. The terminal idle marker decides a failed run first
/// (as for verdicts), then the last assistant message's
/// `unicron-needfulness:` line. Missing assistant messages, missing markers,
/// and malformed answers are all errors.
pub fn parse_needfulness(transcript: &[TranscriptEntry]) -> Result<NeedfulnessDecision, String> {
    if let Some(failure) = transcript
        .iter()
        .rev()
        .find(|entry| entry.speaker == SPEAKER_IDLE)
        .and_then(|entry| run_marker_failure(&entry.content))
    {
        return Err(format!("run errored: {failure}"));
    }
    let Some(entry) = transcript
        .iter()
        .rev()
        .find(|entry| entry.speaker == "assistant")
    else {
        return Err("the transcript has no assistant message".to_string());
    };
    let Some(line) = entry
        .content
        .lines()
        .rev()
        .find(|line| normalize_verdict_line(line).starts_with(NEEDFULNESS_PREFIX))
    else {
        return Err("the assistant message has no unicron-needfulness line".to_string());
    };
    let normalized = normalize_verdict_line(line);
    let rest = normalized
        .strip_prefix(NEEDFULNESS_PREFIX)
        .unwrap_or_default()
        .trim();
    let (head, detail) = match rest.split_once(':') {
        Some((head, detail)) => (head.trim(), Some(detail.trim())),
        None => (rest, None),
    };
    if head.eq_ignore_ascii_case("needed") {
        if detail.is_some() {
            return Err(format!(
                "malformed unicron-needfulness answer (needed takes no detail): {normalized}"
            ));
        }
        return Ok(NeedfulnessDecision::Needed);
    }
    if head.eq_ignore_ascii_case("not-needed") {
        let reason = detail
            .filter(|reason| !reason.is_empty())
            .unwrap_or("agent reported the ticket is not needed for its role")
            .to_string();
        return Ok(NeedfulnessDecision::NotNeeded { reason });
    }
    Err(format!(
        "the unicron-needfulness answer was not recognized: {normalized}"
    ))
}

/// Parses the step's verdict out of a transcript: the run's terminal idle
/// marker decides first — an errored or interrupted run is a failed step
/// whatever any assistant message said before it (honest-step-completion
/// D1) — then the last verdict line of the last assistant message. No
/// assistant message, no verdict line, and an unrecognized marker are all
/// failed steps too (D2): a finished-but-silent run is a protocol violation,
/// and the escalation engine is the existing handler for that.
pub fn parse_verdict(transcript: &[TranscriptEntry]) -> Verdict {
    parse_verdict_with_origin(transcript).0
}

/// Parses the verdict together with its failure provenance: the bool is true
/// only when the transcript carried an explicit agent-authored
/// `unicron-verdict: failed:` line. Runtime markers (errored/interrupted
/// runs), missing assistant messages, missing verdict lines, and
/// unknown/malformed markers all produce a failed verdict with `false`, so
/// callers can tell a review refusal apart from a runtime/protocol failure.
pub(crate) fn parse_verdict_with_origin(transcript: &[TranscriptEntry]) -> (Verdict, bool) {
    if let Some(failure) = transcript
        .iter()
        .rev()
        .find(|entry| entry.speaker == SPEAKER_IDLE)
        .and_then(|entry| run_marker_failure(&entry.content))
    {
        return (
            Verdict::Failed {
                summary: format!("run errored: {failure}"),
            },
            false,
        );
    }
    let Some(entry) = transcript
        .iter()
        .rev()
        .find(|entry| entry.speaker == "assistant")
    else {
        return (
            Verdict::Failed {
                summary: "the transcript has no assistant message".to_string(),
            },
            false,
        );
    };
    let Some(line) = entry
        .content
        .lines()
        .rev()
        .find(|line| normalize_verdict_line(line).starts_with(VERDICT_PREFIX))
    else {
        return (
            Verdict::Failed {
                summary: "the final assistant message has no verdict line".to_string(),
            },
            false,
        );
    };
    match parse_verdict_line(line) {
        Some(Verdict::Failed { summary }) => (Verdict::Failed { summary }, true),
        Some(verdict) => (verdict, false),
        None => {
            debug!(line, "unrecognized verdict marker counts as a failure");
            (
                Verdict::Failed {
                    summary: "the verdict line was not recognized".to_string(),
                },
                false,
            )
        }
    }
}

/// Normalizes a verdict line for parsing: trims surrounding whitespace and
/// strips one matching pair of inline-code backticks (and any whitespace just
/// inside them). Anything else is left intact, so unrecognized markers and
/// non-verdict lines still fail parsing.
fn normalize_verdict_line(line: &str) -> &str {
    let trimmed = line.trim();
    trimmed
        .strip_prefix('`')
        .and_then(|rest| rest.strip_suffix('`'))
        .map(str::trim)
        .unwrap_or(trimmed)
}

fn parse_verdict_line(line: &str) -> Option<Verdict> {
    let rest = normalize_verdict_line(line)
        .strip_prefix(VERDICT_PREFIX)?
        .trim();
    let (head, detail) = match rest.split_once(':') {
        Some((head, detail)) => (head.trim(), detail.trim()),
        None => (rest, ""),
    };
    let detail = (!detail.is_empty()).then(|| detail.to_string());
    match head {
        "ok" => Some(Verdict::Completed {
            // The planner's drafted change id; a detail that cannot be a
            // change id is no id (the runner falls back to the directory
            // diff).
            change_id: detail.filter(|id| valid_change_id(id)),
        }),
        "failed" => Some(Verdict::Failed {
            summary: detail.unwrap_or_else(|| "agent reported a failure without detail".into()),
        }),
        "failing-tests" => Some(Verdict::FailingTests {
            summary: detail.unwrap_or_else(|| "agent reported failing test suites".into()),
        }),
        "contradictory-requirements" => Some(Verdict::ContradictoryRequirements {
            reason: detail.unwrap_or_else(|| "agent reported contradictory requirements".into()),
        }),
        head if head.eq_ignore_ascii_case("host-tool-missing") => {
            // The token is validated against the executable-name and preflight
            // rules by the runner, which records a named validation failure
            // for non-executable names instead of escalating an install.
            let tool = detail.as_deref()?.split_whitespace().next()?;
            Some(Verdict::HostToolMissing {
                tool: tool.to_string(),
            })
        }
        _ => None,
    }
}

/// Returns the transcript slice after the last user entry exactly matching
/// `prompt`. A legacy/scripted transcript with no user entries at all falls
/// back to the full transcript; when user entries exist but the prompt is
/// missing, returns `None` (a protocol failure at the caller).
fn transcript_slice_after_prompt<'a>(
    transcript: &'a [TranscriptEntry],
    prompt: &str,
) -> Option<&'a [TranscriptEntry]> {
    if let Some(index) = transcript
        .iter()
        .rposition(|entry| entry.speaker == "user" && entry.content == prompt)
    {
        return Some(&transcript[index + 1..]);
    }
    if transcript.iter().any(|entry| entry.speaker == "user") {
        return None;
    }
    Some(transcript)
}

/// Parsed compact best-practices attestations and verifier QA adherence from
/// a role's final assistant message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedPracticeAttestations {
    /// Accepted compact attestations keyed by kept piece id (first occurrence
    /// wins); retained map view for callers that expect per-piece access.
    pub attestations: HashMap<String, PracticeAttestation>,
    /// Accepted compact attestations in encounter order.
    pub compact_attestations: Vec<CompactAttestation>,
    /// Unknown, duplicate, malformed, or over-limit warnings.
    pub warnings: Vec<AttestationWarning>,
    /// Attestation lines naming piece ids not kept for the step, in encounter
    /// order.
    pub unknown_piece_ids: Vec<String>,
    /// The verifier's QA adherence line when one was present.
    pub qa: Option<QaAdherence>,
    /// True when kept pieces were present but no compact report line was
    /// produced.
    pub report_missing: bool,
}

/// Maximum compact `unicron-practice:` lines accepted per role step.
pub const MAX_PRACTICE_ATTESTATION_LINES: usize = 8;

/// Parses an attestation line:
/// `unicron-practice: <piece-id> applied — <evidence>` or
/// `unicron-practice: <piece-id> waived — <reason>`. Spacing and common
/// dash/colon separators are tolerated.
pub fn parse_practice_attestation_line(line: &str) -> Option<(String, PracticeAttestation)> {
    let normalized = normalize_verdict_line(line);
    let rest = normalized.strip_prefix(PRACTICE_PREFIX)?.trim();
    let split = rest.find(char::is_whitespace)?;
    let id = rest[..split]
        .trim()
        .trim_matches(|ch| matches!(ch, '`' | '"' | '\''));
    if id.is_empty() {
        return None;
    }
    let after_id = rest[split..].trim_start();
    let (status, remainder) = if let Some(remainder) = strip_status_keyword(after_id, "applied") {
        (PracticeAttestationStatus::Applied, remainder)
    } else {
        let remainder = strip_status_keyword(after_id, "waived")?;
        (PracticeAttestationStatus::Waived, remainder)
    };
    let detail = strip_status_separator(remainder);
    if detail.is_empty() {
        return None;
    }
    let attestation = match status {
        PracticeAttestationStatus::Applied => PracticeAttestation::applied(detail),
        PracticeAttestationStatus::Waived => PracticeAttestation::waived(detail),
        other => PracticeAttestation {
            status: other,
            evidence: Some(detail.to_string()),
        },
    };
    Some((id.to_string(), attestation))
}

/// Parses a verifier QA adherence line:
/// `unicron-qa: pass[ — <summary>]` or `unicron-qa: fail — <reason>`.
pub fn parse_qa_line(line: &str) -> Option<QaAdherence> {
    let normalized = normalize_verdict_line(line);
    let rest = normalized.strip_prefix(QA_PREFIX)?.trim();
    if let Some(remainder) = strip_status_keyword(rest, "pass") {
        let summary = strip_status_separator(remainder);
        return Some(QaAdherence::passed(
            (!summary.is_empty()).then(|| summary.to_string()),
        ));
    }
    if let Some(remainder) = strip_status_keyword(rest, "fail") {
        let reason = strip_status_separator(remainder);
        return Some(QaAdherence::failed(if reason.is_empty() {
            "verifier reported failing QA adherence without detail"
        } else {
            reason
        }));
    }
    None
}

fn strip_status_keyword<'a>(input: &'a str, keyword: &str) -> Option<&'a str> {
    let prefix = input.get(..keyword.len())?;
    if !prefix.eq_ignore_ascii_case(keyword) {
        return None;
    }
    let remainder = &input[keyword.len()..];
    let boundary = remainder
        .chars()
        .next()
        .is_none_or(|ch| ch.is_whitespace() || matches!(ch, '—' | '–' | '-' | ':' | ','));
    boundary.then_some(remainder)
}

fn strip_status_separator(input: &str) -> &str {
    let trimmed = input.trim();
    for separator in ["—", "–", "--", "-", ":", ","] {
        if let Some(rest) = trimmed.strip_prefix(separator) {
            return rest.trim();
        }
    }
    trimmed
}

/// Parses compact attestation and QA lines from the final assistant message
/// of `transcript`, matching attestations against `kept_ids`. Unknown ids,
/// duplicates, malformed lines, and lines beyond the eight-line cap become
/// audit warnings and are never accepted as attestations.
pub fn parse_practice_attestations(
    transcript: &[TranscriptEntry],
    kept_ids: &[String],
) -> ParsedPracticeAttestations {
    let kept: HashSet<&str> = kept_ids.iter().map(String::as_str).collect();
    let mut parsed = ParsedPracticeAttestations::default();
    let Some(entry) = transcript
        .iter()
        .rev()
        .find(|entry| entry.speaker == "assistant")
    else {
        parsed.report_missing = !kept_ids.is_empty();
        return parsed;
    };
    let mut seen_lines = 0usize;
    let mut accepted_ids: HashSet<String> = HashSet::new();
    let mut unknown_seen: HashSet<String> = HashSet::new();
    let mut saw_practice_line = false;
    for line in entry.content.lines() {
        let normalized = normalize_verdict_line(line);
        if let Some(qa) = parse_qa_line(line) {
            parsed.qa = Some(qa);
        }
        if !normalized.starts_with(PRACTICE_PREFIX) {
            continue;
        }
        saw_practice_line = true;
        seen_lines += 1;
        let raw = line.trim().to_string();
        if seen_lines > MAX_PRACTICE_ATTESTATION_LINES {
            let piece_id = normalized
                .strip_prefix(PRACTICE_PREFIX)
                .and_then(|rest| rest.split_whitespace().next())
                .map(|id| {
                    id.trim_matches(|ch| matches!(ch, '`' | '"' | '\'' | ','))
                        .to_string()
                })
                .filter(|id| !id.is_empty());
            parsed.warnings.push(AttestationWarning {
                kind: AttestationWarningKind::OverLimit,
                piece_id,
                message: format!(
                    "compact compliance report exceeds {MAX_PRACTICE_ATTESTATION_LINES} lines; this line was ignored"
                ),
                line: Some(raw),
            });
            continue;
        }
        match parse_practice_attestation_line(line) {
            None => {
                let piece_id = normalized
                    .strip_prefix(PRACTICE_PREFIX)
                    .and_then(|rest| rest.split_whitespace().next())
                    .map(|id| {
                        id.trim_matches(|ch| matches!(ch, '`' | '"' | '\'' | ','))
                            .to_string()
                    })
                    .filter(|id| !id.is_empty());
                parsed.warnings.push(AttestationWarning {
                    kind: AttestationWarningKind::Malformed,
                    piece_id,
                    message: "malformed compact attestation line; expected `unicron-practice: <piece-id> applied|waived — <detail>`".to_string(),
                    line: Some(raw),
                });
            }
            Some((id, attestation)) => {
                if !kept.contains(id.as_str()) {
                    parsed.warnings.push(AttestationWarning {
                        kind: AttestationWarningKind::UnknownId,
                        piece_id: Some(id.clone()),
                        message: format!(
                            "attestation names piece id `{id}` that was not kept for this step"
                        ),
                        line: Some(raw),
                    });
                    if unknown_seen.insert(id.clone()) {
                        parsed.unknown_piece_ids.push(id);
                    }
                    continue;
                }
                if !accepted_ids.insert(id.clone()) {
                    parsed.warnings.push(AttestationWarning {
                        kind: AttestationWarningKind::DuplicateId,
                        piece_id: Some(id.clone()),
                        message: format!("duplicate compact attestation for piece id `{id}`"),
                        line: Some(raw),
                    });
                    continue;
                }
                let detail = attestation.evidence.clone();
                parsed.attestations.insert(id.clone(), attestation.clone());
                parsed.compact_attestations.push(CompactAttestation {
                    piece_id: id,
                    status: attestation.status,
                    detail,
                });
            }
        }
    }
    if !kept_ids.is_empty()
        && (!saw_practice_line
            || parsed.compact_attestations.is_empty() && parsed.warnings.is_empty())
    {
        parsed.report_missing = true;
    }
    parsed
}

/// Parses the verifier QA adherence line from the final assistant message.
pub fn parse_qa_adherence(transcript: &[TranscriptEntry]) -> Option<QaAdherence> {
    let entry = transcript
        .iter()
        .rev()
        .find(|entry| entry.speaker == "assistant")?;
    entry.content.lines().rev().find_map(parse_qa_line)
}

/// The audit-trail name of a role's step action.
fn step_action(role: ActorRole) -> &'static str {
    match role {
        ActorRole::Planner => "draft proposal",
        ActorRole::Implementer => "implement change",
        ActorRole::Verifier => "verify implementation",
        ActorRole::Gatekeeper => "review readiness",
        ActorRole::UxResearcher => "research users",
        ActorRole::ProductDesigner => "design product experience",
        ActorRole::FrontendEngineer => "implement frontend",
        ActorRole::DataEngineer => "engineer data",
        ActorRole::AiMlEngineer => "engineer AI/ML",
        ActorRole::PlatformEngineer => "engineer platform",
        ActorRole::SecurityEngineer => "engineer security",
        ActorRole::TechnicalWriter => "write technical docs",
        ActorRole::DevopsReleaseEngineer => "engineer release",
        ActorRole::SiteReliabilityEngineer => "engineer reliability",
        ActorRole::SupportEngineer => "support engineering",
        ActorRole::PrivacyComplianceEngineer => "engineer privacy compliance",
        ActorRole::Human | ActorRole::System => "manual step",
    }
}

/// Whether `status` is the final non-terminal status before `Done`
/// (`privacy_compliance_engineer`): its step owns the Definition of Done
/// transition and the post-Done project lifecycle (design D4).
fn is_final_status(status: Status) -> bool {
    status.next_status() == Some(Status::Done)
}

/// The statuses after `verifying` whose roles produce records,
/// specifications, plans, documentation, and evidence only: they must not
/// change behavior that verification already covered.
fn is_post_verification_status(status: Status) -> bool {
    matches!(
        status,
        Status::DevopsReleaseEngineer
            | Status::SiteReliabilityEngineer
            | Status::SupportEngineer
            | Status::PrivacyComplianceEngineer
    )
}

/// Transient, build, and VCS directories excluded from the post-verification
/// repository snapshot.
const POST_VERIFICATION_SNAPSHOT_EXCLUDED_DIRS: &[&str] = &[
    ".git",
    ".codegraph",
    ".unicron",
    "target",
    "node_modules",
    ".venv",
    "__pycache__",
    "dist",
    "coverage",
    ".next",
    ".turbo",
];

/// Shared restriction appended to post-verification step asks.
const POST_VERIFICATION_RESTRICTION: &str = "Post-verification deliverables are records, specifications, plans, documentation, and evidence only; never modify application implementation, tests, runtime configuration, or verification artifacts (`test-results.json`, `intent-proof.json`, `verification-plan.json`, `proofs/`, `evidence/built_code.rs`, `evidence/test_code.rs`) after verification.";

/// Snapshots every regular file under `root` as relative path -> SHA-256
/// content digest, excluding transient/build/VCS directories and skipping
/// non-regular files and symlinks. Returns `None` when `root` is missing or
/// not a directory so the guard can be skipped.
fn snapshot_project_files(root: &Path) -> Option<BTreeMap<String, String>> {
    let metadata = std::fs::metadata(root).ok()?;
    if !metadata.is_dir() {
        return None;
    }
    let mut files = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if file_type.is_dir() {
                if POST_VERIFICATION_SNAPSHOT_EXCLUDED_DIRS.contains(&name) {
                    continue;
                }
                stack.push(entry.path());
            } else if file_type.is_file() {
                let Ok(bytes) = std::fs::read(entry.path()) else {
                    continue;
                };
                let mut hasher = Sha256::new();
                hasher.update(&bytes);
                let digest = format!("{:x}", hasher.finalize());
                let path = entry.path();
                let Ok(relative) = path.strip_prefix(root) else {
                    continue;
                };
                let relative = relative.to_string_lossy().replace('\\', "/");
                files.insert(relative, digest);
            }
        }
    }
    Some(files)
}

fn is_dated_archive_prefix(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[8..10].iter().all(u8::is_ascii_digit)
}

/// Return the change-local path inside the ticket's active or dated archived
/// change directory, or `None` when the path belongs to something else.
fn linked_change_inner<'a>(relative_path: &'a str, change_id: &str) -> Option<&'a str> {
    let active_prefix = format!("openspec/changes/{change_id}/");
    if let Some(inner) = relative_path.strip_prefix(&active_prefix) {
        return Some(inner);
    }
    let rest = relative_path.strip_prefix("openspec/changes/archive/")?;
    let (directory, inner) = rest.split_once('/')?;
    let suffix = format!("-{change_id}");
    let date_prefix = directory.strip_suffix(&suffix)?;
    is_dated_archive_prefix(date_prefix).then_some(inner)
}

/// Whether a post-verification change to `relative_path` is allowed:
/// markdown documentation anywhere, plus non-protected artifacts under the
/// ticket's linked change directory — active or dated archived — (or markdown
/// only when unlinked).
fn post_verification_change_allowed(relative_path: &str, change_id: Option<&str>) -> bool {
    let is_markdown = Path::new(relative_path)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"));
    if let Some(change_id) = change_id
        && let Some(inner) = linked_change_inner(relative_path, change_id)
    {
        let protected = matches!(
            inner,
            "test-results.json"
                | "intent-proof.json"
                | "verification-plan.json"
                | "evidence/built_code.rs"
                | "evidence/test_code.rs"
        ) || inner.starts_with("proofs/");
        if protected {
            return false;
        }
        return true;
    }
    is_markdown
}

/// Compares two repository snapshots and returns the deterministic sorted
/// violation list (`added|modified|removed: <path>`) for disallowed changes.
fn post_verification_violations(
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
    change_id: Option<&str>,
) -> Vec<String> {
    let mut violations = Vec::new();
    for (path, digest) in before {
        match after.get(path) {
            None => {
                if !post_verification_change_allowed(path, change_id) {
                    violations.push(format!("removed: {path}"));
                }
            }
            Some(after_digest) if after_digest != digest => {
                if !post_verification_change_allowed(path, change_id) {
                    violations.push(format!("modified: {path}"));
                }
            }
            Some(_) => {}
        }
    }
    for path in after.keys() {
        if !before.contains_key(path) && !post_verification_change_allowed(path, change_id) {
            violations.push(format!("added: {path}"));
        }
    }
    violations.sort();
    violations
}

/// Converts a completed or skipped post-verification outcome into a failed
/// step when the step changed protected repository files after verification.
/// Non-handoff outcomes pass through unchanged.
fn enforce_post_verification_guard(
    ticket: &Ticket,
    role: ActorRole,
    outcome: RoleOutcome,
    root: &Path,
    before: &BTreeMap<String, String>,
) -> RoleOutcome {
    if !matches!(
        outcome.kind,
        OutcomeKind::Completed | OutcomeKind::Skipped { .. }
    ) {
        return outcome;
    }
    let Some(after) = snapshot_project_files(root) else {
        return outcome;
    };
    let change_id = ticket.openspec.as_ref().map(|link| link.change_id.as_str());
    let violations = post_verification_violations(before, &after, change_id);
    if violations.is_empty() {
        return outcome;
    }
    let audit = outcome.audit.clone().map(|mut audit| {
        audit.outcome = StepOutcome::Failed;
        audit.failure_stage = Some("post_verification_change".to_string());
        audit
    });
    let summary = format!(
        "post-verification {role} step modified protected files; reverification is required before handoff: {}",
        violations.join(", ")
    );
    let mut failed = RoleOutcome::failed(outcome.session_id.clone(), summary, violations);
    if let Some(audit) = audit {
        failed = failed.with_audit(audit);
    }
    failed
}

/// Conflict re-applies before an agent outcome becomes a persistence failure.
/// Gate decisions instead keep retrying with backoff without invoking an agent.
const STEP_REAPPLIES: u32 = 2;

/// Default cadence between queue polls when the queue is empty: the
/// prod-effective value, and the built-in default of the
/// `UNICRON_RUNNER_POLL_MS` knob (the server wiring resolves that knob and
/// passes the resolved interval in; this const is the fallback it shares).
pub const DEFAULT_RUNNER_POLL_MS: Duration = Duration::from_millis(250);

/// The decisions a trigger still needs to write at one save point (design
/// D2's re-apply surface). On a save conflict they re-run on the fresh
/// aggregate — the domain operations are deterministic and regenerate their
/// events at the fresh sequence numbers.
#[derive(Clone, Copy)]
enum Step<'a> {
    /// The definition-of-ready entry advance (re-run when the fresh ticket
    /// is still at the trigger's status).
    Gate,
    /// The recorded definition-of-ready refusal (re-run the same way).
    GateRefusal,
    /// The agent step's decisions: audit event, escalation engine, and the
    /// pipeline advance (re-run when the fresh ticket is still at the status
    /// the step started from).
    Outcome {
        role: ActorRole,
        outcome: &'a RoleOutcome,
        step_start_status: Status,
    },
}

impl Step<'_> {
    /// The status the decisions assume the ticket is still at.
    fn start_status(&self, trigger_status: Status) -> Status {
        match self {
            Step::Gate | Step::GateRefusal => trigger_status,
            Step::Outcome {
                step_start_status, ..
            } => *step_start_status,
        }
    }
}

/// The result of persisting one save point of a trigger.
enum Persisted {
    /// The save point is persisted (possibly re-applied onto a fresh
    /// aggregate): the trigger's flow continues. The bool is whether the
    /// step delegated to a next role.
    Applied {
        delegated: bool,
        events: Vec<DomainEvent>,
    },
    /// The gate refusal was persisted; its events still need publishing, but
    /// the agent step must not run.
    Refused(Vec<DomainEvent>),
    /// The trigger is stale — the ticket moved on or vanished before the
    /// decisions could apply. Its flow stops; nothing was recorded, or only
    /// the step's audit events (design D2).
    Stale,
}

#[derive(Clone)]
struct LifecycleCheckpoint {
    root: PathBuf,
    previous: Option<LifecycleReport>,
    report: LifecycleReport,
}

/// The exact `verification-plan.json` shape the runner parses (core
/// `VerificationPlan`): snake_case suite fields plus a plain-string
/// environment summary. Agents otherwise guess camelCase keys and an object
/// environment, which fail-closed parsing turns into a stuck Definition of
/// Ready refusal.
const VERIFICATION_PLAN_SHAPE: &str = r#"Write verification-plan.json in exactly this snake_case shape (all suite evidence values are strings citing the canonical environment-preflight.json, test_paths contain repository-relative paths, and environment is a plain string summary):
{"browser_facing":true,"unit":{"command":"<exact command>","runnable":true,"evidence":"confirmed runnable via environment-preflight.json","test_paths":["<repo-relative test path>"]},"integration":{"command":"<exact command>","runnable":true,"evidence":"confirmed runnable via environment-preflight.json","test_paths":["<repo-relative test path>"]},"host_e2e":{"command":"<exact host harness command>","runnable":true,"evidence":"confirmed runnable via environment-preflight.json","test_paths":["<repo-relative test path>"]},"e2e":{"command":"<exact browser E2E command>","runnable":true,"evidence":"confirmed runnable via environment-preflight.json","test_paths":["<repo-relative test path>"]},"environment":"<plain-string execution environment summary>"}
Set browser_facing explicitly to true only for browser-delivered behavior and false otherwise. Browser deliverables require a runnable browser `e2e` suite citing the preflight, or a recorded human browser-verification waiver approving manual browser smoke with a manual smoke plan and repository-relative evidence paths. For a non-browser ticket omit e2e or record it with runnable:false and evidence explaining it is not applicable, while any listed test_paths stay repository-relative. Host/fake-DOM harnesses belong under `host_e2e` (optional) or integration, never browser `e2e`. Use snake_case keys (test_paths, evidence, host_e2e, e2e, environment), never camelCase aliases such as testPaths/capabilityEvidence/browser_e2e, and never an object environment."#;

/// The exact canonical `environment-preflight.json` shape the runner parses
/// (core `EnvironmentPreflight`): snake_case keys, a plain-string environment
/// summary, canonical `tools` entries (including host-bridge evidence), and
/// `missing_required`. Agents otherwise invent renamed keys or object
/// environments that fail-closed validation rejects and stall the Definition
/// of Ready.
const ENVIRONMENT_PREFLIGHT_SHAPE: &str = r#"Write environment-preflight.json in exactly this canonical snake_case shape (schema is a string, environment is a plain string summary, tools is an array of entries carrying name, available, path, version, probe_command, exit_code, and bounded probe_output, plus missing_required):
{"schema":"1","environment":"<plain-string execution environment summary>","tools":[{"name":"<executable basename>","available":true,"path":"/resolved/path","version":"<bounded version>","probe_command":"<exact probe command>","exit_code":0,"probe_output":"<bounded output>"}],"missing_required":["<required executable absent>"]}
Probe host-only tools through `unicron host-exec <tool> ...` and record that command and its host-bridge evidence in the canonical tools entries. Never rename keys: use schema, environment (a plain string, never an object), tools (never probes, executables, or probed_executables), version (never version_or_bounded_output), and record host-bridge probes inside tools (never a host_bridge_probes key). Never request installation for target triples (such as wasm32-unknown-unknown) or a tool already recorded available in the preflight."#;

const SPECIALIST_PROPORTIONALITY_GUIDANCE: &str = " Scale the deliverable to the ticket's actual risk and blast radius: keep it concise, avoid duplicating proposal, design, or evidence artifacts, cite existing artifacts instead of hardcoding paths that will move on archive, and when no role-specific obligation or surface applies, make no file changes.";

/// Builds a specialist status ask whose deliverable artifacts belong in the
/// linked OpenSpec change directory or repository docs/evidence (design D5);
/// `/tmp` is never an acceptable evidence location.
fn specialist_ask(change_id: Option<&str>, deliverable: &str, artifact: &str) -> String {
    match change_id {
        Some(change_id) => format!(
            "{deliverable} Save the artifacts in the linked OpenSpec change directory \
             `openspec/changes/{change_id}/` (for example \
             `openspec/changes/{change_id}/{artifact}`) or repository docs/evidence; keep all \
             paths repository-relative and never use `/tmp`."
        ),
        None => format!(
            "{deliverable} Save the artifacts in the linked OpenSpec change directory or \
             repository docs/evidence (for example `{artifact}`); keep all paths \
             repository-relative and never use `/tmp`."
        ),
    }
    .to_string()
        + SPECIALIST_PROPORTIONALITY_GUIDANCE
}

/// Post-verification specialist ask: artifact/documentation/evidence
/// deliverables only, with the shared restriction forbidding code, test,
/// runtime configuration, and verification-artifact changes after
/// verification.
fn post_verification_ask(change_id: Option<&str>, deliverable: &str, artifact: &str) -> String {
    format!(
        "{} {POST_VERIFICATION_RESTRICTION}",
        specialist_ask(change_id, deliverable, artifact)
    )
}

/// What the role is asked to do for the ticket's current status. The idea
/// ask names the ticket's linked OpenSpec change as the write target when
/// one is linked (design D4); without a link it stays path-independent.
fn step_ask(status: Status, role: ActorRole, change_id: Option<&str>) -> String {
    match (status, role) {
        (Status::Idea, ActorRole::Planner) => match change_id {
            Some(change_id) => format!(
                "Draft the OpenSpec proposal for this idea in INVEST format and break it down \
                 atomically so the Definition of Ready can be met. Write the proposal to \
                 openspec/changes/{change_id}/proposal.md and the current-state documentation \
                 to design.md, keeping the atomic task breakdown (tasks.md) and any supplemental \
                 documentation alongside them in that change directory. In tasks.md annotate \
                 every implementation task with exactly one owning role (for example \
                 `Owner: implementer`) and never assign the same file or surface to two roles. \
                 If a linked change environment preflight summary or shared project environment \
                 preflight cache is present in the prompt (the linked change's canonical \
                 preflight takes precedence; the cached project preflight is only fallback \
                 guidance), copy or adapt it into \
                 openspec/changes/{change_id}/environment-preflight.json and run only targeted \
                 read-only probes for missing or stale tool entries; otherwise run read-only \
                 probes in the execution environment (never install packages or \
                 modify the project) and write openspec/changes/{change_id}/environment-preflight.json \
                 recording schema, plain-string environment summary, each probed executable's \
                 name, availability, path, version or bounded output, exact probe command, exit \
                 code, bounded probe output, and missing required executables. Probe host-only \
                 tools through `unicron host-exec <tool> ...` and record host-bridge evidence \
                 in the canonical tools entries. {ENVIRONMENT_PREFLIGHT_SHAPE} Then create \
                 openspec/changes/{change_id}/verification-plan.json naming runnable unit and \
                 integration commands (plus browser E2E when browser_facing is true, and an \
                 optional distinct host_e2e suite for host/fake-DOM harnesses), confirmed \
                 runnable in this environment with capability evidence citing \
                 environment-preflight.json and repository-relative test paths; if a required \
                 capability is missing, record runnable:false with the recorded blocker honestly \
                 instead of claiming it. {VERIFICATION_PLAN_SHAPE}"
            ),
            None => format!(
                "Draft the OpenSpec proposal for this idea in INVEST format and break it down \
                 atomically so the Definition of Ready can be met. Annotate every implementation \
                 task in tasks.md with exactly one owning role and never assign the same surface \
                 to two roles. Reuse any linked change or shared project environment preflight \
                 summary in the prompt (the linked change preflight takes precedence and the \
                 shared project cache is fallback guidance; run targeted read-only probes only \
                 for missing or stale entries), otherwise run read-only probes through the host \
                 bridge where needed, and write environment-preflight.json in the canonical \
                 shape. {ENVIRONMENT_PREFLIGHT_SHAPE} Then plan repeatable verification in \
                 verification-plan.json: runnable test commands, capability evidence citing the \
                 preflight, explicit browser_facing, and repository-relative test paths. \
                 {VERIFICATION_PLAN_SHAPE}"
            ),
        },
        (Status::Proposed, ActorRole::Gatekeeper) => {
            format!(
                "Review the proposal: assess atomicity, prepare the Definition of Ready inputs, \
                 and confirm or correct the change's verification-plan.json against the canonical \
                 environment-preflight.json summary so every required suite is runnable in this \
                 environment with preflight-cited evidence and repository-relative test paths. \
                 Consume the preflight instead of repeating broad environment discovery; run only \
                 targeted read-only revalidation when the plan changed, the preflight is \
                 missing/stale, or a recorded probe does not match a planned command, and record \
                 refreshed evidence. Never request host installation for a preflight-available \
                 tool or for a non-executable capability/target name such as \
                 `wasm32-unknown-unknown`. Record host-only probes through \
                 `unicron host-exec <tool> ...` as canonical tools entries. Flag any contradiction \
                 with current or past requirements; if a required capability cannot be \
                 established, end with failed naming the blocker instead of passing silently. \
                 {ENVIRONMENT_PREFLIGHT_SHAPE} {VERIFICATION_PLAN_SHAPE}"
            )
        }
        (Status::Ready, ActorRole::Gatekeeper) => match change_id {
            Some(change_id) => format!(
                "DoR remediation: repair the linked change's verification-plan.json and/or \
                 environment-preflight.json under openspec/changes/{change_id}/ to satisfy the \
                 refused Definition of Ready criteria listed in the prompt; do not implement \
                 application code; use only targeted read-only probes and the host bridge \
                 (`unicron host-exec <tool> ...`), never install packages or modify application \
                 code; preserve the recorded human approval (do not clear or re-record it), and \
                 keep every path repository-relative. Use the canonical environment preflight \
                 shape and verification plan shape below. {ENVIRONMENT_PREFLIGHT_SHAPE} \
                 {VERIFICATION_PLAN_SHAPE} End with `{VERDICT_PREFIX} ok` when the artifacts are \
                 repaired and satisfy the Definition of Ready, or `{VERDICT_PREFIX} failed: \
                 <summary>` naming the blocker when they cannot be repaired."
            ),
            None => format!(
                "DoR remediation: repair the linked change's verification-plan.json and/or \
                 environment-preflight.json to satisfy the refused Definition of Ready criteria \
                 listed in the prompt; do not implement application code; use only targeted \
                 read-only probes and the host bridge (`unicron host-exec <tool> ...`), never \
                 install packages or modify application code; preserve the recorded human approval \
                 (do not clear or re-record it), and keep every path repository-relative. Use the \
                 canonical environment preflight shape and verification plan shape below. \
                 {ENVIRONMENT_PREFLIGHT_SHAPE} {VERIFICATION_PLAN_SHAPE} End with \
                 `{VERDICT_PREFIX} ok` when the artifacts are repaired and satisfy the Definition \
                 of Ready, or `{VERDICT_PREFIX} failed: <summary>` naming the blocker when they \
                 cannot be repaired."
            ),
        },
        (Status::Ready, ActorRole::Implementer) => {
            "Confirm the Definition of Ready is met — including the runnable verification \
             plan and canonical environment preflight — and begin implementing the proposal, \
             writing repeatable unit, integration, and host harness tests into the planned \
             repository paths. You own core/backend/domain logic, integration glue, and \
             repeatable unit/integration/host tests; do not create or rewrite browser UI files \
             or README/runbook documentation owned by another role (record minimal boundary stubs \
             needed by core tests). Leave browser-delivered UI, accessibility, component and \
             browser E2E tests to the frontend engineer, and documentation to the technical \
             writer. Use the canonical environment preflight summary instead of broad \
             environment re-discovery."
                .to_string()
        }
        (Status::Implementing, ActorRole::Implementer) => {
            "Implement the proposal and prove the change with repeatable unit and integration \
             tests in the repository at the planned paths, saving evidence under the change's \
             evidence directory; never use /tmp for harnesses or evidence. You own \
             core/backend/domain logic, integration glue, and unit/integration/host tests; do not \
             take over browser UI, accessibility, component/browser E2E tests, or documentation \
             owned by another role (minimal boundary stubs needed by core tests are allowed and \
             recorded as stubs). Consume the canonical environment preflight summary rather than \
             re-discovering the environment, and keep host/fake-DOM harnesses separate from \
             browser E2E (which belongs to the frontend engineer on browser_facing tickets)."
                .to_string()
        }
        (Status::Verifying, ActorRole::Verifier) => {
            "Run the test suites required by the verification plan, save repeatable evidence \
             inside the repository (never `/tmp`), record honest suite statuses, separated \
             host/browser E2E results, and browser engine/runner evidence in the linked OpenSpec \
             change directory's `test-results.json`, and report pass/fail with evidence. For a \
             browser_facing ticket, browser E2E must actually run or the ticket needs a recorded \
             human manual-smoke sign-off/waiver; never relabel a host/fake-DOM harness as \
             browser E2E or mark browser E2E inapplicable. Unicron handles the post-Done project \
             lifecycle (archive, guidance, commit); do not archive or commit yourself."
                .to_string()
        }
        (Status::UxResearcher, ActorRole::UxResearcher) => specialist_ask(
            change_id,
            "Research the users and their needs for this ticket: write user findings with \
             provenance (source references and concrete evidence) that inform the proposal.",
            "ux-research.md",
        ),
        (Status::ProductDesigner, ActorRole::ProductDesigner) => specialist_ask(
            change_id,
            "Design the product experience for this ticket: write the user journey, state, \
             design token, and accessibility specifications.",
            "product-design.md",
        ),
        (Status::FrontendEngineer, ActorRole::FrontendEngineer) => specialist_ask(
            change_id,
            "Own browser-delivered UI for this ticket: implement browser UI, accessibility, \
             component tests, browser E2E tests, and UI evidence in the repository. Record only \
             minimal boundary stubs needed by UI tests or browser E2E tests; do not rewrite \
             backend/core code or README/API/runbook documentation owned by another role, and \
             if a surface is already complete use the needfulness skip path rather than \
             rewriting another role's work.",
            "evidence/frontend.md",
        ),
        (Status::DataEngineer, ActorRole::DataEngineer) => specialist_ask(
            change_id,
            "Engineer the data changes for this ticket: implement data pipelines, schemas, \
             migrations, dataset contracts, and data-quality assertions, with repeatable \
             tests and evidence.",
            "evidence/data.md",
        ),
        (Status::AiMlEngineer, ActorRole::AiMlEngineer) => specialist_ask(
            change_id,
            "Engineer the AI/ML changes for this ticket: implement prompts, configuration, \
             evaluations, model contracts, and telemetry, saving evaluation and test \
             evidence.",
            "evidence/ai-ml.md",
        ),
        (Status::PlatformEngineer, ActorRole::PlatformEngineer) => specialist_ask(
            change_id,
            "Engineer the platform changes for this ticket: define golden paths, \
             infrastructure as code, offering contracts, and SLOs, with repeatable \
             verification evidence.",
            "evidence/platform.md",
        ),
        (Status::SecurityEngineer, ActorRole::SecurityEngineer) => specialist_ask(
            change_id,
            "Engineer security for this ticket: produce the threat model, security \
             requirements, implemented controls, and in-pipeline verification, saving \
             security evidence.",
            "security.md",
        ),
        (Status::TechnicalWriter, ActorRole::TechnicalWriter) => specialist_ask(
            change_id,
            "Own documentation for this ticket as documentation-only changes: write and update \
             README, API docs, runbooks, and `manual-smoke.md` in repository docs, recording \
             documentation evidence with the change. Record only minimal boundary stubs needed \
             by documentation examples or docs checks; do not rewrite application code or tests \
             owned by another role, and if a surface is already complete use the needfulness \
             skip path instead of rewriting another role's work. Link capability contracts to \
             stable `openspec/specs/<capability>/spec.md` paths instead of active change-delta \
             paths, remove TBD placeholders and volatile git metadata from docs, and keep the \
             project's `openspec/config.yaml` context current.",
            "docs.md",
        ),
        (Status::DevopsReleaseEngineer, ActorRole::DevopsReleaseEngineer) => post_verification_ask(
            change_id,
            "Engineer the release records and plan for this ticket: write the release \
                 record, proposed pipeline and environment promotion definitions or plan, \
                 and the rehearsed reversal and rollback plan as documentation and \
                 evidence only.",
            "release.md",
        ),
        (Status::SiteReliabilityEngineer, ActorRole::SiteReliabilityEngineer) => {
            post_verification_ask(
                change_id,
                "Engineer reliability records for this ticket: define SLOs, error-budget \
                 policy, runbooks, telemetry and readiness plans, and verification evidence \
                 as records and plans only.",
                "reliability.md",
            )
        }
        (Status::SupportEngineer, ActorRole::SupportEngineer) => post_verification_ask(
            change_id,
            "Support engineering for this ticket: write triage notes, reproduction steps, \
             decision-ready defect reports, and knowledge-base or documentation updates as \
             documentation and evidence only.",
            "support.md",
        ),
        (Status::PrivacyComplianceEngineer, ActorRole::PrivacyComplianceEngineer) => {
            post_verification_ask(
                change_id,
                "Engineer privacy and compliance records for this ticket: maintain the \
                 obligation register, data-classification and minimization decisions, \
                 consent-flow requirements and specifications, and audit evidence as records \
                 and specifications only; do not implement consent-handling code.",
                "privacy-compliance.md",
            )
        }
        (status, role) => format!(
            "Complete the {role} step for this ticket in status {status} and report the outcome."
        ),
    }
}

/// The `## Details and context` section built from the ticket's guided
/// intake (design D4): the creator's goal and one-bullet-per-entry
/// constraint and acceptance lists. `None` when the intake carries no
/// content — no goal and no entries — so the section appears only when
/// there is something to read.
fn details_and_context(intake: &Intake) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    if let Some(goal) = intake.goal.as_deref().filter(|goal| !goal.is_empty()) {
        lines.push(format!("- Goal: {goal}"));
    }
    if !intake.constraints.is_empty() {
        lines.push("- Constraints:".to_string());
        for constraint in &intake.constraints {
            lines.push(format!("  - {constraint}"));
        }
    }
    if !intake.acceptance.is_empty() {
        lines.push("- Acceptance criteria:".to_string());
        for criterion in &intake.acceptance {
            lines.push(format!("  - {criterion}"));
        }
    }
    if let Some(excerpt) = intake
        .source_excerpt
        .as_deref()
        .filter(|excerpt| !excerpt.trim().is_empty())
    {
        lines.push("- PRD source excerpt:".to_string());
        for line in excerpt.lines() {
            lines.push(format!("  {line}"));
        }
    }
    (!lines.is_empty()).then(|| format!("\n## Details and context\n{}\n", lines.join("\n")))
}

fn push_ticket_intro(prompt: &mut String, ticket: &Ticket, role: ActorRole) {
    prompt.push_str(&format!(
        "You are acting as the {role} for ticket {} (\"{}\"), currently in status {}.\n",
        ticket.id, ticket.title, ticket.status
    ));
}

/// The ticket-specific context shared by the needfulness and task prompts:
/// guided intake, linked OpenSpec change documents, and current-state
/// documentation. Exact duplicate supplemental documents (by trimmed content)
/// collapse to one, and a current-state document that matches one of the
/// supplemental docs is included only once (design D3).
fn push_ticket_details(prompt: &mut String, ticket: &Ticket) {
    if let Some(intake) = &ticket.intake
        && let Some(section) = details_and_context(intake)
    {
        prompt.push_str(&section);
    }
    let mut supplemental_seen: HashSet<&str> = HashSet::new();
    if let Some(link) = &ticket.openspec {
        prompt.push_str(&format!("\nOpenSpec change: {}\n", link.change_id));
        if let Some(proposal) = &link.proposal {
            prompt.push_str(&format!("\n## Proposal\n{}\n", proposal.trim()));
        }
        for doc in &link.supplemental_docs {
            let trimmed = doc.trim();
            if !supplemental_seen.insert(trimmed) {
                continue;
            }
            prompt.push_str(&format!("\n## Supplemental documentation\n{}\n", trimmed));
        }
    }
    if let Some(doc) = &ticket.current_state_doc {
        let trimmed = doc.trim();
        let already_rendered = ticket.openspec.as_ref().is_some_and(|link| {
            link.supplemental_docs
                .iter()
                .any(|supplemental| supplemental.trim() == trimmed)
        });
        if !already_rendered {
            prompt.push_str(&format!("\n## Current-state documentation\n{}\n", trimmed));
        }
    }
}

const MAX_BROWSER_VERIFICATION_FIELD_CHARS: usize = 600;
const MAX_BROWSER_VERIFICATION_SHORT_CHARS: usize = 160;

fn bounded_prompt_field(value: &str, max_chars: usize) -> String {
    let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= max_chars {
        return normalized;
    }
    if max_chars == 0 {
        return String::new();
    }
    let mut bounded: String = normalized.chars().take(max_chars - 1).collect();
    bounded.push('…');
    bounded
}

/// Renders the ticket's recorded human browser-verification decision for the
/// verifier's needfulness and task prompts. Fields are flattened and bounded so
/// a verbose human note cannot flood the prompt.
fn push_browser_verification_context(prompt: &mut String, ticket: &Ticket) {
    let Some(verification) = ticket.browser_verification.as_ref() else {
        return;
    };
    let valid = verification.is_valid();
    prompt.push_str(
        "\n## Recorded human browser verification\n\
         A human recorded this browser-verification decision; agents cannot self-record or alter it.\n",
    );
    prompt.push_str(&format!("- status: {}\n", verification.status.as_str()));
    prompt.push_str(&format!(
        "- actor: {}\n",
        bounded_prompt_field(&verification.actor, MAX_BROWSER_VERIFICATION_SHORT_CHARS)
    ));
    prompt.push_str(&format!(
        "- recorded_at: {}\n",
        verification.recorded_at.to_rfc3339()
    ));
    prompt.push_str(&format!(
        "- summary: {}\n",
        bounded_prompt_field(&verification.summary, MAX_BROWSER_VERIFICATION_FIELD_CHARS)
    ));
    if let Some(path) = verification
        .evidence_path
        .as_deref()
        .filter(|path| !path.trim().is_empty())
    {
        prompt.push_str(&format!(
            "- evidence_path: {}\n",
            bounded_prompt_field(path, MAX_BROWSER_VERIFICATION_SHORT_CHARS)
        ));
    }
    if let Some(reason) = verification
        .waiver_reason
        .as_deref()
        .filter(|reason| !reason.trim().is_empty())
    {
        prompt.push_str(&format!(
            "- waiver_reason (residual risk): {}\n",
            bounded_prompt_field(reason, MAX_BROWSER_VERIFICATION_FIELD_CHARS)
        ));
    }
    prompt.push_str(&format!(
        "- valid for the Definition of Done gate: {}\n",
        if valid {
            "yes"
        } else {
            "no (incomplete or invalid; browser E2E is still required)"
        }
    ));
    if ticket.is_browser_facing() && valid {
        prompt.push_str(
            "This valid human decision satisfies browser verification for this browser-facing \
             ticket: unavailable browser E2E does not require a failed verdict.\n",
        );
    }
}

/// The tool-free needfulness determination prompt delivered immediately after
/// the session opens, before any memory evaluation or task work: full
/// deduplicated ticket context plus the role step ask.
fn build_needfulness_prompt(ticket: &Ticket, role: ActorRole) -> String {
    let mut prompt = String::new();
    prompt.push_str(&format!(
        "You are acting as the {role} for ticket {} (\"{}\"), currently in status {}.\n",
        ticket.id, ticket.title, ticket.status
    ));
    push_ticket_details(&mut prompt, ticket);
    if role == ActorRole::Verifier {
        push_browser_verification_context(&mut prompt, ticket);
    }
    prompt.push_str(&format!(
        "\n## Needfulness determination\n\
         Your step would be: {}\n\n\
         Before any other work, decide whether this ticket is needed for your role. Needed means \
         working the role's goal to conclusion adds valuable outcomes that justify the time and \
         tokens to support the work in this ticket. Scale what you would do to the ticket's actual \
         risk and blast radius, and do not create ceremonial documents or duplicate artifacts \
         when no role-specific obligation or surface applies.\n\n\
         Do not perform the role work, call tools, or modify files in this turn. Answer ONLY with \
         one marker line on its own line:\n\
         `{NEEDFULNESS_PREFIX} needed`\n\
         or\n\
         `{NEEDFULNESS_PREFIX} not-needed: <reason>`\n",
        step_ask(
            ticket.status,
            role,
            ticket.openspec.as_ref().map(|link| link.change_id.as_str())
        )
    ));
    prompt
}

/// Effective effort level of a configured model string:
/// `<provider>/<model>#<variant>` yields `<variant>`, otherwise `default`.
fn model_effort(model: &str) -> String {
    model
        .rsplit_once('#')
        .map(|(_, variant)| variant)
        .filter(|variant| !variant.is_empty())
        .unwrap_or("default")
        .to_string()
}

/// Maps a step outcome kind onto the core audit vocabulary.
fn audit_step_outcome(kind: &OutcomeKind) -> StepOutcome {
    match kind {
        OutcomeKind::Completed => StepOutcome::Completed,
        OutcomeKind::Skipped { .. } => StepOutcome::Skipped,
        OutcomeKind::Failed { .. } => StepOutcome::Failed,
        OutcomeKind::FailingTests { .. } => StepOutcome::FailingTests,
        OutcomeKind::ContradictoryRequirements { .. } => StepOutcome::ContradictoryRequirements,
        OutcomeKind::HostToolMissing { .. } | OutcomeKind::HostToolReady { .. } => {
            StepOutcome::HostTool
        }
    }
}

/// Classifies a bestpractices provider failure: bundle manifest loading,
/// validation, and bundle resolution failures are `bestpractices_bundle`;
/// library/refresh failures stay `bestpractices_refresh`.
fn bestpractices_failure_stage(error: &str) -> &'static str {
    let lowered = error.to_ascii_lowercase();
    if [
        "bestpractices bundle",
        "bundle manifest",
        "universal bundle",
        "role bundle",
    ]
    .iter()
    .any(|needle| lowered.contains(needle))
    {
        "bestpractices_bundle"
    } else {
        "bestpractices_refresh"
    }
}

/// Records the library fingerprint, manifest identity, and any pieces that
/// resolve against the library before a bundle failure aborts the step.
fn record_bundle_failure_context(
    audit: &mut BestPracticesAudit,
    library: &SidecarLibrary,
    manifest: Option<&BundleManifest>,
    role: ActorRole,
) {
    audit.memory_version = Some(library.fingerprint());
    if let Some(manifest) = manifest {
        audit.bundle_manifest = Some("bundles.json".to_string());
        let mut ids = manifest.universal.clone();
        if let Some(role_ids) = manifest.roles.get(role.as_str()) {
            ids.extend(role_ids.iter().cloned());
        }
        let known: Vec<String> = ids
            .into_iter()
            .filter(|id| library.sections().iter().any(|piece| piece.id == *id))
            .collect();
        let resolved = library.resolve(&known);
        audit.kept_pieces = resolved
            .iter()
            .map(|piece| {
                KeptPieceAudit::new(
                    piece.id.clone(),
                    piece.document_id.clone(),
                    piece.char_count(),
                )
            })
            .collect();
        audit.total_chars = resolved.iter().map(|piece| piece.char_count()).sum();
    }
}

/// Finalizes an audit record against the constructed outcome and attaches it
/// to the outcome. Verifier steps in `verifying` always carry QA adherence:
/// when no QA line was parsed (including early failures/transcript-fetch
/// failures), the record flags it missing.
/// Summarizes turn gaps from a step's task transcript. Gaps are positive
/// differences between consecutive timestamped entries; the p50/p90 use the
/// nearest-rank method over the sorted gaps. Pure and deterministic for tests.
fn turn_latency_summary(entries: &[TranscriptEntry]) -> TurnLatencySummary {
    let assistant_turns = entries
        .iter()
        .filter(|entry| entry.speaker == "assistant")
        .count();
    let mut gaps: Vec<u64> = entries
        .windows(2)
        .filter_map(|window| {
            let ms = window[1]
                .at
                .signed_duration_since(window[0].at)
                .num_milliseconds();
            (ms > 0).then_some(ms as u64)
        })
        .collect();
    gaps.sort_unstable();
    let percentile = |p: usize, len: usize| -> Option<u64> {
        if len == 0 {
            return None;
        }
        let rank = (len * p).div_ceil(100).max(1);
        gaps.get(rank.saturating_sub(1).min(len - 1)).copied()
    };
    TurnLatencySummary {
        assistant_turns,
        median_gap_ms: percentile(50, gaps.len()),
        p90_gap_ms: percentile(90, gaps.len()),
        max_gap_ms: gaps.last().copied(),
    }
}

/// Attaches wall-clock step/queue timings to an outcome's audit record when
/// one is present, leaving legacy/early outcomes untouched.
fn attach_step_timing(outcome: &mut RoleOutcome, step_duration_ms: u64, queue_wait_ms: u64) {
    if let Some(audit) = outcome.audit.as_mut() {
        audit.step_duration_ms = Some(step_duration_ms);
        audit.queue_wait_ms = Some(queue_wait_ms);
    }
}

fn attach_step_audit(
    mut audit: BestPracticesAudit,
    role: ActorRole,
    status: Status,
    outcome: RoleOutcome,
) -> RoleOutcome {
    audit.outcome = audit_step_outcome(&outcome.kind);
    if role == ActorRole::Verifier && status == Status::Verifying && audit.qa_adherence.is_none() {
        audit.qa_adherence = Some(QaAdherence::Missing);
    }
    audit.timestamp = unicron_core::time::now();
    outcome.with_audit(audit)
}

/// Marks the failure stage on the audit, attaches it to the failed outcome,
/// and applies verifier QA missing flags.
fn failed_step(
    mut audit: BestPracticesAudit,
    role: ActorRole,
    status: Status,
    stage: &str,
    _session_id: Option<String>,
    _summary: String,
    outcome: RoleOutcome,
) -> RoleOutcome {
    audit.failure_stage = Some(stage.to_string());
    attach_step_audit(audit, role, status, outcome)
}

/// The prompt delivered to a role's session: the ticket's proposal and
/// documentation, the step's ask, and the verdict protocol. Bestpractices
/// content reaches a task prompt only through the deterministic sidecar role
/// bundle memory.
#[cfg(test)]
fn build_prompt(ticket: &Ticket, role: ActorRole) -> String {
    build_prompt_with_sections(ticket, role, &[])
}

/// The task prompt with project-memory guardrails rendered from the given
/// kept pieces ahead of the ticket context and step ask. No fixed baseline
/// sidecar text is prepended. Callers/tests without guardrails get the full
/// ticket context without guardrails.
#[cfg(test)]
fn build_prompt_with_sections(
    ticket: &Ticket,
    role: ActorRole,
    sections: &[&unicron_config::SidecarSection],
) -> String {
    let body = render_memory_body(sections.iter().map(|section| {
        (
            section.id.as_str(),
            section.document_id.as_str(),
            section.text.as_str(),
        )
    }));
    let kept_ids: Vec<String> = sections.iter().map(|section| section.id.clone()).collect();
    let preflight_summary = ticket
        .environment_preflight
        .as_ref()
        .map(EnvironmentPreflight::prompt_summary);
    let preflight = preflight_summary.as_deref().map(|summary| PromptPreflight {
        summary,
        source: PreflightPromptSource::Change,
    });
    build_task_prompt_inner(ticket, role, &body, &kept_ids, preflight, None, true)
}

/// Role-invariant verdict protocol block: the stable leading prefix of every
/// task prompt (harden-factory-run-quality D5). Role-specific verdict details
/// (the planner's change id, the gatekeeper's proposed review note) follow in
/// the role block.
fn verdict_protocol_block() -> &'static str {
    "## Verdict protocol\n\
     End your final message with a machine-readable verdict line \
     (`unicron-verdict: ok`, `unicron-verdict: failed: <summary>`, \
     `unicron-verdict: failing-tests: <summary>`, \
     `unicron-verdict: contradictory-requirements: <reason>`, \
     `unicron-verdict: host-tool-missing: <tool>`). \
     Write the verdict on its own final plain line with no backticks, code \
     fences, or surrounding markup.\n"
}

/// Role-invariant operating rules block: the second stable leading prefix of
/// every task prompt. The batch-tool-call and repository-only-evidence rules
/// (D2/D5) reduce tool churn and close the `/tmp` evidence loophole.
fn operating_rules_block() -> &'static str {
    "## Operating rules\n\
     - Honor exact versions pinned in the proposal or design; use them instead of \
     researching latest versions.\n\
     - When requirements already determine the choice, choose one sensible default rather \
     than enumerating alternatives.\n\
     - Do not re-derive facts already present in the ticket context or environment preflight.\n\
     - Run host toolchain and Unix utilities on the host through the host bridge: common \
     commands (`tar`, `zip`, `unzip`, `jar`, `java`, `javac`, `mvn`) are PATH shims \
     executing on the host, and any other host tool can be run as \
     `unicron host-exec <tool> [args...]`; do not install tools in the container. If a host \
     command reports `UNICRON_HOST_TOOL_MISSING: <tool>` or a preflight-confirmed required \
     host tool is unavailable, end with `unicron-verdict: host-tool-missing: <tool>` naming \
     the exact executable basename instead of falling back or reporting a generic failure. \
     Never request installation for a language name, target triple (for example \
     `wasm32-unknown-unknown`), version string, or preflight-available tool.\n\
     - Avoid redundant reading: rely on the ticket context, change artifacts, and guardrails \
     already in this prompt; do not re-read guardrails already in the prompt, do not open \
     OpenSpec workflow-guide skills or CLI help unless required, prefer \
     `openspec instructions` when CLI guidance is needed, and bound long file or shell \
     output. Do not dump large multi-file output into the transcript.\n\
     - Do not scan sibling tickets' proposals, designs, tasks, preflights, or verification \
     plans for style or templates, and never dump the full PRD manifest or source document; \
     use the shapes and source excerpt in this prompt, and read only a bounded relevant slice \
     when a specific fact is missing.\n\
     - When a specific guardrail piece beyond the compact role bundle is needed, consult \
     the project lookup library path named in the prompt only with bounded reads on demand; \
     never read the whole lookup library into the conversation.\n\
     - Avoid duplicate work: do not re-run the same build or test suite within a role \
     unless inputs changed.\n\
     - Use CodeGraph for symbol lookup in non-trivial indexed codebases; read known paths \
     directly for tiny or new workspaces, or when CodeGraph output omits the source.\n\
     - Prefer `cmp`/`sha256sum`/`tee`/`diff`-style byte checks over shell-capture tricks.\n\
     - Batch related shell, build, and test actions into fewer tool calls instead of one \
     command per turn.\n\
     - Never leave harnesses, scripts, or evidence only in `/tmp` or paths outside the \
     repository; keep repeatable tests and evidence inside the repository and save logs \
     under the change's `evidence/` directory.\n"
}

fn attestation_block(kept_ids: &[&str]) -> String {
    format!(
        "\n## Best practices compliance report\n\
         In your final assistant message, report at most {MAX_PRACTICE_ATTESTATION_LINES} \
         decisive guardrails on plain `{PRACTICE_PREFIX}` lines naming kept piece ids from \
         this step (kept ids: {}), using exactly:\n\
         `{PRACTICE_PREFIX} <piece-id> applied — <concrete evidence from this work>`\n\
         `{PRACTICE_PREFIX} <piece-id> waived — <reason>`\n\
         Do not write one line per kept piece; pick the most decisive applied guardrails and \
         any waivers. Never attest piece ids that were not kept for this step.\n",
        kept_ids.join(", ")
    )
}

/// Previous-attempt context: verifier retries keep the verified-artifact
/// wording, other roles/statuses receive a generic failed-attempt section
/// (harden-factory-run-quality D4).
fn push_failure_context(prompt: &mut String, ticket: &Ticket, role: ActorRole) {
    let Some(record) = ticket.failure_history.last() else {
        return;
    };
    if record.summary.trim().is_empty() {
        return;
    }
    if role == ActorRole::Verifier && ticket.status == Status::Verifying {
        prompt.push_str(&format!(
            "\n## Previous verification attempt failed\n{}\nAddress this failure in this \
             attempt and make sure every required artifact exists at the exact path named in \
             your step.\n",
            record.summary.trim()
        ));
    } else {
        prompt.push_str(&format!(
            "\n## Previous attempt failed\n{}\nAddress this failure in this attempt and \
             make sure every required artifact exists at the exact path named in your step.\n",
            record.summary.trim()
        ));
    }
}

fn push_role_version_guidance(prompt: &mut String, role: ActorRole) {
    match role {
        ActorRole::Planner => prompt.push_str(
            "\nAs the planner, record exact pinned versions of direct dependencies, build/test \
             plugins, and named toolchain commands in `design.md`, or the project-provided \
             exact version-resolution rule when no pin is chosen.\n",
        ),
        ActorRole::Implementer
        | ActorRole::Verifier
        | ActorRole::Gatekeeper
        | ActorRole::UxResearcher
        | ActorRole::ProductDesigner
        | ActorRole::FrontendEngineer
        | ActorRole::DataEngineer
        | ActorRole::AiMlEngineer
        | ActorRole::PlatformEngineer
        | ActorRole::SecurityEngineer
        | ActorRole::TechnicalWriter
        | ActorRole::DevopsReleaseEngineer
        | ActorRole::SiteReliabilityEngineer
        | ActorRole::SupportEngineer
        | ActorRole::PrivacyComplianceEngineer => {
            prompt.push_str(&format!(
                "\nAs the {role}, use the pinned versions from the design or proposal and do not \
                 re-research latest versions unless a pin is missing or incompatible.\n"
            ));
        }
        ActorRole::Human | ActorRole::System => {}
    }
}

fn push_verifier_instructions(prompt: &mut String, ticket: &Ticket) {
    let change_dir = ticket
        .openspec
        .as_ref()
        .map(|link| format!("openspec/changes/{}/", link.change_id));
    let (results_target, manifest_target, proof_target, evidence_dir) = match change_dir.as_deref()
    {
        Some(dir) => (
            format!("`{dir}test-results.json`"),
            format!("`{dir}intent-proof.json`"),
            format!("`{dir}proofs/IntentProofs.lean`"),
            format!("{dir}evidence/"),
        ),
        None => (
            "`test-results.json` in the OpenSpec change directory".to_string(),
            "`intent-proof.json` in the OpenSpec change directory".to_string(),
            "`proofs/IntentProofs.lean` in the OpenSpec change directory".to_string(),
            "`evidence/` inside the OpenSpec change directory".to_string(),
        ),
    };
    let browser_facing = ticket.is_browser_facing();
    let valid_human_browser = browser_facing
        && ticket
            .browser_verification
            .as_ref()
            .is_some_and(BrowserVerification::is_valid);
    let browser_failure_exception = if valid_human_browser {
        " A valid recorded human browser verification decision satisfies the browser-verification \
         gate (see \"Recorded human browser verification\" above): if browser E2E is unavailable, \
         record browser E2E as `not_run` or `manual` with honest evidence as appropriate and do \
         NOT report `unicron-verdict: failed` solely because browser E2E could not run; the \
         recorded human sign-off/waiver satisfies Done. Other applicable suites that cannot run \
         still require `not_run` and a failed verdict naming the blocker."
    } else if browser_facing {
        " This browser-facing ticket has no valid recorded human browser sign-off or waiver, so an \
         unavailable browser E2E suite remains an applicable suite failure: record `not_run` and \
         report `unicron-verdict: failed` naming the blocker."
    } else {
        ""
    };
    push_browser_verification_context(prompt, ticket);
    prompt.push_str(&format!(
        "\nAs the verifier, record what actually ran: write {results_target} in the test-results \
         shape \
         `{{\"unit\": {{\"passed\": true, \"summary\": \"…\", \"status\": \"executed\", \
         \"evidence\": [\"tests/…\", \"{evidence_dir}unit.log\"], \
         \"output_ref\": \"{evidence_dir}unit.log\"}}, \"integration\": {{…}}, \
         \"host_e2e\": null, \"residual_risk\": null}}`, plus browser `\"e2e\"` when \
         the ticket is browser-facing; executed browser E2E results declare \
         `\"browser_engine\"` and repository-relative `\"browser_runner_evidence\"` \
         (host/fake-DOM harnesses belong under `host_e2e` or integration, never browser \
         `e2e`){}; `host_e2e` is a distinct optional suite{}. \
         Every required suite declares an explicit `\"status\"`: `executed` only when the \
         suite actually ran (non-empty summary, at least one repository-relative `evidence` \
         path, repository-relative `output_ref`); `inapplicable` only for a non-browser \
         required suite whose summary explains why it does not apply, with a non-empty \
         top-level `residual_risk` (a browser-facing browser E2E suite can never be \
         inapplicable or satisfied by a host/fake-DOM harness); `manual` and `not_run` never \
         satisfy Done. A browser-facing ticket needs executed browser E2E or a recorded human \
         manual-smoke sign-off/waiver; agents cannot self-record that human decision. Run every applicable \
         suite; when an applicable suite cannot run, record `not_run` and report \
         `{VERDICT_PREFIX} failed: <summary>` naming the blocker.{browser_failure_exception} Keep repeatable tests and \
         evidence logs inside the repository (for example under `{evidence_dir}`); never \
         use `/tmp`, absolute, URL-like, or `tmp/` paths. Report \
         `{VERDICT_PREFIX} failing-tests: <summary>` when suites fail. Unicron runs the \
         post-Done project lifecycle itself; do not archive, commit, or clean up the project. \
         Also formalize the proposal's outcomes for evidence-binding Lean intent proof \
         verification (binding claim metadata, artifact digests, and recorded suite outcomes \
         only, never proving runtime behavior or correctness): write \
         {manifest_target} declaring `change_id` and a non-empty `claims` list, where each \
         claim has a unique `id`, non-empty `outcome_id`, `statement`, `artifacts` entries \
         with relative `path` and `kind` of `proposal`, `built_code`, or `test_code` (at \
         least one of each, pointing at the actual proposal and built/test code files), \
         non-empty `required_suites` drawn from `unit`, `integration`, `e2e`, and a \
         `theorem` field holding only the bare Lean identifier declared inside \
         `namespace UnicronProofs` (for example `claim_demo_outcome`, never \
         `UnicronProofs.claim_demo_outcome`; use only ASCII letters, digits, `_`, or `'`, \
         starting with a letter or `_`). Multiple claims may share one `outcome_id` when they \
         prove distinct aspects of that outcome, as long as their claim `id`, `theorem`, and \
         normalized safe claim id remain unique. Write {proof_target} importing \
         `Unicron.Intent` and \
         `UnicronGenerated`; after the imports and before `namespace UnicronProofs`, set \
         `set_option maxRecDepth 100000` because `by decide` over long \
         statements/evidence can exceed Lean's default recursion depth; inside the namespace \
         open `Unicron.Intent` and, for each claim, define its `theorem` matching the \
         manifest field with the conjunction of \
         `(UnicronGenerated.claim_<safe>).id = \"<id>\"`, \
         `(UnicronGenerated.claim_<safe>).outcomeId = \"<outcome_id>\"`, \
         `(UnicronGenerated.claim_<safe>).statement = \"<statement>\"`, and \
         `(UnicronGenerated.claim_<safe>).holds UnicronGenerated.evidence`, proved by \
         `by decide`, where `<safe>` replaces non-alphanumeric/underscore characters of the \
         claim `id` with `_` (prefix `c_` if it starts with a digit). All three files must \
         exist at these exact project-relative paths; a missing or misplaced file fails \
         verification. Unicron generates the evidence/claims module from the actual file \
         digests and recorded suites, runs Lean, and rejects missing theorems, metadata \
         mismatches, `sorry`, and any axiom outside `propext`, `Quot.sound`, and \
         `Classical.choice`. Lean verification is project-agnostic: Unicron's dedicated \
         verifier service supplies Lean and the embedded `Unicron.Intent` and generated \
         `UnicronGenerated` modules for any project regardless of its language or \
         toolchain — they are not project dependencies. Do not search the project or host \
         toolchain for `lean`, `lake`, `Unicron.Intent`, or `UnicronGenerated`, and do not \
         try to run Lean yourself; Unicron runs Lean after your step.\n",
        if browser_facing {
            " (this ticket is browser-facing)"
        } else {
            ""
        },
        if browser_facing {
            "; browser verification must be an executed browser E2E pass or a recorded human manual-smoke sign-off/waiver, and agents cannot self-record that human decision"
        } else {
            ""
        }
    ));
    prompt.push_str(&format!(
        "\nAs the verifier, state whether the verified artifacts satisfy the bestpractices \
         guardrails applied in this step on its own plain line in your final assistant \
         message using exactly one of these formats:\n\
         `{QA_PREFIX} pass — <summary>`\n\
         `{QA_PREFIX} fail — <reason>`\n"
    ));
}

fn preflight_for_ticket(ticket: &Ticket, root: Option<&Path>) -> Option<EnvironmentPreflight> {
    ticket.environment_preflight.clone().or_else(|| {
        let root = root?;
        let change_id = ticket.openspec.as_ref()?.change_id.as_str();
        read_environment_preflight(root, change_id)
    })
}

fn preflight_summary_for_prompt(ticket: &Ticket, root: Option<&Path>) -> Option<String> {
    Some(preflight_for_ticket(ticket, root)?.prompt_summary())
}

/// Where a planner's preflight summary came from, so the prompt can name its
/// precedence: the linked change's canonical preflight wins; the shared
/// project cache is fallback guidance only (design D3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreflightPromptSource {
    Change,
    ProjectCache,
}

/// A preflight summary paired with its source for prompt rendering.
#[derive(Debug, Clone, Copy)]
struct PromptPreflight<'a> {
    summary: &'a str,
    source: PreflightPromptSource,
}

/// Best-effort refresh of the shared project preflight cache from the change's
/// canonical `environment-preflight.json`, so later planner tickets reuse it.
fn cache_project_preflight_from_change(root: &Path, change_id: &str) {
    let Some(preflight) = read_environment_preflight(root, change_id) else {
        return;
    };
    if let Err(error) = unicron_config::ensure_project_memory_git_exclude(root) {
        warn!(
            project = %root.display(),
            change = %change_id,
            "failed to install git exclusion for shared project preflight cache: {error}"
        );
        return;
    }
    if let Err(error) = write_project_preflight(root, &preflight) {
        warn!(
            project = %root.display(),
            change = %change_id,
            "failed to refresh shared project environment preflight cache: {error}"
        );
    }
}

fn role_consumes_preflight(role: ActorRole) -> bool {
    !matches!(
        role,
        ActorRole::Planner | ActorRole::Human | ActorRole::System
    )
}

fn project_preflight_summary_for_prompt(root: Option<&Path>) -> Option<String> {
    Some(read_project_preflight(root?)?.prompt_summary())
}

/// Retry context for a gatekeeper reviewing a Proposed ticket whose latest
/// Proposal gate review was refused (design D5): the latest refusal's unmet
/// criteria tell the gatekeeper what to correct.
fn push_proposed_review_refusal(prompt: &mut String, ticket: &Ticket, role: ActorRole) {
    if role != ActorRole::Gatekeeper || ticket.status != Status::Proposed {
        return;
    }
    let Some(result) = ticket.latest_gate_result(GateKind::Proposal) else {
        return;
    };
    if result.approved || result.unmet_criteria.is_empty() {
        return;
    }
    let criteria = result
        .unmet_criteria
        .iter()
        .map(|criterion| format!("- {criterion}"))
        .collect::<Vec<_>>()
        .join("\n");
    prompt.push_str(&format!(
        "\n## Previous review refusal\n\
         Your previous Proposed review refused the proposal with these unmet criteria:\n{criteria}\n\
         Correct the proposal and/or the linked change's verification-plan.json and \
         environment-preflight.json (canonical preflight shape) in this attempt so the review \
         can pass; end with `{VERDICT_PREFIX} ok` when resolved or `{VERDICT_PREFIX} failed: \
         <summary>` naming the remaining blocker.\n"
    ));
}

/// Remediation context for a Ready gatekeeper (design D4): the refused
/// Definition of Ready criteria the gatekeeper must repair.
fn push_dor_remediation_context(prompt: &mut String, ticket: &Ticket, role: ActorRole) {
    if role != ActorRole::Gatekeeper || ticket.status != Status::Ready {
        return;
    }
    let Some(result) = ticket.latest_gate_result(GateKind::DefinitionOfReady) else {
        return;
    };
    if result.approved || result.unmet_criteria.is_empty() {
        return;
    }
    let criteria = result
        .unmet_criteria
        .iter()
        .map(|criterion| format!("- {criterion}"))
        .collect::<Vec<_>>()
        .join("\n");
    prompt.push_str(&format!(
        "\n## Definition of Ready refusal\n\
         The Definition of Ready gate refused the ticket with these unmet criteria:\n{criteria}\n\
         Repair the linked change's verification-plan.json and/or environment-preflight.json \
         to satisfy every criterion; do not implement application code, and preserve the \
         recorded human approval.\n"
    ));
}

/// Shared task-prompt builder. Role-invariant verdict protocol and operating
/// rules form a stable leading prefix before dynamic content: project-memory
/// guardrails, canonical preflight summary, ticket context, retry failure
/// context, the step ask, and role-specific blocks. `build_task_prompt` keeps
/// the full ticket context for standalone/direct callers; a live role step
/// already delivered the ticket context and step ask in its tool-free
/// needfulness prompt, so it uses the follow-up form that references that
/// earlier turn instead of sending the same large sections twice.
#[cfg(test)]
fn build_task_prompt(
    ticket: &Ticket,
    role: ActorRole,
    guardrail_body: &str,
    kept_ids: &[String],
    preflight_summary: Option<&str>,
    lookup_path: Option<&str>,
) -> String {
    build_task_prompt_inner(
        ticket,
        role,
        guardrail_body,
        kept_ids,
        preflight_summary.map(|summary| PromptPreflight {
            summary,
            source: PreflightPromptSource::ProjectCache,
        }),
        lookup_path,
        true,
    )
}

fn build_task_prompt_inner(
    ticket: &Ticket,
    role: ActorRole,
    guardrail_body: &str,
    kept_ids: &[String],
    preflight: Option<PromptPreflight<'_>>,
    lookup_path: Option<&str>,
    include_ticket_context: bool,
) -> String {
    let mut prompt = String::new();
    prompt.push_str(verdict_protocol_block());
    prompt.push('\n');
    prompt.push_str(operating_rules_block());
    if !guardrail_body.is_empty() {
        prompt.push_str(
            "\n## Project memory guardrails\n\
             These guardrails come from this role's deterministic project memory bundle.\n\n",
        );
        prompt.push_str(guardrail_body);
        if let Some(lookup) = lookup_path {
            prompt.push_str(&format!(
                "\nOptional on-demand lookup library: `{lookup}` — consult it with bounded reads only when a specific piece beyond this compact role bundle is needed; never inject or dump the full lookup library.\n"
            ));
        }
        if !kept_ids.is_empty() {
            let ids: Vec<&str> = kept_ids.iter().map(String::as_str).collect();
            prompt.push_str(&attestation_block(&ids));
        }
        prompt.push('\n');
    }
    if role == ActorRole::Planner {
        if let Some(preflight) = preflight {
            match preflight.source {
                PreflightPromptSource::Change => prompt.push_str(&format!(
                    "\n## Change environment preflight\n\
                     This canonical preflight came from this ticket's linked change. Copy or adapt it into this change's `environment-preflight.json` and run only targeted read-only probes for missing or stale entries; do not repeat broad toolchain discovery.\n\n{}\n",
                    preflight.summary
                )),
                PreflightPromptSource::ProjectCache => prompt.push_str(&format!(
                    "\n## Shared project environment preflight\n\
                     This is the fallback cached project preflight recorded for the project by an earlier planner step (the linked change has no preflight summary yet). Copy or adapt it into this change's `environment-preflight.json` and run only targeted read-only probes for missing or stale entries; do not repeat broad toolchain discovery.\n\n{}\n",
                    preflight.summary
                )),
            }
        }
    } else if role_consumes_preflight(role) {
        if let Some(preflight) = preflight {
            prompt.push_str(&format!(
                "\n## Canonical environment preflight\n\
                 Consume this recorded environment evidence instead of repeating broad environment discovery; run only targeted read-only revalidation when the plan changed, the preflight is missing/stale, or a probe does not match a planned command.\n\n{}\n",
                preflight.summary
            ));
        } else {
            prompt.push_str(
                "\n## Canonical environment preflight\nNo canonical environment-preflight.json summary is attached yet; rely on the linked change's preflight artifact when present and record only targeted read-only probes when evidence is missing or stale.\n",
            );
        }
    }
    if (role == ActorRole::Planner || role_consumes_preflight(role))
        && let Some(error) = ticket
            .environment_preflight_error
            .as_deref()
            .map(str::trim)
            .filter(|error| !error.is_empty())
    {
        prompt.push_str(&format!(
            "\n## Environment preflight parse error\n\
             The linked change's `environment-preflight.json` exists but failed parse or validation: {error}\n\
             Repair the artifact rather than assuming no preflight exists; use only targeted read-only probes or the host bridge and write the canonical shape below.\n\
             {ENVIRONMENT_PREFLIGHT_SHAPE}\n"
        ));
    }
    if include_ticket_context {
        prompt.push('\n');
        push_ticket_intro(&mut prompt, ticket, role);
        push_ticket_details(&mut prompt, ticket);
        push_failure_context(&mut prompt, ticket, role);
        push_proposed_review_refusal(&mut prompt, ticket, role);
        push_dor_remediation_context(&mut prompt, ticket, role);
        prompt.push_str(&format!(
            "\n## Your step\n{}\n",
            step_ask(
                ticket.status,
                role,
                ticket.openspec.as_ref().map(|link| link.change_id.as_str())
            )
        ));
    } else {
        prompt.push_str(&format!(
            "\nThe ticket context and your step ask were delivered in this step's needfulness turn of this session; reuse the ticket context already in this session above (prefer the latest needfulness turn when this session contains earlier attempts) and carry out the {role} step for ticket {} (\"{}\") in status {}.\n",
            ticket.id, ticket.title, ticket.status
        ));
        push_failure_context(&mut prompt, ticket, role);
        push_proposed_review_refusal(&mut prompt, ticket, role);
        push_dor_remediation_context(&mut prompt, ticket, role);
    }
    if role == ActorRole::Planner {
        prompt.push_str(&format!(
            "\nAs the planner, end with `{VERDICT_PREFIX} ok: <change-id>` instead of a \
             bare `{VERDICT_PREFIX} ok`, where <change-id> is the id of the OpenSpec change \
             directory you drafted the proposal into under `openspec/changes/`.\n"
        ));
    }
    if role == ActorRole::Gatekeeper && ticket.status == Status::Proposed {
        prompt.push_str(&format!(
            "\nAs the gatekeeper, review the proposal itself: atomicity, Definition of Ready \
             inputs, verification-plan runnability, contradictions, and the canonical \
             environment-preflight.json shape (`schema`, plain-string `environment`, `tools` \
             entries carrying `name`, `available`, `path`, `version`, `probe_command`, \
             `exit_code`, and bounded `probe_output`, and `missing_required`; probe host-only \
             tools through `unicron host-exec <tool> ...` and record host-bridge evidence in \
             canonical tools entries). Whether a human has approved is not yours to enforce — \
             when your review passes, end with `{VERDICT_PREFIX} ok` even though the ticket is \
             not approved yet; the system blocks it for proposal approval on its own. A \
             `{VERDICT_PREFIX} failed: <summary>` line records a Proposed review refusal and \
             leaves the ticket in Proposed for retry without counting as a repeated-failure \
             block; `{VERDICT_PREFIX} contradictory-requirements: <reason>` still escalates \
             immediately to blocked.\n"
        ));
    }
    if role == ActorRole::Gatekeeper && ticket.status == Status::Ready {
        prompt.push_str(&format!(
            "\nAs the gatekeeper at Ready, repair the linked change's verification-plan.json \
             and/or environment-preflight.json to satisfy the refused Definition of Ready \
             criteria above. Do not implement application code; use only targeted read-only \
             probes and the host bridge, preserve the recorded human approval, and write the \
             canonical environment preflight shape shown in your step ask. End with \
             `{VERDICT_PREFIX} ok` when repaired or `{VERDICT_PREFIX} failed: <summary>` naming \
             the blocker.\n"
        ));
    }
    if role == ActorRole::Verifier && ticket.status == Status::Verifying {
        push_verifier_instructions(&mut prompt, ticket);
    }
    push_role_version_guidance(&mut prompt, role);
    prompt
}

/// A pre-step gate for ticket work: before a role step runs, the runner asks
/// whether the ticket's project is ready (for example, bootstrapped with git,
/// OpenSpec, CodeGraph, and project `AGENTS.md`). A refusal consumes the
/// trigger without opening a session or touching the ticket; the reconcile
/// loop re-derives the trigger once the project becomes ready.
///
/// A successful check returns an admission token the runner keeps until the
/// role session has opened. Providers that coordinate admission with a live
/// project binding can put a lock guard in the token, keeping the checked
/// context valid through session start.
pub trait WorkGate: Send + Sync {
    fn ensure_ready<'a>(
        &'a self,
        ticket: &'a Ticket,
    ) -> BoxFuture<'a, Result<Box<dyn WorkAdmission>, String>>;

    /// Role-aware admission (design D4): gates that resolve the latest
    /// reusable open session for `(ticket, role)` override this; gates that
    /// do not need the trigger role delegate to [`Self::ensure_ready`].
    fn ensure_ready_for_role<'a>(
        &'a self,
        ticket: &'a Ticket,
        _role: ActorRole,
    ) -> BoxFuture<'a, Result<Box<dyn WorkAdmission>, String>> {
        self.ensure_ready(ticket)
    }
}

/// Opaque proof that a [`WorkGate`] admitted a ticket; held by the runner
/// until the role session opens/reuses and dropped afterwards. Production
/// gates implement it to hold a binding lock guard, expose the latest
/// reusable open session for the admitted role (claiming its step marker
/// under the lock), and record a freshly opened session while that lock is
/// still held, so a second worker's admission check sees the in-flight work
/// instead of starting duplicate work.
pub trait WorkAdmission: Send + Sync {
    /// The reusable open session selected by admission for this ticket and
    /// role (design D4), if any. The runner verifies model compatibility and
    /// reuses this handle instead of calling the gateway's `open`.
    fn reusable_session(&self) -> Option<unicron_core::ports::StoredSession> {
        None
    }

    /// Called by the runner after the role session has opened, while this
    /// admission token is still alive and before the token is dropped. Gates
    /// that serialize admission against persisted in-flight checks use it to
    /// persist the opened session and claim its step marker under the
    /// admission lock.
    fn record_session_opened<'a>(
        &'a self,
        _handle: &'a SessionHandle,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// Called by the runner when it reuses the admission-selected session for
    /// a step whose entry save (for example Ready → Implementing) advanced the
    /// ticket after admission initially claimed the marker. Gates that persist
    /// a reusable session's step marker refresh it to a time after that save
    /// while admission is still held, so reconcile and wake-up checks keep
    /// seeing the running step as in flight.
    fn refresh_reused_session<'a>(
        &'a self,
        _session_id: &'a str,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

impl WorkAdmission for () {}

struct SessionOpenFailure {
    stage: &'static str,
    summary: String,
    session_id: Option<String>,
}

/// A reusable stored session may be reused only when it is still open and
/// not closing and bound to the same ticket. In ticket-scoped mode the runner
/// reuses it across roles (switching agent/model) as long as the recorded
/// directory is unknown or matches the ticket's project directory. In
/// role-scoped mode it must match the requested role and recorded model.
fn reusable_session_matches(
    session: &StoredSession,
    ticket_id: TicketId,
    role: ActorRole,
    model: &str,
    directory: Option<&str>,
    scope: SessionScope,
) -> bool {
    let open = !session.closed && !session.closing && session.handle.ticket_id == ticket_id;
    if !open {
        return false;
    }
    match scope {
        SessionScope::Role => {
            session.handle.role == role && session.handle.model.as_deref() == Some(model)
        }
        SessionScope::Ticket => directory_compatible(session, directory),
    }
}

/// Directory compatibility for ticket-scoped reuse: a known recorded
/// directory must match the ticket's project directory; an unknown legacy
/// directory leaves compatibility uncertain, so reuse is preferred.
fn directory_compatible(session: &StoredSession, directory: Option<&str>) -> bool {
    match (session.directory.as_deref(), directory) {
        (Some(stored), Some(current)) => stored == current,
        _ => true,
    }
}

/// Outcome of switching a reused ticket session to a new role/model.
enum ReuseSwitchFailure {
    /// The remote session is gone (typed 404): the ledger row was closed and
    /// the caller opens a fresh session once.
    Gone { summary: String, session_id: String },
    /// A switch or ledger update failed for another reason: fail the step.
    Failed {
        stage: &'static str,
        summary: String,
        session_id: String,
    },
}

/// Typed gateway signals that the remote session no longer exists or is
/// closed, permitting a one-time fresh-session fallback on reuse.
fn session_gone_error(error: &GatewayError) -> bool {
    matches!(
        error,
        GatewayError::SessionNotFound(_) | GatewayError::SessionClosed(_)
    )
}

/// Called after the runner durably saves a ticket whose status reached
/// `Done`, so a composition root can immediately wake the next ticket in
/// exact project work order instead of waiting for its reconcile interval.
/// Implementations must be idempotent-safe with their own save paths: only
/// the production runner wires this hook, while dashboard/API saves wake the
/// next ticket through the server's `save_and_publish_locked`.
pub trait DoneWake: Send + Sync {
    fn wake_next<'a>(&'a self, ticket: &'a Ticket) -> BoxFuture<'a, Result<(), String>>;
}

impl std::fmt::Debug for dyn WorkAdmission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WorkAdmission(..)")
    }
}

/// Debug-friendly shared handle around a [`WorkGate`]; `RunnerOptions` keeps
/// its `Debug` derive without requiring every gate implementation to be
/// `Debug`.
#[derive(Clone)]
pub struct SharedWorkGate(Arc<dyn WorkGate>);

type ChangeLockMap = HashMap<(PathBuf, String), Arc<tokio::sync::Mutex<()>>>;

/// Shared execution locks for role steps, cloned via `Arc` across every role
/// worker through `RunnerOptions::step_locks`.
///
/// Project work is split into two lock classes: artifact-only roles that write
/// only their ticket's linked OpenSpec change artifacts hold a shared project
/// read lock, while roles that mutate project code, tests, shared docs, or
/// verification/lifecycle state hold an exclusive write lock for the whole
/// step (apply/lifecycle/commit included). Tokio's fair `RwLock` queue keeps a
/// waiting writer from starving behind an endless stream of artifact steps.
/// Trigger processing waits for its turn instead of acknowledging-and-dropping
/// on a busy project.
///
/// Artifact steps share the project read lock across different changes, but
/// tickets naming the same change id must not rewrite the same proposal,
/// verification plan, or preflight concurrently. An exclusive per-change
/// mutex (keyed by canonical project path plus change scope) is layered inside
/// the shared lane so same-change artifact steps serialize while independent
/// changes still run concurrently.
///
/// In addition, each ticket has its own async mutex serializing every trigger
/// for that ticket across role workers. Shared project read locks allow
/// concurrent planner sessions, so duplicate triggers for one ticket could
/// otherwise write the same change artifacts simultaneously; the per-ticket
/// lock makes the load, staleness recheck, step, and outcome persistence one
/// atomic claim for a ticket while different tickets still run concurrently.
/// Lock order is always ticket first, then project.
#[derive(Default)]
pub struct ProjectStepLocks {
    locks: std::sync::Mutex<HashMap<PathBuf, Arc<ProjectLock>>>,
    change_locks: std::sync::Mutex<ChangeLockMap>,
    /// Per-ticket execution mutexes keyed by canonical [`TicketId`] (the
    /// UUID value itself): held from before loading the ticket through the
    /// whole step, outcome persistence, fanout, and delegation. Kept separate
    /// from project locks so acquiring a ticket lock never re-enters or
    /// inverts the project lock order.
    ticket_locks: std::sync::Mutex<HashMap<TicketId, Arc<tokio::sync::Mutex<()>>>>,
}

#[derive(Default)]
struct ProjectLock {
    steps: Arc<tokio::sync::RwLock<()>>,
    /// Serializes `.unicron` memory/lookup materialization writes across
    /// concurrent artifact readers; the filesystem writes remain atomic.
    memory: Arc<tokio::sync::Mutex<()>>,
}

/// The project-step guard held for a role step: shared for artifact-only roles
/// (plus the exclusive per-change guard for that change scope), exclusive for
/// mutating roles. The guard fields are RAII-held; only the enum itself is
/// read.
#[allow(dead_code)]
enum ProjectStepGuard {
    Shared {
        _project: tokio::sync::OwnedRwLockReadGuard<()>,
        _change: tokio::sync::OwnedMutexGuard<()>,
    },
    Exclusive(tokio::sync::OwnedRwLockWriteGuard<()>),
}

impl std::fmt::Debug for ProjectStepLocks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProjectStepLocks(..)")
    }
}

fn project_lock_key(project_root: &Path) -> PathBuf {
    std::fs::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf())
}

impl ProjectStepLocks {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock_entry(&self, project_root: &Path) -> Arc<ProjectLock> {
        let key = project_lock_key(project_root);
        let mut locks = self
            .locks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        locks
            .entry(key)
            .or_insert_with(|| Arc::new(ProjectLock::default()))
            .clone()
    }

    fn change_lock_entry(
        &self,
        project_root: &Path,
        change_scope: &str,
    ) -> Arc<tokio::sync::Mutex<()>> {
        let key = (project_lock_key(project_root), change_scope.to_string());
        let mut locks = self
            .change_locks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        locks
            .entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    fn ticket_lock_entry(&self, ticket_id: TicketId) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .ticket_locks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        locks
            .entry(ticket_id)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Acquire the per-ticket execution lock. Same-ticket triggers wait here
    /// (before loading the ticket) and then recheck staleness; different
    /// ticket ids acquire independently.
    pub async fn lock_ticket(&self, ticket_id: TicketId) -> tokio::sync::OwnedMutexGuard<()> {
        self.ticket_lock_entry(ticket_id).lock_owned().await
    }
    /// Try to take the exclusive lock for `project_root` without waiting.
    /// Returns `None` when any step or lifecycle currently holds or waits for
    /// the project.
    pub fn try_lock_project(
        &self,
        project_root: &Path,
    ) -> Option<tokio::sync::OwnedRwLockWriteGuard<()>> {
        self.lock_entry(project_root)
            .steps
            .clone()
            .try_write_owned()
            .ok()
    }

    /// Acquire the exclusive project lock, waiting fairly behind any active
    /// artifact readers or mutating step.
    pub async fn lock_project_exclusive(
        &self,
        project_root: &Path,
    ) -> tokio::sync::OwnedRwLockWriteGuard<()> {
        self.lock_entry(project_root)
            .steps
            .clone()
            .write_owned()
            .await
    }

    /// Acquire the shared project lock for an artifact-only role step.
    pub async fn lock_project_shared(
        &self,
        project_root: &Path,
    ) -> tokio::sync::OwnedRwLockReadGuard<()> {
        self.lock_entry(project_root)
            .steps
            .clone()
            .read_owned()
            .await
    }

    /// Acquire the exclusive per-change guard inside the shared project lane.
    /// Two artifact steps for the same project and change scope serialize;
    /// steps for different change scopes proceed independently.
    pub async fn lock_change_exclusive(
        &self,
        project_root: &Path,
        change_scope: &str,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        self.change_lock_entry(project_root, change_scope)
            .lock_owned()
            .await
    }

    /// Acquire the full artifact-step guard: the shared project read lock
    /// followed by the exclusive per-change guard for `change_scope`.
    pub async fn lock_artifact_step(
        &self,
        project_root: &Path,
        change_scope: &str,
    ) -> (
        tokio::sync::OwnedRwLockReadGuard<()>,
        tokio::sync::OwnedMutexGuard<()>,
    ) {
        let project = self.lock_project_shared(project_root).await;
        let change = self.lock_change_exclusive(project_root, change_scope).await;
        (project, change)
    }

    /// Serialize `.unicron` memory/lookup materialization writes for one
    /// project across concurrent artifact steps.
    pub async fn lock_memory(&self, project_root: &Path) -> tokio::sync::OwnedMutexGuard<()> {
        self.lock_entry(project_root)
            .memory
            .clone()
            .lock_owned()
            .await
    }
}

/// Artifact-only roles write only their ticket's linked change artifacts and
/// therefore share the project step lock; every other role mutates project
/// code/tests/docs/verification state and takes the exclusive lock.
fn role_uses_shared_project_lock(role: ActorRole) -> bool {
    matches!(
        role,
        ActorRole::Planner
            | ActorRole::UxResearcher
            | ActorRole::ProductDesigner
            | ActorRole::Gatekeeper
    )
}

/// Whether a completed or skipped step is a pre-verification implementation
/// role whose work must be durably checkpointed before the runner applies the
/// outcome or delegates toward verification (design D6). The Ready implementer
/// entry gate has already moved the ticket to Implementing, so it is covered
/// by `(Implementing, Implementer)`.
fn is_pre_verification_implementation_step(status: Status, role: ActorRole) -> bool {
    matches!(
        (status, role),
        (Status::Implementing, ActorRole::Implementer)
            | (Status::FrontendEngineer, ActorRole::FrontendEngineer)
            | (Status::DataEngineer, ActorRole::DataEngineer)
            | (Status::AiMlEngineer, ActorRole::AiMlEngineer)
            | (Status::PlatformEngineer, ActorRole::PlatformEngineer)
            | (Status::SecurityEngineer, ActorRole::SecurityEngineer)
            | (Status::TechnicalWriter, ActorRole::TechnicalWriter)
    )
}

impl SharedWorkGate {
    pub fn new(gate: Arc<dyn WorkGate>) -> Self {
        Self(gate)
    }
}

impl std::fmt::Debug for SharedWorkGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SharedWorkGate(..)")
    }
}

/// Transcript snapshot/finalization port (audit-factory-runs design D3): the
/// runner snapshots a session's transcript after every role step and finalizes
/// a ticket's open sessions after it reaches `done` or `blocked`, without
/// coupling the orchestrator to server persistence or the OpenCode client.
pub trait TranscriptFinalizer: Send + Sync {
    /// Snapshot one session's transcript into the durable fallback.
    fn snapshot<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<(), String>>;

    /// Snapshot then close every open session linked to the ticket; returns
    /// the number of sessions finalized.
    fn finalize_ticket<'a>(&'a self, ticket_id: TicketId) -> BoxFuture<'a, Result<u32, String>>;

    /// Persist the binding of a session the runner just opened. Called before
    /// the runner releases its work admission so the server's in-flight check
    /// sees the session immediately instead of waiting for the asynchronous
    /// transcript mirror. Defaults to a no-op for test stacks without durable
    /// session storage.
    fn record_opened<'a>(
        &'a self,
        _handle: &'a SessionHandle,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// Close a ledger row whose remote session was discovered gone (typed
    /// `SessionNotFound`/404) so the next step opens a fresh session and
    /// terminal finalization does not try to snapshot/delete it again.
    /// Defaults to a no-op for test stacks without durable session storage.
    fn mark_session_closed<'a>(
        &'a self,
        _session_id: &'a str,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// Persist an opened session together with the project directory it runs
    /// in. Defaults to [`Self::record_opened`] for test stacks that do not
    /// track directories.
    fn record_opened_in<'a>(
        &'a self,
        handle: &'a SessionHandle,
        _directory: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), String>> {
        self.record_opened(handle)
    }

    /// Update a ticket-scoped session's current role/model and append the
    /// switch to its role history after successful agent/model switches.
    /// Defaults to a no-op for test stacks without durable session storage.
    fn record_session_switch<'a>(
        &'a self,
        _session_id: &'a str,
        _role: ActorRole,
        _model: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

/// Post-Done project lifecycle port (harden-factory-run-quality D3): once a
/// verifier's completed step satisfies every Definition-of-Done input except
/// the lifecycle report, the runner invokes this port to archive the change,
/// sync specs, refresh project guidance, and commit the result. A returned
/// error is recorded as a failed lifecycle report and refuses the Done
/// advance.
pub trait ProjectLifecycle: Send + Sync {
    /// Run the idempotent lifecycle for `ticket` in `project_root`.
    fn finalize_done<'a>(
        &'a self,
        ticket: &'a Ticket,
        project_root: &'a Path,
    ) -> BoxFuture<'a, Result<LifecycleReport, String>>;

    /// Durably checkpoint a completed or skipped pre-verification
    /// implementation handoff (design D6): validate the project repository,
    /// stage tracked changes excluding `.unicron/**`, and commit them when
    /// changes exist. The default is a no-op so lifecycle ports that only
    /// finalize Done keep compiling and existing tests advance unchanged.
    fn checkpoint_implementation<'a>(
        &'a self,
        ticket: &'a Ticket,
        project_root: &'a Path,
    ) -> BoxFuture<'a, Result<(), String>> {
        let _ = (ticket, project_root);
        Box::pin(async { Ok(()) })
    }
}

/// The result of asking the host to provide a tool a role step reported
/// missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostToolInstallOutcome {
    /// The tool is already present on the host.
    AlreadyAvailable,
    /// The host installed the tool without requiring approval.
    Installed,
    /// Installing the tool requires human approval or sudo credentials.
    ApprovalRequired(unicron_core::HostToolInstallRequest),
    /// The host has no curated package mapping for the tool; the operator must
    /// install it manually and the blocked status lists the guidance.
    ManualRequired { tool: String, guidance: String },
    /// Installing the tool failed.
    Failed(String),
}

/// Host-side tool provisioning port: the runner asks the host bridge to make
/// a missing tool available, receiving either readiness, an install request
/// requiring approval, or a failure.
pub trait HostToolProvisioner: Send + Sync {
    fn request_tool_install<'a>(
        &'a self,
        tool: &'a str,
    ) -> BoxFuture<'a, Result<HostToolInstallOutcome, String>>;

    /// Read-only host probe used when the canonical preflight has no entry for
    /// a requested tool: `Ok(true)` means the executable is available,
    /// `Ok(false)` means the host confirms it is absent, and `Err` means the
    /// host probe could not establish either. Never installs anything.
    fn probe_tool<'a>(&'a self, tool: &'a str) -> BoxFuture<'a, Result<bool, String>>;
}

/// Tuning for a [`RoleRunner`].
#[derive(Clone)]
pub struct RunnerOptions {
    /// Provider resolving the current bestpractices library for each role run
    /// (design D2). `None` falls back to the static [`Self::library`].
    pub bestpractices_provider: Option<Arc<dyn BestPracticesProvider>>,
    /// Static parsed bestpractices sidecar library: the fallback when no
    /// provider is configured. An empty library behaves like no library.
    pub library: Option<Arc<SidecarLibrary>>,
    /// Static sidecar bundle manifest paired with [`Self::library`]. Required
    /// when the static library is non-empty; a missing manifest fails the
    /// step with `bestpractices_bundle`.
    pub bundles: Option<Arc<BundleManifest>>,
    /// Maximum time allowed for the pre-save transcript snapshot. A 30-second
    /// default leaves room for a paginated message-list read while bounding
    /// persistence behind the runner. Tests may shorten it to keep deadlines
    /// deterministic.
    pub pre_save_snapshot_timeout: Duration,
    /// How long to wait between polls when the queue is empty.
    pub poll_interval: Duration,
    /// Consecutive-failure threshold for the repeatedly-failing-loop case
    /// (the `[orchestration]` `failure_threshold` override, else core's
    /// default).
    pub failure_threshold: u32,
    /// Pre-step readiness gate; `None` leaves the step ungated (the
    /// in-memory test stacks).
    pub work_gate: Option<SharedWorkGate>,
    /// The boot-time factory project binding (config `project.path`, when
    /// one was resolved at startup): the fallback for tickets that carry no
    /// project stamp — legacy rows created before per-ticket stamps (D4 of
    /// create-projects-on-volume). Stamped tickets address their own project
    /// and never read this. Where the planner's draft detection snapshots
    /// `openspec/changes/` and reads a drafted change's artifacts to attach
    /// it to the ticket (honest-step-completion D4/D5) for unstamped
    /// tickets. `None` — the in-memory test stacks — disables draft linking
    /// for them; a planner completion then advances nothing, as before this
    /// change.
    pub factory_root: Option<PathBuf>,
    /// The Lean executable used to verify intent proofs
    /// (`UNICRON_LEAN_BIN` or `lean` on PATH, resolved by the composition
    /// root; the runner itself reads no environment).
    pub lean_bin: PathBuf,
    /// Test-only seam: replaces the isolated verifier request so in-memory
    /// runner tests can exercise proof attachment without a worker service.
    #[doc(hidden)]
    pub proof_verifier: Option<fn(&Path, &str, &Path) -> IntentProofResult>,
    /// Private Unix socket for the isolated production intent proof worker.
    /// No in-process fallback is used if this is missing.
    pub proof_verifier_socket: Option<PathBuf>,
    /// Transcript snapshot/finalization port (audit-factory-runs design D3):
    /// snapshots after each role step and finalizes linked sessions when the
    /// ticket reaches `done` or `blocked`. `None` leaves the hooks inert (the
    /// in-memory runner tests).
    pub finalizer: Option<Arc<dyn TranscriptFinalizer>>,
    /// Post-Done project lifecycle port (harden-factory-run-quality D3).
    /// `None` leaves the lifecycle input unset, so a Done advance is refused
    /// by the gate's lifecycle criterion.
    pub lifecycle: Option<Arc<dyn ProjectLifecycle>>,
    /// Host-side tool provisioning port for `host-tool-missing` verdicts.
    /// `None` turns the missing tool into a failed step.
    pub host_tools: Option<Arc<dyn HostToolProvisioner>>,
    /// Ordered wake-up after the runner durably saves `Done`: the production
    /// server wires this to publish the next earliest unfinished ticket's
    /// trigger immediately instead of waiting for reconcile. `None` leaves
    /// the hook inert (the in-memory test stacks).
    pub done_wake: Option<Arc<dyn DoneWake>>,
    /// Shared per-project and per-ticket step locks: every role runner cloned
    /// from the same options serializes mutating work per project (shared
    /// read lock for artifact-only roles, exclusive write lock for mutating
    /// roles) and serializes duplicate triggers for the same ticket so two
    /// workers cannot run a ticket's step or write its change artifacts
    /// concurrently. Different tickets still run concurrently subject to the
    /// project lock; the lock order is always ticket first, then project.
    pub step_locks: Arc<ProjectStepLocks>,
    /// Session reuse scope: `Ticket` (default) reuses one shared session per
    /// ticket and switches agent/model as roles change; `Role` keeps the
    /// legacy `(ticket, role)` reuse behavior.
    pub session_scope: SessionScope,
}

impl std::fmt::Debug for RunnerOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunnerOptions")
            .field(
                "bestpractices_provider",
                &self
                    .bestpractices_provider
                    .as_ref()
                    .map(|_| "BestPracticesProvider"),
            )
            .field("library", &self.library)
            .field("bundles", &self.bundles)
            .field("pre_save_snapshot_timeout", &self.pre_save_snapshot_timeout)
            .field("poll_interval", &self.poll_interval)
            .field("failure_threshold", &self.failure_threshold)
            .field("work_gate", &self.work_gate)
            .field("factory_root", &self.factory_root)
            .field("lean_bin", &self.lean_bin)
            .field("proof_verifier", &self.proof_verifier.map(|_| "fn(..)"))
            .field("proof_verifier_socket", &self.proof_verifier_socket)
            .field(
                "finalizer",
                &self.finalizer.as_ref().map(|_| "TranscriptFinalizer"),
            )
            .field(
                "lifecycle",
                &self.lifecycle.as_ref().map(|_| "ProjectLifecycle"),
            )
            .field(
                "host_tools",
                &self.host_tools.as_ref().map(|_| "HostToolProvisioner"),
            )
            .field("done_wake", &self.done_wake.as_ref().map(|_| "DoneWake"))
            .field("step_locks", &self.step_locks)
            .field("session_scope", &self.session_scope)
            .finish()
    }
}

impl Default for RunnerOptions {
    fn default() -> Self {
        Self {
            bestpractices_provider: None,
            library: None,
            bundles: None,
            pre_save_snapshot_timeout: PRE_SAVE_SNAPSHOT_TIMEOUT,
            work_gate: None,
            poll_interval: DEFAULT_RUNNER_POLL_MS,
            failure_threshold: DEFAULT_FAILURE_THRESHOLD,
            factory_root: None,
            lean_bin: PathBuf::from("lean"),
            proof_verifier: None,
            proof_verifier_socket: None,
            finalizer: None,
            lifecycle: None,
            host_tools: None,
            done_wake: None,
            step_locks: Arc::new(ProjectStepLocks::new()),
            session_scope: SessionScope::Ticket,
        }
    }
}

/// Drives one role's share of the factory: consumes work triggers, runs the
/// role's step through the session gateway, applies the escalation engine,
/// and publishes every resulting domain event to the board fan-out.
///
/// Generic over the ports so the same runner runs against the NATS queue in
/// production and the in-memory stack in tests (the ports are not
/// dyn-compatible, so the composition is static).
pub struct RoleRunner<Q, G, R, F> {
    queue: Q,
    repo: R,
    gateway: G,
    fanout: F,
    models: RoleModels,
    engine: EscalationEngine,
    bestpractices_provider: Option<Arc<dyn BestPracticesProvider>>,
    library: Option<Arc<SidecarLibrary>>,
    bundles: Option<Arc<BundleManifest>>,
    pre_save_snapshot_timeout: Duration,
    work_gate: Option<SharedWorkGate>,
    poll_interval: Duration,
    factory_root: Option<PathBuf>,
    lean_bin: PathBuf,
    proof_verifier: Option<fn(&Path, &str, &Path) -> IntentProofResult>,
    proof_verifier_socket: Option<PathBuf>,
    finalizer: Option<Arc<dyn TranscriptFinalizer>>,
    lifecycle: Option<Arc<dyn ProjectLifecycle>>,
    host_tools: Option<Arc<dyn HostToolProvisioner>>,
    done_wake: Option<Arc<dyn DoneWake>>,
    step_locks: Arc<ProjectStepLocks>,
    session_scope: SessionScope,
}

impl<Q, G, R, F> RoleRunner<Q, G, R, F>
where
    Q: WorkQueue,
    G: SessionGateway,
    R: TicketRepository,
    F: EventFanout,
{
    pub fn new(
        queue: Q,
        repo: R,
        gateway: G,
        fanout: F,
        models: RoleModels,
        options: RunnerOptions,
    ) -> Self {
        let engine = EscalationEngine::new(options.failure_threshold);
        Self {
            queue,
            repo,
            gateway,
            fanout,
            models,
            engine,
            bestpractices_provider: options.bestpractices_provider,
            library: options.library,
            bundles: options.bundles,
            pre_save_snapshot_timeout: options.pre_save_snapshot_timeout,
            work_gate: options.work_gate,
            poll_interval: options.poll_interval,
            factory_root: options.factory_root,
            lean_bin: options.lean_bin,
            proof_verifier: options.proof_verifier,
            proof_verifier_socket: options.proof_verifier_socket,
            finalizer: options.finalizer,
            lifecycle: options.lifecycle,
            host_tools: options.host_tools,
            done_wake: options.done_wake,
            step_locks: options.step_locks,
            session_scope: options.session_scope,
        }
    }

    /// Access to the underlying ports (tests publish extra triggers or read
    /// tickets back through these).
    pub fn queue(&self) -> &Q {
        &self.queue
    }

    pub fn repo(&self) -> &R {
        &self.repo
    }

    pub fn gateway(&self) -> &G {
        &self.gateway
    }

    pub fn fanout(&self) -> &F {
        &self.fanout
    }

    /// Polls the queue once. `Ok(true)` when a trigger was received (whether
    /// or not it led to work), `Ok(false)` when the queue is empty.
    pub async fn run_once(&self) -> Result<bool, OrchestrationError> {
        let Some(trigger) = self.queue.receive().await? else {
            return Ok(false);
        };
        self.process_trigger(trigger).await?;
        Ok(true)
    }

    /// Processes triggers until the queue is empty or `max_steps` triggers
    /// have been processed (a delegation chain is finite, but the bound keeps
    /// a misconfigured pipeline from spinning forever).
    pub async fn run_until_idle(&self, max_steps: usize) -> Result<usize, OrchestrationError> {
        let mut processed = 0;
        while processed < max_steps && self.run_once().await? {
            processed += 1;
        }
        Ok(processed)
    }

    /// Polls the queue until `shutdown` flips to `true`. Per-trigger errors
    /// are logged and the loop continues — one poisoned trigger must not kill
    /// the runner.
    pub async fn run_loop(&self, mut shutdown: watch::Receiver<bool>) {
        loop {
            if *shutdown.borrow_and_update() {
                return;
            }
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        return;
                    }
                }
                result = self.run_once() => match result {
                    Ok(true) => {}
                    Ok(false) => tokio::time::sleep(self.poll_interval).await,
                    Err(error) => {
                        warn!("trigger processing failed, continuing: {error}");
                        tokio::time::sleep(self.poll_interval).await;
                    }
                },
            }
        }
    }

    /// One trigger: load the ticket, run the role's step, apply the
    /// escalation engine, advance/delegate on success, persist, fan out.
    ///
    /// Persistence is optimistic (design D2): each save point is a
    /// compare-and-swap, and on a conflict the trigger's unwritten decisions
    /// re-apply onto the fresh aggregate (see [`Self::persist`]).
    async fn process_trigger(&self, trigger: WorkTrigger) -> Result<(), OrchestrationError> {
        let Some(role) = trigger.role else {
            // Status without a configured role: no agent is invoked and the
            // ticket waits (agent-orchestration spec).
            debug!(
                ticket = %trigger.ticket_id,
                status = %trigger.status,
                "no role configured; the ticket waits"
            );
            return Ok(());
        };
        let Some(config_role) = config_role(role) else {
            warn!(ticket = %trigger.ticket_id, %role, "trigger for a non-agent role; ignoring");
            return Ok(());
        };
        // Atomic per-ticket claim: serialize duplicate triggers for this
        // ticket across every role worker sharing these locks, held through
        // the step, outcome persistence, fanout, and delegation. Acquired
        // before loading the ticket and before the project lock so a waiting
        // duplicate reloads the fresh ticket below and skips once the first
        // trigger advanced it. Different tickets remain independent.
        let _ticket_lock = self.step_locks.lock_ticket(trigger.ticket_id).await;
        let Some(mut ticket) = self.repo.get(trigger.ticket_id).await? else {
            warn!(ticket = %trigger.ticket_id, "trigger for an unknown ticket; dropping");
            return Ok(());
        };
        if ticket.status != trigger.status {
            // Stale trigger: the ticket moved on (advanced, was blocked, or
            // was completed) meanwhile; a newer trigger covers the work.
            debug!(
                ticket = %ticket.id,
                trigger_status = %trigger.status,
                ticket_status = %ticket.status,
                "stale trigger; skipping"
            );
            return Ok(());
        }
        // Coordinate project work across roles and tickets: artifact-only
        // roles take a shared lock, mutating roles take an exclusive lock held
        // through the step, its apply/lifecycle/commit work, and bootstrap
        // admission. Waiting in the fair lock queue keeps the trigger instead
        // of acknowledging-and-dropping it on a busy project.
        let locked_root = self.root_for(&ticket);
        let locked_change = ticket.openspec.as_ref().map(|link| link.change_id.clone());
        let _step_lock = match locked_root.as_deref() {
            Some(root) => Some(if role_uses_shared_project_lock(role) {
                // A ticket with an explicit or reserved change id gets an
                // exclusive per-change guard inside the shared project lane;
                // tickets without a linked change scope by ticket id so they
                // cannot serialize unrelated artifact work.
                let change_scope = match &locked_change {
                    Some(change_id) => format!("change:{change_id}"),
                    None => format!("ticket:{}", ticket.id),
                };
                let (project, change) = self
                    .step_locks
                    .lock_artifact_step(root, &change_scope)
                    .await;
                ProjectStepGuard::Shared {
                    _project: project,
                    _change: change,
                }
            } else {
                ProjectStepGuard::Exclusive(self.step_locks.lock_project_exclusive(root).await)
            }),
            None => None,
        };
        // Re-check after waiting: the ticket may have advanced, been blocked,
        // or changed project/change scope while this trigger queued for its
        // lock turn.
        let Some(fresh) = self.repo.get(trigger.ticket_id).await? else {
            warn!(ticket = %trigger.ticket_id, "ticket vanished while waiting for the project lock; dropping the trigger");
            return Ok(());
        };
        if fresh.status != trigger.status {
            debug!(
                ticket = %fresh.id,
                trigger_status = %trigger.status,
                ticket_status = %fresh.status,
                "stale trigger after project-lock wait; skipping"
            );
            return Ok(());
        }
        if locked_root.as_deref().is_some()
            && self.root_for(&fresh).as_deref() != locked_root.as_deref()
        {
            debug!(
                ticket = %fresh.id,
                "ticket project changed while waiting for the project lock; skipping"
            );
            return Ok(());
        }
        if locked_root.as_deref().is_some()
            && locked_change != fresh.openspec.as_ref().map(|link| link.change_id.clone())
        {
            debug!(
                ticket = %fresh.id,
                "ticket change scope changed while waiting for the artifact lock; skipping"
            );
            return Ok(());
        }
        ticket = fresh;
        // The gate's admission token stays alive through the pre-dispatch
        // rechecks and the session open below; it drops only once the session
        // has started (or the trigger aborts before dispatch).
        let mut admission: Option<Box<dyn WorkAdmission>> = None;
        if let Some(gate) = &self.work_gate {
            match gate.0.ensure_ready_for_role(&ticket, role).await {
                Ok(guard) => {
                    admission = Some(guard);
                    let Some(fresh) = self.repo.get(trigger.ticket_id).await? else {
                        debug!(
                            ticket = %trigger.ticket_id,
                            "ticket vanished while the bootstrap gate ran; dropping the trigger"
                        );
                        return Ok(());
                    };
                    if fresh.status != trigger.status {
                        debug!(
                            ticket = %fresh.id,
                            trigger_status = %trigger.status,
                            ticket_status = %fresh.status,
                            "ticket moved during bootstrap wait; skipping stale trigger"
                        );
                        return Ok(());
                    }
                    if fresh.project != ticket.project {
                        debug!(
                            ticket = %fresh.id,
                            checked_project = ?ticket.project,
                            fresh_project = ?fresh.project,
                            "ticket project changed during bootstrap wait; skipping unchecked project"
                        );
                        return Ok(());
                    }
                    ticket = fresh;
                }
                Err(error) => {
                    warn!(
                        ticket = %ticket.id,
                        "project bootstrap gate refused the step; skipping: {error}"
                    );
                    return Ok(());
                }
            }
        }

        // Definition-of-ready gate for a Ready implementer ticket: the entry
        // advance persists before the step so the board shows the ticket
        // implementing while the (minutes-long) step runs. The gate and its
        // refusal escalation are deterministic and local, so on a conflict
        // they re-run against the fresh aggregate (design D2).
        if role == ActorRole::Implementer && ticket.status == Status::Ready {
            let gate_events = ticket.events.len();
            match machine::advance(
                &mut ticket,
                Status::Implementing,
                Actor::system(),
                &RuleBasedGateDecider,
            ) {
                Ok(_) => {
                    let events = ticket.events[gate_events..].to_vec();
                    match self
                        .persist(&mut ticket, &trigger, &events, Step::Gate, false, None)
                        .await?
                    {
                        Persisted::Applied { events, .. } => {
                            self.publish_events(&events).await;
                            self.finalize_if_terminal(&ticket).await;
                        }
                        Persisted::Refused(events) => {
                            self.publish_events(&events).await;
                            self.finalize_if_terminal(&ticket).await;
                            return Ok(());
                        }
                        Persisted::Stale => return Ok(()),
                    }
                }
                Err(TransitionError::GateRefused { .. }) => {
                    // Spec (ticket-management): a proposal awaiting human
                    // review moves the ticket to blocked — the board prompts
                    // a human instead of the ticket waiting silently in
                    // ready. Other unmet criteria keep the recorded refusal
                    // (the reconcile loop skips them until human input).
                    self.record_gate_refusal(&mut ticket);
                    let events = ticket.events[gate_events..].to_vec();
                    match self
                        .persist(
                            &mut ticket,
                            &trigger,
                            &events,
                            Step::GateRefusal,
                            false,
                            None,
                        )
                        .await?
                    {
                        Persisted::Applied { events, .. } => {
                            self.publish_events(&events).await;
                            self.finalize_if_terminal(&ticket).await;
                        }
                        Persisted::Refused(events) => {
                            self.publish_events(&events).await;
                            self.finalize_if_terminal(&ticket).await;
                            return Ok(());
                        }
                        Persisted::Stale => return Ok(()),
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }

        // Every event appended from here on belongs to this step.
        let before = ticket.events.len();
        // The status the step's decisions start from: the trigger's status,
        // except for the implementer's entry advance above (the gate already
        // moved the ticket on). On a conflict the fresh aggregate is only
        // written when it is still at this status — the same stale-trigger
        // rule as at the load above (design D2).
        let step_start_status = ticket.status;

        // Final-status precheck (design D2): refresh on-disk test-results and
        // intent-proof inputs and evaluate the non-lifecycle Definition of Done
        // prerequisites before opening the final-status session. When they
        // fail, record the DoD gate refusal and a failed step through the
        // normal escalation path without opening a privacy session or
        // delivering any prompt.
        let mut prechecked_failure = None;
        if is_final_status(ticket.status) {
            self.refresh_final_inputs(&mut ticket).await;
            let verdict = check_definition_of_done_without_lifecycle(&ticket);
            if !verdict.approved {
                let unmet_criteria = match machine::advance(
                    &mut ticket,
                    Status::Done,
                    Actor::agent(role, NO_SESSION_ACTOR),
                    &RuleBasedGateDecider,
                ) {
                    Err(TransitionError::GateRefused { unmet_criteria, .. }) => unmet_criteria,
                    Err(error) => {
                        warn!(
                            ticket = %ticket.id,
                            "could not record the prechecked definition-of-done refusal: {error}"
                        );
                        verdict.unmet_criteria
                    }
                    Ok(_) => verdict.unmet_criteria,
                };
                prechecked_failure = Some(RoleOutcome::failed(
                    None,
                    format!(
                        "the definition-of-done gate refused the advance: {}",
                        unmet_criteria.join("; ")
                    ),
                    unmet_criteria,
                ));
            }
        }

        // The planner's draft detection snapshots the ticket project's
        // change directories before the step runs (design D4): whatever
        // appears under `openspec/changes/` during the step is a draft
        // created by it. The root is the ticket's own stamp, falling back to
        // the boot-time factory root for unstamped tickets.
        let change_snapshot = match role {
            ActorRole::Planner => self.root_for(&ticket).map(|root| change_ids_on_disk(&root)),
            _ => None,
        };

        // Post-verification roles may add or change documentation and linked
        // change artifacts only: snapshot the ticket project's regular files
        // before the step so a completed or skipped outcome that changed
        // protected files can be converted into a failed step before apply.
        let post_verification_snapshot = if is_post_verification_status(ticket.status) {
            self.root_for(&ticket)
                .and_then(|root| snapshot_project_files(&root).map(|snapshot| (root, snapshot)))
        } else {
            None
        };

        let step_started = std::time::Instant::now();
        let step_queue_wait_ms = chrono::Utc::now()
            .signed_duration_since(trigger.at)
            .num_milliseconds()
            .max(0) as u64;
        let outcome = match prechecked_failure {
            Some(failure) => failure,
            None => {
                self.run_step_admitted(&ticket, role, config_role, change_snapshot, admission)
                    .await
            }
        };
        let step_duration_ms = step_started.elapsed().as_millis() as u64;
        let mut outcome = match &post_verification_snapshot {
            Some((root, before)) => {
                enforce_post_verification_guard(&ticket, role, outcome, root, before)
            }
            None => outcome,
        };
        attach_step_timing(&mut outcome, step_duration_ms, step_queue_wait_ms);
        if let Some(audit) = outcome.audit.as_ref() {
            info!(
                ticket = %ticket.id,
                %role,
                outcome = ?audit.outcome,
                step_duration_ms,
                queue_wait_ms = step_queue_wait_ms,
                turn_latency_ms = audit
                    .turn_latency
                    .as_ref()
                    .and_then(|latency| latency.max_gap_ms),
                assistant_turns = audit
                    .turn_latency
                    .as_ref()
                    .map(|latency| latency.assistant_turns),
                "role step timing"
            );
        }

        // Durable implementation checkpoint (design D6): a completed or
        // skipped pre-verification implementation handoff must checkpoint
        // through the lifecycle port before the outcome is applied or
        // delegated. A checkpoint error turns the outcome into a failed step
        // so escalation bounds retries and the ticket does not advance with
        // uncommitted implementation work.
        if matches!(
            outcome.kind,
            OutcomeKind::Completed | OutcomeKind::Skipped { .. }
        ) && is_pre_verification_implementation_step(ticket.status, role)
            && let Some(lifecycle) = self.lifecycle.as_ref()
        {
            let checkpoint_result = match self.root_for(&ticket) {
                Some(root) => lifecycle.checkpoint_implementation(&ticket, &root).await,
                None => {
                    Err("ticket has no project root for the implementation checkpoint".to_string())
                }
            };
            if let Err(error) = checkpoint_result {
                let audit = outcome.audit.clone().map(|mut audit| {
                    audit.outcome = StepOutcome::Failed;
                    audit.failure_stage = Some("implementation_checkpoint".to_string());
                    audit
                });
                let mut failed = RoleOutcome::failed(
                    outcome.session_id.clone(),
                    format!("implementation checkpoint failed: {error}"),
                    vec![format!("implementation-checkpoint: {error}")],
                );
                failed.change_id = outcome.change_id.clone();
                if let Some(audit) = audit {
                    failed = failed.with_audit(audit);
                }
                outcome = failed;
            }
        }

        // Snapshot the session transcript after the step, before applying the
        // step outcome (audit-factory-runs design D3). Best-effort: a snapshot
        // failure is logged and never blocks the persisted audit/transition.
        self.snapshot_after_step(&ticket, &outcome).await;

        // Audit, escalation engine, pipeline advance — then persist with
        // conflict re-apply (design D2). The step itself is never re-run.
        let mut lifecycle_checkpoint = None;
        let delegated = self
            .apply_step_outcome_inner(&mut ticket, role, &outcome, &mut lifecycle_checkpoint)
            .await;
        let step_events: Vec<DomainEvent> = ticket.events[before..].to_vec();
        match self
            .persist(
                &mut ticket,
                &trigger,
                &step_events,
                Step::Outcome {
                    role,
                    outcome: &outcome,
                    step_start_status,
                },
                delegated,
                lifecycle_checkpoint,
            )
            .await?
        {
            Persisted::Applied { delegated, events } => {
                // Board fan-out records the exact event batch from the
                // successful save, regardless of a later queue failure.
                self.publish_events(&events).await;
                // A terminal ticket finalizes every open linked session
                // (snapshot then close) after the successful save (design D3).
                self.finalize_if_terminal(&ticket).await;
                // A durable Done save wakes the next earliest unfinished
                // ticket in exact work order immediately (production runner).
                self.wake_next_after_done(&ticket).await;
                // On a completed step, delegate: the new status's role is
                // invoked via a fresh work trigger ("agents delegate to each
                // other").
                if delegated && ticket.status.default_role().is_some() {
                    let trigger = WorkTrigger::for_status(ticket.id, ticket.status);
                    info!(ticket = %ticket.id, to = %ticket.status, "delegating to the next role");
                    self.queue.publish(trigger).await?;
                }
                // A ready host tool retries the same role step at the same
                // status (the persisted step did not advance).
                if matches!(&outcome.kind, OutcomeKind::HostToolReady { .. })
                    && ticket.status == step_start_status
                    && ticket.status.default_role().is_some()
                {
                    let trigger = WorkTrigger::for_status(ticket.id, ticket.status);
                    info!(
                        ticket = %ticket.id,
                        status = %ticket.status,
                        "retrying role after host tool install"
                    );
                    self.queue.publish(trigger).await?;
                }
            }
            Persisted::Refused(events) => {
                self.publish_events(&events).await;
                self.finalize_if_terminal(&ticket).await;
            }
            Persisted::Stale => {
                // The ticket moved on mid-step (e.g. a human blocked it): no
                // transition was applied — the human's decision survives
                // (design D2). A newer trigger or the reconcile loop covers
                // the work.
            }
        }
        Ok(())
    }

    /// Persists one save point of a trigger with optimistic concurrency
    /// (design D2). On a [`StorageError::Conflict`] the trigger's unwritten
    /// decisions re-apply onto the fresh aggregate:
    ///
    /// - the fresh ticket is still at the status the decisions start from:
    ///   the decisions re-run on it — the domain operations are
    ///   deterministic and regenerate their events at the fresh sequence
    ///   numbers;
    /// - the fresh ticket moved on (a human decided mid-step): the step's
    ///   audit events append, renumbered at the fresh `next_sequence`, and
    ///   nothing else is written — the moved state is not touched.
    ///
    /// After [`STEP_REAPPLIES`] re-applies, agent outcomes become failed-step
    /// persistence; gate decisions keep re-evaluating fresh inputs with
    /// backoff. Shutdown cancels either retry through `run_loop`.
    /// Returns [`Persisted::Stale`] when the ticket moved on before the gate
    /// decisions could apply — the caller stops the trigger.
    async fn persist(
        &self,
        ticket: &mut Ticket,
        trigger: &WorkTrigger,
        pending_events: &[DomainEvent],
        step: Step<'_>,
        delegated: bool,
        mut lifecycle_checkpoint: Option<LifecycleCheckpoint>,
    ) -> Result<Persisted, OrchestrationError> {
        let mut delegated = delegated;
        let mut persisted_events = pending_events.to_vec();
        let mut attempt = 0;
        loop {
            match self.repo.save(ticket).await {
                Ok(()) => {
                    return Ok(
                        if matches!(&step, Step::Gate | Step::GateRefusal)
                            && ticket.status != Status::Implementing
                        {
                            Persisted::Refused(persisted_events)
                        } else {
                            Persisted::Applied {
                                delegated,
                                events: persisted_events,
                            }
                        },
                    );
                }
                Err(error @ StorageError::Conflict(_)) => {
                    if attempt >= STEP_REAPPLIES
                        && matches!(step, Step::Outcome { .. })
                        && lifecycle_checkpoint.is_none()
                    {
                        return self
                            .persist_contention_failure(
                                ticket,
                                trigger,
                                step,
                                pending_events,
                                error.to_string(),
                            )
                            .await;
                    }
                    if attempt >= STEP_REAPPLIES {
                        tokio::time::sleep(self.poll_interval.max(Duration::from_millis(10))).await;
                    }
                    attempt = attempt.saturating_add(1);
                    let Some(fresh) = self.repo.get(trigger.ticket_id).await? else {
                        warn!(
                            ticket = %trigger.ticket_id,
                            "the ticket vanished during a save conflict; dropping the trigger"
                        );
                        return Ok(Persisted::Stale);
                    };
                    if fresh.status != step.start_status(trigger.status) {
                        // The ticket moved on mid-trigger. For a gate save
                        // nothing was decided yet — the trigger is stale (the
                        // same rule as at load). For a step save the audit
                        // events still record what the step did (visible,
                        // not destructive — design D2).
                        match step {
                            Step::Gate | Step::GateRefusal => {
                                debug!(
                                    ticket = %trigger.ticket_id,
                                    fresh_status = %fresh.status,
                                    "the ticket moved on before the gate saved; dropping the trigger"
                                );
                                *ticket = fresh;
                                return Ok(Persisted::Stale);
                            }
                            Step::Outcome { .. } => {
                                debug!(
                                    ticket = %trigger.ticket_id,
                                    fresh_status = %fresh.status,
                                    "the ticket moved on during the step; recording its events without the transitions"
                                );
                                *ticket = fresh;
                                let audit_events: Vec<_> = pending_events
                                    .iter()
                                    .filter(|event| {
                                        matches!(
                                            event.kind,
                                            EventKind::AgentAction { .. }
                                                | EventKind::BestPracticesAudit { .. }
                                        )
                                    })
                                    .cloned()
                                    .collect();
                                let event_start = ticket.events.len();
                                ticket.append_replayed(audit_events);
                                persisted_events = ticket.events[event_start..].to_vec();
                                delegated = false;
                                continue;
                            }
                        }
                    }
                    // The fresh ticket is where the decisions start from:
                    // re-run them on it (they regenerate the events at the
                    // fresh sequence numbers).
                    *ticket = fresh;
                    let event_start = ticket.events.len();
                    delegated = false;
                    match step {
                        Step::Gate | Step::GateRefusal => match machine::advance(
                            ticket,
                            Status::Implementing,
                            Actor::system(),
                            &RuleBasedGateDecider,
                        ) {
                            Ok(_) => {}
                            Err(TransitionError::GateRefused { .. }) => {
                                self.record_gate_refusal(ticket);
                            }
                            Err(error) => return Err(error.into()),
                        },
                        Step::Outcome { role, outcome, .. } => {
                            delegated = self
                                .apply_step_outcome_inner(
                                    ticket,
                                    role,
                                    outcome,
                                    &mut lifecycle_checkpoint,
                                )
                                .await;
                        }
                    }
                    persisted_events = ticket.events[event_start..].to_vec();
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Turn exhausted persistence retries into a durable failed-step result.
    /// Retry this small failure record with backoff until it saves or becomes
    /// stale, rather than releasing the trigger to run the agent again.
    /// `run_loop` cancels the operation when shutdown is requested.
    async fn persist_contention_failure(
        &self,
        ticket: &mut Ticket,
        trigger: &WorkTrigger,
        step: Step<'_>,
        pending_events: &[DomainEvent],
        contention: String,
    ) -> Result<Persisted, OrchestrationError> {
        let Step::Outcome { role, outcome, .. } = step else {
            unreachable!("only an agent outcome becomes a contention failure");
        };
        let failure = RoleOutcome::failed(
            outcome.session_id.clone(),
            format!("step result could not be persisted after concurrent changes: {contention}"),
            vec!["persistence-contention".to_string()],
        );
        let Some(fresh) = self.repo.get(trigger.ticket_id).await? else {
            return Ok(Persisted::Stale);
        };
        *ticket = fresh;
        loop {
            let event_start = ticket.events.len();
            let stale = ticket.status != step.start_status(trigger.status);
            if !stale {
                self.apply_step_outcome(ticket, role, &failure).await;
            } else {
                let audit_events: Vec<_> = pending_events
                    .iter()
                    .filter(|event| {
                        matches!(
                            &event.kind,
                            EventKind::AgentAction { .. } | EventKind::BestPracticesAudit { .. }
                        )
                    })
                    .cloned()
                    .collect();
                ticket.append_replayed(audit_events);
            }
            let events = ticket.events[event_start..].to_vec();
            match self.repo.save(ticket).await {
                Ok(()) => {
                    if !stale {
                        warn!(
                            ticket = %trigger.ticket_id,
                            "persisted a failed step after retry exhaustion"
                        );
                    }
                    return Ok(Persisted::Applied {
                        delegated: false,
                        events,
                    });
                }
                Err(StorageError::Conflict(_)) => {
                    tokio::time::sleep(self.poll_interval.max(Duration::from_millis(10))).await;
                    let Some(fresh) = self.repo.get(trigger.ticket_id).await? else {
                        return Ok(Persisted::Stale);
                    };
                    *ticket = fresh;
                }
                Err(error) => {
                    warn!(
                        ticket = %trigger.ticket_id,
                        "could not durably record retry-exhaustion failure: {error}"
                    );
                    return Err(error.into());
                }
            }
        }
    }

    /// The definition-of-ready refusal handling (spec: a proposal awaiting
    /// human review moves the ticket to blocked; other unmet criteria keep
    /// the recorded refusal and wait for human input).
    fn record_gate_refusal(&self, ticket: &mut Ticket) {
        let unmet_criteria = ticket
            .latest_gate_result(GateKind::DefinitionOfReady)
            .map(|result| result.unmet_criteria.clone())
            .unwrap_or_default();
        if let Some(escalation) = proposal_awaiting_approval(ticket) {
            info!(
                ticket = %ticket.id,
                ?unmet_criteria,
                "proposal awaits human approval; escalating for review"
            );
            if let Err(error) = escalate(ticket, escalation, Actor::system()) {
                warn!(
                    ticket = %ticket.id,
                    "could not escalate the unapproved proposal: {error}"
                );
            }
        } else {
            warn!(
                ticket = %ticket.id,
                ?unmet_criteria,
                "definition of ready unmet; the ticket waits for human input"
            );
        }
    }

    /// Refresh the ticket's on-disk Definition-of-Done inputs: read the
    /// linked change's `test-results.json` and re-verify its Lean intent proof.
    /// A missing or malformed results file clears stale results; without a
    /// linked change or project root a stale proof result is cleared rather
    /// than left as a gate input.
    async fn refresh_final_inputs(&self, ticket: &mut Ticket) {
        let Some(link) = ticket.openspec.clone() else {
            ticket.intent_proof = None;
            return;
        };
        let Some(root) = self.root_for(ticket) else {
            ticket.intent_proof = None;
            return;
        };
        match read_test_results(&root, &link.change_id) {
            Some(results) => ticket.attach_test_results(results),
            None => ticket.test_results = None,
        }
        let change_id = link.change_id.clone();
        let lean_bin = self.lean_bin.clone();
        let proof_verifier = self.proof_verifier;
        let proof_verifier_socket = self.proof_verifier_socket.clone();
        let proof = tokio::task::spawn_blocking(move || match proof_verifier {
            Some(verify) => verify(&root, &change_id, &lean_bin),
            None => match proof_verifier_socket {
                Some(socket) => verify_intent_proof_over_socket(&socket, &root, &change_id),
                None => IntentProofResult::failed(
                    &change_id,
                    "isolated intent proof verifier socket is not configured",
                ),
            },
        })
        .await
        .unwrap_or_else(|error| {
            IntentProofResult::failed(
                &link.change_id,
                format!("intent proof verifier worker failed: {error}"),
            )
        });
        ticket.attach_intent_proof(proof);
    }

    /// The agent step's decisions (design D2's re-apply surface): the audit
    /// event, the escalation engine, and the pipeline advance. Deterministic
    /// given the outcome — re-runnable on a fresh aggregate during a conflict
    /// re-apply. Returns whether the step delegated to a next role.
    async fn apply_step_outcome(
        &self,
        ticket: &mut Ticket,
        role: ActorRole,
        outcome: &RoleOutcome,
    ) -> bool {
        self.apply_step_outcome_inner(ticket, role, outcome, &mut None)
            .await
    }

    async fn apply_step_outcome_inner(
        &self,
        ticket: &mut Ticket,
        role: ActorRole,
        outcome: &RoleOutcome,
        lifecycle_checkpoint: &mut Option<LifecycleCheckpoint>,
    ) -> bool {
        let handoff = matches!(
            outcome.kind,
            OutcomeKind::Completed | OutcomeKind::Skipped { .. }
        );
        let final_status = is_final_status(ticket.status);

        // Audit: which role acted, when, and with what result (spec).
        let actor = Actor::agent(
            role,
            outcome
                .session_id
                .clone()
                .unwrap_or_else(|| NO_SESSION_ACTOR.to_string()),
        );
        ticket.record_agent_action(
            actor.clone(),
            step_action(role),
            match outcome.kind {
                OutcomeKind::Completed => ActionOutcome::Succeeded,
                OutcomeKind::Skipped { .. } | OutcomeKind::HostToolReady { .. } => {
                    ActionOutcome::Skipped
                }
                OutcomeKind::HostToolMissing { .. } => ActionOutcome::Escalated,
                _ => ActionOutcome::Failed,
            },
        );
        if let Some(audit) = &outcome.audit {
            ticket.record_best_practices_audit(actor.clone(), audit.clone());
        }

        // The verifier's recorded results (record-test-results D2): attach
        // what the verifier wrote into the linked change directory BEFORE
        // the escalation engine and the advance attempt — failing recorded
        // suites then escalate through the engine's completed-step branch,
        // and the DoD gate evaluates recorded results on the same completion
        // flow that records the verdict. A completed or skipped final-status
        // handoff refreshes the same inputs from disk before the lifecycle
        // finalizer and DoD gate, so repaired verifier artifacts are picked
        // up on retries and human resumes. A missing or malformed file clears
        // previously attached results rather than leaving stale gate inputs.
        if role == ActorRole::Verifier || (handoff && final_status) {
            self.refresh_final_inputs(ticket).await;
        }

        let reused_lifecycle_checkpoint = if handoff && final_status {
            let root = self.root_for(ticket);
            let reusable = lifecycle_checkpoint.as_ref().filter(|checkpoint| {
                root.as_deref() == Some(checkpoint.root.as_path())
                    && ticket
                        .openspec
                        .as_ref()
                        .is_some_and(|link| link.change_id == checkpoint.report.change_id)
                    && (ticket.lifecycle == checkpoint.previous
                        || ticket.lifecycle.as_ref() == Some(&checkpoint.report))
            });
            if let Some(checkpoint) = reusable {
                ticket.record_lifecycle(checkpoint.report.clone());
                true
            } else {
                false
            }
        } else {
            false
        };

        // Design D5: a gatekeeper `failed:` verdict at Proposed is a review
        // refusal, not an ordinary failed step. The audit action above stays
        // failed; record the refused Proposal gate result and gate-failed
        // event, leave the ticket in Proposed for retry, and do not feed the
        // outcome into the escalation engine (so consecutive failures and the
        // repeated-failure block never count review refusals).
        let agent_reported_failure = outcome.agent_reported_failure;
        let proposed_review_refusal = role == ActorRole::Gatekeeper
            && ticket.status == Status::Proposed
            && matches!(outcome.kind, OutcomeKind::Failed { .. })
            && agent_reported_failure;
        if proposed_review_refusal && let OutcomeKind::Failed { summary, .. } = &outcome.kind {
            let unmet_criteria = vec![summary.clone()];
            ticket.gate_results.push(GateResult {
                gate: GateKind::Proposal,
                approved: false,
                unmet_criteria: unmet_criteria.clone(),
                decided_by: actor.name.clone(),
                at: chrono::Utc::now(),
            });
            ticket.emit(
                actor.clone(),
                EventKind::GateFailed {
                    gate: GateKind::Proposal,
                    unmet_criteria,
                },
            );
        }

        // Escalation engine: failures, failing tests, and contradictions move
        // the ticket to blocked through the core state machine.
        if !proposed_review_refusal
            && let Err(error) = self.engine.apply(ticket, outcome, actor.clone())
        {
            warn!(
                ticket = %ticket.id,
                "escalation engine could not apply the outcome (continuing): {error}"
            );
        }

        // Verification-failure rework routing: an explicit verifier-reported
        // `failed:` verdict in `verifying` that did not trip the repeated-
        // failure escalation is an implementation defect report, not a
        // verifier retry. Return the ticket to the implementer for rework; the
        // failure record stays on the ticket so the next attempt's prompt
        // carries its summary and the threshold keeps counting across cycles.
        let mut delegated = false;
        if role == ActorRole::Verifier
            && ticket.status == Status::Verifying
            && agent_reported_failure
            && matches!(outcome.kind, OutcomeKind::Failed { .. })
        {
            match machine::return_verification_for_rework(ticket, actor.clone()) {
                Ok(_) => {
                    info!(
                        ticket = %ticket.id,
                        "verifier reported failure; returning to implementing for rework"
                    );
                    delegated = true;
                }
                Err(error) => {
                    warn!(
                        ticket = %ticket.id,
                        "could not return a verification failure to implementing: {error}"
                    );
                }
            }
        }

        // The gatekeeper may update the linked change's verification plan and
        // canonical preflight during review. Reload both before the
        // Definition-of-Ready advance so the gate sees the reviewed inputs,
        // not the planner's stale snapshot. A missing or malformed file (or
        // unavailable link/root) clears the old input rather than allowing
        // stale evidence through the gate.
        if role == ActorRole::Gatekeeper {
            let root = self.root_for(ticket);
            let change_id = ticket.openspec.as_ref().map(|link| link.change_id.clone());
            match (root.as_deref(), change_id.as_deref()) {
                (Some(root), Some(change_id)) => {
                    ticket.verification_plan = read_verification_plan(root, change_id);
                    match read_environment_preflight_detailed(root, change_id) {
                        Ok(Some(preflight)) => {
                            ticket.attach_environment_preflight(preflight);
                            cache_project_preflight_from_change(root, change_id);
                        }
                        Ok(None) => ticket.clear_environment_preflight(None),
                        Err(error) => ticket.clear_environment_preflight(Some(error)),
                    }
                }
                _ => {
                    ticket.verification_plan = None;
                    ticket.clear_environment_preflight(None);
                }
            }
        }

        // The planner's draft attach (design D5): link the resolved change
        // and re-derive the gate inputs from the ticket project's on-disk
        // artifacts BEFORE the advance attempt, so the same completion flow
        // that today records a refusal records the advance. A vanished
        // draft directory (or no project root — no stamp, no boot-time
        // binding) attaches nothing — the advance is then refused as
        // before, which keeps the failure visible on the ticket (D6).
        if let (Some(change_id), Some(root)) = (&outcome.change_id, self.root_for(ticket)) {
            let artifacts = read_change_artifacts(&root, change_id);
            apply_change_artifacts(ticket, change_id, &artifacts);
            if role == ActorRole::Planner {
                cache_project_preflight_from_change(&root, change_id);
            }
        }

        // Post-Done project lifecycle (harden-factory-run-quality D3,
        // generalized to the final status by design D4): when a completed or
        // skipped final-status step satisfies every Definition-of-Done input
        // except the lifecycle report, run the port once before the advance
        // attempt and record either its report or a failed report. An
        // already-completed lifecycle for this change is reused on conflict
        // re-apply so the side effect is not replayed.
        if handoff && final_status {
            let change_id = ticket
                .openspec
                .as_ref()
                .map(|link| link.change_id.clone())
                .unwrap_or_default();
            let already_completed = ticket
                .lifecycle
                .as_ref()
                .is_some_and(|report| report.completed && report.change_id == change_id);
            if !already_completed
                && !reused_lifecycle_checkpoint
                && check_definition_of_done_without_lifecycle(ticket).approved
            {
                let root = self.root_for(ticket);
                let previous = ticket.lifecycle.clone();
                let report = match (self.lifecycle.as_ref(), root.as_ref()) {
                    (Some(lifecycle), Some(root)) => {
                        match lifecycle.finalize_done(ticket, root).await {
                            Ok(report) => report,
                            Err(error) => LifecycleReport::failed(change_id.clone(), error),
                        }
                    }
                    (Some(_), None) => LifecycleReport::failed(
                        change_id.clone(),
                        "ticket has no project root for the post-Done lifecycle",
                    ),
                    (None, _) => LifecycleReport::failed(
                        change_id.clone(),
                        "no project lifecycle port is configured",
                    ),
                };
                if let Some(root) = root.as_ref() {
                    *lifecycle_checkpoint = Some(LifecycleCheckpoint {
                        root: root.clone(),
                        previous,
                        report: report.clone(),
                    });
                }
                ticket.record_lifecycle(report);
            }
            // Finalization can archive even if a later lifecycle step fails.
            // Keep the ticket's suite references in sync with the move before
            // either the successful or failed report is persisted.
            if let Some(root) = self.root_for(ticket)
                && let Ok(Some(dir)) = unicron_core::openspec_fs::resolve_change_dir_for_artifact(
                    &root,
                    &change_id,
                    "test-results.json",
                )
            {
                if let Some(results) = &mut ticket.test_results {
                    unicron_core::openspec_fs::rebase_test_results(results, &change_id, &dir);
                }
                if let Some(verification) = &mut ticket.browser_verification {
                    unicron_core::openspec_fs::rebase_browser_verification(
                        verification,
                        &change_id,
                        &dir,
                    );
                }
            }
        }

        // On a completed or skipped step, advance to the next board status:
        // the new status's role is invoked via a fresh work trigger once the
        // save lands ("agents delegate to each other"). Gate refusals are
        // recorded on the ticket and wait for a human or later gate input —
        // except a refused Definition of Done, which fails the final-status
        // step.
        if handoff
            && !ticket.is_blocked()
            && let Some(next) = ticket.status.next_status()
        {
            match machine::advance(ticket, next, actor.clone(), &RuleBasedGateDecider) {
                Ok(_) => delegated = true,
                Err(TransitionError::GateRefused {
                    gate: GateKind::DefinitionOfDone,
                    unmet_criteria,
                }) if final_status => {
                    // record-test-results D3, generalized to the final status
                    // (design D4): a final-status step whose evidence the DoD
                    // gate rejects is a failed step, not a silent stall. The
                    // refusal is already recorded on the ticket; the failed
                    // step feeds the escalation engine, so the failure is
                    // visible on the board and counts toward the threshold.
                    ticket.record_agent_action(
                        actor.clone(),
                        step_action(role),
                        ActionOutcome::Failed,
                    );
                    let failed = RoleOutcome::failed(
                        outcome.session_id.clone(),
                        format!(
                            "the definition-of-done gate refused the advance: {}",
                            unmet_criteria.join("; ")
                        ),
                        // The unmet criteria ride as evidence: the escalation
                        // engine's threshold block aggregates failure
                        // evidence, so the blocked card names what the gate
                        // found missing.
                        unmet_criteria.clone(),
                    );
                    if let Err(error) = self.engine.apply(ticket, &failed, actor.clone()) {
                        warn!(
                            ticket = %ticket.id,
                            "could not record the refused definition of done: {error}"
                        );
                    }
                }
                Err(TransitionError::GateRefused {
                    gate: GateKind::DefinitionOfReady,
                    unmet_criteria,
                }) if role == ActorRole::Gatekeeper && ticket.status == Status::Ready => {
                    // Design D4: a Ready gatekeeper remediation whose repaired
                    // artifacts still fail the Definition of Ready is a failed
                    // remediation step. Record the failed action and feed the
                    // failed outcome to the escalation engine so the failure
                    // threshold bounds retries instead of letting the ticket
                    // wait forever. Delegation stays false.
                    ticket.record_agent_action(
                        actor.clone(),
                        step_action(role),
                        ActionOutcome::Failed,
                    );
                    let failed = RoleOutcome::failed(
                        outcome.session_id.clone(),
                        format!(
                            "the definition-of-ready gate refused the remediation: {}",
                            unmet_criteria.join("; ")
                        ),
                        unmet_criteria.clone(),
                    );
                    if let Err(error) = self.engine.apply(ticket, &failed, actor.clone()) {
                        warn!(
                            ticket = %ticket.id,
                            "could not record the refused definition-of-ready remediation: {error}"
                        );
                    }
                }
                Err(error) => {
                    debug!(
                        ticket = %ticket.id,
                        "advance to {next} refused; the gate result is recorded on the ticket: {error}"
                    );
                }
            }
        }
        delegated
    }

    /// Best-effort transcript snapshot after a role step that reached a
    /// session (success or failure). Runs before the step outcome is applied
    /// or saved; failures are logged and never block persistence.
    async fn snapshot_after_step(&self, ticket: &Ticket, outcome: &RoleOutcome) {
        let (Some(finalizer), Some(session_id)) =
            (self.finalizer.as_ref(), outcome.session_id.as_deref())
        else {
            return;
        };
        match tokio::time::timeout(
            self.pre_save_snapshot_timeout,
            finalizer.snapshot(session_id),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => warn!(
                ticket = %ticket.id,
                session = %session_id,
                "snapshotting the transcript after the role step failed: {error}"
            ),
            Err(_) => warn!(
                ticket = %ticket.id,
                session = %session_id,
                timeout_seconds = self.pre_save_snapshot_timeout.as_secs(),
                "snapshotting the transcript after the role step timed out"
            ),
        }
    }

    /// Best-effort ordered wake-up after a successful save of a ticket that
    /// reached `done`: notifies the composition root's hook so the next
    /// earliest unfinished ticket can start immediately.
    async fn wake_next_after_done(&self, ticket: &Ticket) {
        if ticket.status != Status::Done {
            return;
        }
        let Some(hook) = self.done_wake.as_ref() else {
            return;
        };
        if let Err(error) = hook.wake_next(ticket).await {
            warn!(
                ticket = %ticket.id,
                "waking the next ordered ticket after Done failed: {error}"
            );
        }
    }

    /// Best-effort finalization of a ticket's open linked sessions after a
    /// successful save when the ticket reached `done` or `blocked`.
    async fn finalize_if_terminal(&self, ticket: &Ticket) {
        if !matches!(ticket.status, Status::Done | Status::Blocked) {
            return;
        }
        let Some(finalizer) = self.finalizer.as_ref() else {
            return;
        };
        if let Err(error) = finalizer.finalize_ticket(ticket.id).await {
            warn!(
                ticket = %ticket.id,
                status = %ticket.status,
                "finalizing the ticket's transcript sessions failed: {error}"
            );
        }
    }

    async fn publish_events(&self, events: &[DomainEvent]) {
        if let Err(error) = self.fanout.publish_all(events).await {
            // Best-effort by design (D8): observers miss one update; the
            // persisted state is unaffected.
            warn!(events = events.len(), "event fan-out failed: {error}");
        }
    }

    /// The project directory this ticket addresses: the ticket's own stamp
    /// (the project it was created under) first, the boot-time factory root
    /// as the legacy fallback, `None` when neither exists. Every per-ticket
    /// filesystem and session address resolves through this (D4 of
    /// create-projects-on-volume).
    fn root_for(&self, ticket: &Ticket) -> Option<PathBuf> {
        ticket
            .project
            .clone()
            .map(PathBuf::from)
            .or_else(|| self.factory_root.clone())
    }

    /// Runs one role step without a work-gate admission token (direct test
    /// calls).
    #[cfg(test)]
    async fn run_step(
        &self,
        ticket: &Ticket,
        role: ActorRole,
        config_role: Role,
        change_snapshot: Option<HashSet<String>>,
    ) -> RoleOutcome {
        self.run_step_admitted(ticket, role, config_role, change_snapshot, None)
            .await
    }

    /// Opens a fresh session through the gateway and persists/claims it while
    /// the optional work-admission token is still held. Fail-closed: a failed
    /// ledger write closes the unstarted remote session and fails the step
    /// without sending any prompt.
    async fn open_fresh_session(
        &self,
        request: SessionRequest,
        admission: Option<Box<dyn WorkAdmission>>,
    ) -> Result<SessionHandle, SessionOpenFailure> {
        let ticket_id = request.ticket_id;
        let role = request.role;
        let directory = request.directory.clone();
        let open_result = self.gateway.open(request).await;
        if let Ok(handle) = &open_result
            && let Some(finalizer) = self.finalizer.as_ref()
            && let Err(error) = finalizer
                .record_opened_in(handle, directory.as_deref())
                .await
        {
            let summary =
                format!("failed to record the opened session before releasing admission: {error}");
            warn!(
                ticket = %ticket_id,
                session = %handle.session_id,
                "{summary}"
            );
            if let Err(close_error) = self.gateway.close(&handle.session_id).await {
                warn!(
                    ticket = %ticket_id,
                    session = %handle.session_id,
                    "closing the unstarted session after failing to record it failed: {close_error}"
                );
            }
            drop(admission);
            return Err(SessionOpenFailure {
                stage: "session_open",
                summary,
                session_id: Some(handle.session_id.clone()),
            });
        }
        match open_result {
            Ok(handle) => {
                let admission_failure = match admission.as_deref() {
                    Some(token) => token.record_session_opened(&handle).await.err(),
                    None => None,
                };
                if let Some(error) = admission_failure {
                    // The durable in-flight marker is missing: fail the step
                    // before sending any prompt, and close the just-opened
                    // unstarted session while admission is still held so no
                    // worker can admit duplicate work against it.
                    if let Err(close_error) = self.gateway.close(&handle.session_id).await {
                        warn!(
                            ticket = %ticket_id,
                            role = %role,
                            session = %handle.session_id,
                            "closing the unstarted session after an admission-ledger write failed: {close_error}"
                        );
                    }
                    drop(admission);
                    return Err(SessionOpenFailure {
                        stage: "session_admission",
                        summary: format!(
                            "failed to record opened session for work admission: {error}"
                        ),
                        session_id: Some(handle.session_id),
                    });
                }
                drop(admission);
                Ok(handle)
            }
            Err(error) => {
                drop(admission);
                Err(SessionOpenFailure {
                    stage: "session_open",
                    summary: format!("failed to open the {role} session: {error}"),
                    session_id: None,
                })
            }
        }
    }

    /// Switches a reused ticket-scoped session to the requested role/model
    /// before its prompts: switch the agent when the current role differs,
    /// then the model when the current model differs, and record the switch
    /// in the ledger. A typed remote-gone error closes the ledger row and is
    /// surfaced as [`ReuseSwitchFailure::Gone`] so the caller opens one fresh
    /// session; other failures fail the step with the named switch stage.
    async fn switch_reused_session(
        &self,
        session: StoredSession,
        role: ActorRole,
        model: &str,
    ) -> Result<SessionHandle, ReuseSwitchFailure> {
        let session_id = session.handle.session_id.clone();
        let mut handle = session.handle.clone();
        let current_role = session.current_role();
        let mut switched = false;
        if current_role != role {
            match self
                .gateway
                .switch_agent(&session_id, &role.to_string())
                .await
            {
                Ok(()) => {
                    handle.role = role;
                    switched = true;
                }
                Err(error) if session_gone_error(&error) => {
                    self.close_gone_reused_session(&session_id).await;
                    return Err(ReuseSwitchFailure::Gone {
                        summary: format!(
                            "reused session {session_id} is gone on the agent switch; opening a fresh session: {error}"
                        ),
                        session_id,
                    });
                }
                Err(error) => {
                    return Err(ReuseSwitchFailure::Failed {
                        stage: "agent_switch",
                        summary: format!(
                            "failed to switch the {role} agent on session {session_id}: {error}"
                        ),
                        session_id,
                    });
                }
            }
        }
        if handle.model.as_deref() != Some(model) {
            match self.gateway.switch_model(&session_id, model).await {
                Ok(()) => {
                    handle.model = Some(model.to_string());
                    switched = true;
                }
                Err(error) if session_gone_error(&error) => {
                    self.close_gone_reused_session(&session_id).await;
                    return Err(ReuseSwitchFailure::Gone {
                        summary: format!(
                            "reused session {session_id} is gone on the model switch; opening a fresh session: {error}"
                        ),
                        session_id,
                    });
                }
                Err(error) => {
                    return Err(ReuseSwitchFailure::Failed {
                        stage: "model_switch",
                        summary: format!(
                            "failed to switch session {session_id} to model {model}: {error}"
                        ),
                        session_id,
                    });
                }
            }
        }
        if switched
            && let Some(finalizer) = self.finalizer.as_ref()
            && let Err(error) = finalizer
                .record_session_switch(&session_id, role, Some(model))
                .await
        {
            return Err(ReuseSwitchFailure::Failed {
                stage: "session_switch_ledger",
                summary: format!(
                    "failed to record the session switch for session {session_id}: {error}"
                ),
                session_id,
            });
        }
        Ok(handle)
    }

    /// Closes the ledger row of a reused session discovered gone remotely.
    async fn close_gone_reused_session(&self, session_id: &str) {
        if let Some(finalizer) = self.finalizer.as_ref()
            && let Err(close_error) = finalizer.mark_session_closed(session_id).await
        {
            warn!(
                session = %session_id,
                "closing the gone reused session ledger row failed: {close_error}"
            );
        }
    }

    /// Runs one role step with an optional work-gate admission token: reuse
    /// the admission's latest open ticket session (ticket-scoped mode, the
    /// default) or latest open session for `(ticket, role)` (role-scoped
    /// fallback), switching agent/model before the prompts in ticket-scoped
    /// mode, otherwise open a fresh session (role agent definition + the
    /// role's effective model, in the ticket's project directory — the stamp,
    /// else the boot-time root) — deliver the prompt, read the transcript,
    /// parse the verdict. Gateway failures become failed outcomes — they are
    /// escalation input, not orchestrator errors. The admission token is
    /// dropped immediately after the session is reused/opened, so a provider's
    /// binding lock is held through session start but not for the whole step.
    async fn run_step_admitted(
        &self,
        ticket: &Ticket,
        role: ActorRole,
        _config_role: Role,
        change_snapshot: Option<HashSet<String>>,
        admission: Option<Box<dyn WorkAdmission>>,
    ) -> RoleOutcome {
        let mut audit = BestPracticesAudit::new(role);
        let model = match self.models.for_actor(role) {
            Some(model) => {
                let model = model.to_string();
                audit.task_model = Some(model.clone());
                audit.task_effort = Some(model_effort(&model));
                model
            }
            None => {
                let outcome = RoleOutcome::failed(
                    None,
                    format!("no model configured for role {role}"),
                    Vec::new(),
                );
                return failed_step(
                    audit,
                    role,
                    ticket.status,
                    "model_resolution",
                    None,
                    format!("no model configured for role {role}"),
                    outcome,
                );
            }
        };

        // The session runs where the ticket's project is: its stamped
        // project, falling back to the boot-time factory root for unstamped
        // tickets (D4). `None` leaves the location to the gateway's own
        // fallback.
        let request = SessionRequest {
            ticket_id: ticket.id,
            role,
            model: Some(model.clone()),
            directory: self
                .root_for(ticket)
                .map(|root| root.to_string_lossy().into_owned()),
        };
        // Session reuse: ticket-scoped mode (default) reuses the latest open
        // session for the ticket across roles, switching agent/model below;
        // role-scoped fallback requires the role and model to match. Closed,
        // closing, or known-directory-mismatched sessions fall through to a
        // fresh open; a remotely gone session is detected on a switch or the
        // first prompt/transcript and replaced by a fresh session once.
        let reusable = admission
            .as_deref()
            .and_then(WorkAdmission::reusable_session)
            .filter(|session| {
                reusable_session_matches(
                    session,
                    ticket.id,
                    role,
                    &model,
                    request.directory.as_deref(),
                    self.session_scope,
                )
            });
        let mut reused_session = reusable.is_some();
        let mut handle = if let Some(session) = reusable {
            // Admission claimed the step marker while holding the binding
            // lock, but a Ready → Implementing entry save may have advanced
            // ticket.updated_at afterwards. Refresh the marker while that
            // admission lock is still held so reconcile and wake-up checks
            // keep treating the reused step as in flight.
            if let Some(token) = admission.as_deref()
                && let Err(error) = token
                    .refresh_reused_session(&session.handle.session_id)
                    .await
            {
                drop(admission);
                let summary = format!(
                    "failed to refresh the reused session step marker for work admission: {error}"
                );
                let outcome = RoleOutcome::failed(
                    Some(session.handle.session_id.clone()),
                    summary.clone(),
                    Vec::new(),
                );
                return failed_step(
                    audit,
                    role,
                    ticket.status,
                    "session_admission",
                    Some(session.handle.session_id),
                    summary,
                    outcome,
                );
            }
            drop(admission);
            if self.session_scope == SessionScope::Ticket {
                match self.switch_reused_session(session, role, &model).await {
                    Ok(switched) => switched,
                    Err(ReuseSwitchFailure::Gone {
                        summary,
                        session_id,
                    }) => {
                        warn!(
                            ticket = %ticket.id,
                            role = %role,
                            session = %session_id,
                            "reused ticket session is gone on a switch; opening a fresh session: {summary}"
                        );
                        match self.open_fresh_session(request.clone(), None).await {
                            Ok(fresh) => {
                                reused_session = false;
                                fresh
                            }
                            Err(failure) => {
                                let combined = format!(
                                    "{summary}; opening a fresh session failed: {}",
                                    failure.summary
                                );
                                let outcome = RoleOutcome::failed(
                                    failure.session_id.clone(),
                                    combined.clone(),
                                    Vec::new(),
                                );
                                return failed_step(
                                    audit,
                                    role,
                                    ticket.status,
                                    failure.stage,
                                    failure.session_id,
                                    combined,
                                    outcome,
                                );
                            }
                        }
                    }
                    Err(ReuseSwitchFailure::Failed {
                        stage,
                        summary,
                        session_id,
                    }) => {
                        let outcome = RoleOutcome::failed(
                            Some(session_id.clone()),
                            summary.clone(),
                            Vec::new(),
                        );
                        return failed_step(
                            audit,
                            role,
                            ticket.status,
                            stage,
                            Some(session_id),
                            summary,
                            outcome,
                        );
                    }
                }
            } else {
                session.handle
            }
        } else {
            match self.open_fresh_session(request.clone(), admission).await {
                Ok(handle) => handle,
                Err(failure) => {
                    let outcome = RoleOutcome::failed(
                        failure.session_id.clone(),
                        failure.summary.clone(),
                        Vec::new(),
                    );
                    return failed_step(
                        audit,
                        role,
                        ticket.status,
                        failure.stage,
                        failure.session_id,
                        failure.summary,
                        outcome,
                    );
                }
            }
        };

        // Needfulness-first turn: immediately after session open (or reuse),
        // before any memory read/rebuild or task work. The prompt is sent
        // tool-free and answered by only a marker line.
        let needfulness_prompt = build_needfulness_prompt(ticket, role);
        let transcript = loop {
            match self
                .gateway
                .send_prompt_without_tools(&handle.session_id, needfulness_prompt.clone())
                .await
            {
                Ok(()) => match self.gateway.transcript(&handle.session_id).await {
                    Ok(transcript) => break transcript,
                    Err(error) if reused_session && session_gone_error(&error) => {
                        warn!(
                            ticket = %ticket.id,
                            role = %role,
                            session = %handle.session_id,
                            "reused session is gone while reading the needfulness transcript; opening a fresh session: {error}"
                        );
                        if let Some(finalizer) = self.finalizer.as_ref()
                            && let Err(close_error) =
                                finalizer.mark_session_closed(&handle.session_id).await
                        {
                            warn!(
                                ticket = %ticket.id,
                                session = %handle.session_id,
                                "closing the gone reused session ledger row failed: {close_error}"
                            );
                        }
                        match self.open_fresh_session(request.clone(), None).await {
                            Ok(fresh) => {
                                handle = fresh;
                                reused_session = false;
                            }
                            Err(failure) => {
                                let summary = format!(
                                    "reused session {} was gone remotely and opening a fresh session failed: {}",
                                    handle.session_id, failure.summary
                                );
                                let outcome = RoleOutcome::failed(
                                    failure.session_id.clone(),
                                    summary.clone(),
                                    Vec::new(),
                                );
                                return failed_step(
                                    audit,
                                    role,
                                    ticket.status,
                                    failure.stage,
                                    failure.session_id,
                                    summary,
                                    outcome,
                                );
                            }
                        }
                    }
                    Err(error) => {
                        let summary =
                            format!("failed to read the {role} needfulness transcript: {error}");
                        let outcome = RoleOutcome::failed(
                            Some(handle.session_id.clone()),
                            summary.clone(),
                            Vec::new(),
                        );
                        return failed_step(
                            audit,
                            role,
                            ticket.status,
                            "needfulness_transcript",
                            Some(handle.session_id),
                            summary,
                            outcome,
                        );
                    }
                },
                Err(error) if reused_session && session_gone_error(&error) => {
                    warn!(
                        ticket = %ticket.id,
                        role = %role,
                        session = %handle.session_id,
                        "reused session is gone on the needfulness prompt; opening a fresh session: {error}"
                    );
                    if let Some(finalizer) = self.finalizer.as_ref()
                        && let Err(close_error) =
                            finalizer.mark_session_closed(&handle.session_id).await
                    {
                        warn!(
                            ticket = %ticket.id,
                            session = %handle.session_id,
                            "closing the gone reused session ledger row failed: {close_error}"
                        );
                    }
                    match self.open_fresh_session(request.clone(), None).await {
                        Ok(fresh) => {
                            handle = fresh;
                            reused_session = false;
                        }
                        Err(failure) => {
                            let summary = format!(
                                "reused session {} was gone remotely and opening a fresh session failed: {}",
                                handle.session_id, failure.summary
                            );
                            let outcome = RoleOutcome::failed(
                                failure.session_id.clone(),
                                summary.clone(),
                                Vec::new(),
                            );
                            return failed_step(
                                audit,
                                role,
                                ticket.status,
                                failure.stage,
                                failure.session_id,
                                summary,
                                outcome,
                            );
                        }
                    }
                }
                Err(error) => {
                    let summary =
                        format!("failed to deliver the {role} needfulness prompt: {error}");
                    let outcome = RoleOutcome::failed(
                        Some(handle.session_id.clone()),
                        summary.clone(),
                        Vec::new(),
                    );
                    return failed_step(
                        audit,
                        role,
                        ticket.status,
                        "needfulness_prompt",
                        Some(handle.session_id),
                        summary,
                        outcome,
                    );
                }
            }
        };
        let Some(needfulness_transcript) =
            transcript_slice_after_prompt(&transcript, &needfulness_prompt)
        else {
            let summary = format!("the {role} transcript has no needfulness prompt message");
            let outcome =
                RoleOutcome::failed(Some(handle.session_id.clone()), summary.clone(), Vec::new());
            return failed_step(
                audit,
                role,
                ticket.status,
                "needfulness_prompt_missing",
                Some(handle.session_id),
                summary,
                outcome,
            );
        };
        let decision = match parse_needfulness(needfulness_transcript) {
            Ok(decision) => decision,
            Err(error) => {
                let summary = format!("needfulness determination failed: {error}");
                let outcome = RoleOutcome::failed(
                    Some(handle.session_id.clone()),
                    summary.clone(),
                    Vec::new(),
                );
                return failed_step(
                    audit,
                    role,
                    ticket.status,
                    "needfulness_protocol",
                    Some(handle.session_id),
                    summary,
                    outcome,
                );
            }
        };
        match decision {
            NeedfulnessDecision::NotNeeded { reason } => {
                audit.needed = Some(false);
                audit.needfulness_reason = Some(reason.clone());
                let outcome = RoleOutcome::skipped(&handle.session_id, reason);
                return attach_step_audit(audit, role, ticket.status, outcome);
            }
            NeedfulnessDecision::Needed => {
                audit.needed = Some(true);
            }
        }

        // Resolve the current bestpractices library and validated bundle
        // manifest per run after the needed decision. Provider errors fail the
        // step; an empty/missing library skips memory application.
        let resolved_context: Option<SidecarContext> = match self.bestpractices_provider.as_ref() {
            Some(provider) => {
                let provider = provider.clone();
                match tokio::task::spawn_blocking(move || provider.current()).await {
                    Ok(Ok(Some(context))) if !context.library.is_empty() => Some(context),
                    Ok(Ok(_)) => None,
                    Ok(Err(error)) => {
                        let stage = bestpractices_failure_stage(&error);
                        let summary = if stage == "bestpractices_bundle" {
                            if let Some(library) = self.library.as_deref() {
                                record_bundle_failure_context(
                                    &mut audit,
                                    library,
                                    self.bundles.as_deref(),
                                    role,
                                );
                            }
                            format!("bestpractices bundle manifest validation failed: {error}")
                        } else {
                            format!("failed to refresh the bestpractices library: {error}")
                        };
                        let outcome = RoleOutcome::failed(
                            Some(handle.session_id.clone()),
                            summary.clone(),
                            Vec::new(),
                        );
                        return failed_step(
                            audit,
                            role,
                            ticket.status,
                            stage,
                            Some(handle.session_id),
                            summary,
                            outcome,
                        );
                    }
                    Err(error) => {
                        let summary = format!("bestpractices refresh task failed: {error}");
                        let outcome = RoleOutcome::failed(
                            Some(handle.session_id.clone()),
                            summary.clone(),
                            Vec::new(),
                        );
                        return failed_step(
                            audit,
                            role,
                            ticket.status,
                            "bestpractices_refresh",
                            Some(handle.session_id),
                            summary,
                            outcome,
                        );
                    }
                }
            }
            None => match self.library.as_ref() {
                Some(library) if !library.is_empty() => {
                    let Some(manifest) = self.bundles.as_deref() else {
                        record_bundle_failure_context(&mut audit, library.as_ref(), None, role);
                        let summary = format!(
                            "the {role} step has no sidecar bundle manifest (bundles.json) for its bestpractices library"
                        );
                        let outcome = RoleOutcome::failed(
                            Some(handle.session_id.clone()),
                            summary.clone(),
                            Vec::new(),
                        );
                        return failed_step(
                            audit,
                            role,
                            ticket.status,
                            "bestpractices_bundle",
                            Some(handle.session_id),
                            summary,
                            outcome,
                        );
                    };
                    match manifest.resolve(library) {
                        Ok(bundles) => Some(SidecarContext {
                            library: library.as_ref().clone(),
                            bundles,
                        }),
                        Err(error) => {
                            record_bundle_failure_context(
                                &mut audit,
                                library.as_ref(),
                                Some(manifest),
                                role,
                            );
                            let summary =
                                format!("bestpractices bundle manifest validation failed: {error}");
                            let outcome = RoleOutcome::failed(
                                Some(handle.session_id.clone()),
                                summary.clone(),
                                Vec::new(),
                            );
                            return failed_step(
                                audit,
                                role,
                                ticket.status,
                                "bestpractices_bundle",
                                Some(handle.session_id),
                                summary,
                                outcome,
                            );
                        }
                    }
                }
                _ => None,
            },
        };

        let guardrail_body: Option<String>;
        let mut lookup_path: Option<String> = None;
        if let Some(context) = resolved_context.as_ref() {
            let Some(root) = self.root_for(ticket) else {
                let summary = format!("the {role} step has no project root for project memory");
                let outcome = RoleOutcome::failed(
                    Some(handle.session_id.clone()),
                    summary.clone(),
                    Vec::new(),
                );
                return failed_step(
                    audit,
                    role,
                    ticket.status,
                    "project_memory_root",
                    Some(handle.session_id),
                    summary,
                    outcome,
                );
            };
            let root = root.as_path();
            let _memory_guard = self.step_locks.lock_memory(root).await;
            let fingerprint = context.fingerprint().to_string();
            let bundle_fingerprint = context.bundles.fingerprint.clone();
            let universal = context.bundles.universal.clone();
            let role_bundle = context
                .bundles
                .role(role.as_str())
                .cloned()
                .unwrap_or_default();
            let base_path = base_memory_path(root);
            let role_path = memory_path(root, role.as_str());
            let base_path_display = base_path.display().to_string();
            let role_path_display = role_path.display().to_string();

            // Shared universal base memory: reuse when schema 2, fingerprint,
            // pieces, markers, and digest all match; otherwise rebuild
            // deterministically from the manifest.
            let base_body = render_memory_body(universal.iter().map(|piece| {
                (
                    piece.id.as_str(),
                    piece.document_id.as_str(),
                    piece.text.as_str(),
                )
            }));
            let base_pieces: Vec<MemoryPiece> = universal
                .iter()
                .map(|piece| MemoryPiece {
                    id: piece.id.clone(),
                    document_id: piece.document_id.clone(),
                    chars: piece.chars,
                })
                .collect();
            let base_reusable = match read_base_project_memory(root) {
                Ok(Some(memory)) => {
                    memory.metadata.scope == "base"
                        && memory.metadata.bestpractices_version == fingerprint
                        && memory.metadata.pieces == base_pieces
                        && memory.body == base_body
                }
                Ok(None) => false,
                Err(error) => {
                    warn!(
                        ticket = %ticket.id,
                        role = %role,
                        path = %base_path_display,
                        "ignoring invalid base project memory and rebuilding: {error}"
                    );
                    false
                }
            };
            let base_digest = if base_reusable {
                audit.base_memory_reused = true;
                audit.base_memory_rebuilt = false;
                body_sha256(&base_body)
            } else {
                let metadata = ProjectMemoryMetadata {
                    schema: PROJECT_MEMORY_SCHEMA,
                    scope: "base".to_string(),
                    role: "base".to_string(),
                    bestpractices_version: fingerprint.clone(),
                    documents: Vec::new(),
                    pieces: base_pieces,
                    body_sha256: body_sha256(&base_body),
                    base_body_sha256: None,
                };
                if let Err(error) = write_project_memory(root, &metadata, &base_body) {
                    let summary =
                        format!("failed to write base project memory for the {role}: {error}");
                    let outcome = RoleOutcome::failed(
                        Some(handle.session_id.clone()),
                        summary.clone(),
                        Vec::new(),
                    );
                    return failed_step(
                        audit,
                        role,
                        ticket.status,
                        "project_memory_write",
                        Some(handle.session_id),
                        summary,
                        outcome,
                    );
                }
                audit.base_memory_rebuilt = true;
                audit.base_memory_reused = false;
                body_sha256(&base_body)
            };
            audit.base_memory_path = Some(base_path_display);

            // Role overlay: excludes base-owned pieces, applies ancestor
            // subsumption, and records the shared base body digest.
            let role_body = render_memory_body(role_bundle.pieces.iter().map(|piece| {
                (
                    piece.id.as_str(),
                    piece.document_id.as_str(),
                    piece.text.as_str(),
                )
            }));
            let role_pieces_meta: Vec<MemoryPiece> = role_bundle
                .pieces
                .iter()
                .map(|piece| MemoryPiece {
                    id: piece.id.clone(),
                    document_id: piece.document_id.clone(),
                    chars: piece.chars,
                })
                .collect();
            let role_reusable = match read_project_memory(root, role.as_str()) {
                Ok(Some(memory)) => {
                    memory.metadata.scope == "role"
                        && memory.metadata.role == role.as_str()
                        && memory.metadata.bestpractices_version == fingerprint
                        && memory.metadata.pieces == role_pieces_meta
                        && memory.metadata.base_body_sha256.as_deref() == Some(base_digest.as_str())
                        && memory.body == role_body
                }
                Ok(None) => false,
                Err(error) => {
                    warn!(
                        ticket = %ticket.id,
                        role = %role,
                        path = %role_path_display,
                        "ignoring invalid role project memory and rebuilding: {error}"
                    );
                    false
                }
            };
            if role_reusable {
                audit.memory_reused = true;
                audit.memory_rebuilt = false;
            } else {
                let metadata = ProjectMemoryMetadata {
                    schema: PROJECT_MEMORY_SCHEMA,
                    scope: "role".to_string(),
                    role: role.as_str().to_string(),
                    bestpractices_version: fingerprint.clone(),
                    documents: Vec::new(),
                    pieces: role_pieces_meta,
                    body_sha256: body_sha256(&role_body),
                    base_body_sha256: Some(base_digest),
                };
                if let Err(error) = write_project_memory(root, &metadata, &role_body) {
                    let summary = format!("failed to write project memory for the {role}: {error}");
                    let outcome = RoleOutcome::failed(
                        Some(handle.session_id.clone()),
                        summary.clone(),
                        Vec::new(),
                    );
                    return failed_step(
                        audit,
                        role,
                        ticket.status,
                        "project_memory_write",
                        Some(handle.session_id),
                        summary,
                        outcome,
                    );
                }
                audit.memory_rebuilt = true;
                audit.memory_reused = false;
            }
            audit.role_memory_path = Some(role_path_display.clone());
            audit.role_memory_reused = audit.memory_reused;
            audit.role_memory_rebuilt = audit.memory_rebuilt;
            audit.memory_path = Some(role_path_display);
            audit.memory_version = Some(fingerprint.clone());
            audit.bundle_fingerprint = Some(bundle_fingerprint);
            audit.bundle_manifest = Some("bundles.json".to_string());
            audit.kept_pieces = universal
                .iter()
                .chain(role_bundle.pieces.iter())
                .map(|piece| {
                    KeptPieceAudit::new(piece.id.clone(), piece.document_id.clone(), piece.chars)
                })
                .collect();
            audit.omitted_pieces = role_bundle
                .omitted
                .iter()
                .map(|piece| {
                    OmittedPieceAudit::duplicate_or_subsumed(
                        piece.id.clone(),
                        piece.document_id.clone(),
                        piece.chars,
                    )
                })
                .collect();
            audit.total_chars = universal.iter().map(|piece| piece.chars).sum::<usize>()
                + role_bundle
                    .pieces
                    .iter()
                    .map(|piece| piece.chars)
                    .sum::<usize>();
            audit.selection_ran = false;
            audit.selection_skipped_reason = if role_reusable {
                Some("project memory reused".to_string())
            } else {
                None
            };
            audit.selection_model = None;
            audit.selection_effort = None;

            let mut combined_body = base_body;
            if !role_body.is_empty() {
                if !combined_body.is_empty() {
                    combined_body.push('\n');
                }
                combined_body.push_str(&role_body);
            }
            guardrail_body = Some(combined_body);

            match materialize_lookup_library(root, &context.library, &fingerprint) {
                Ok(_) => {
                    lookup_path = Some(
                        root.join(unicron_config::LOOKUP_LIBRARY_PATH)
                            .display()
                            .to_string(),
                    );
                }
                Err(error) => {
                    warn!(
                        ticket = %ticket.id,
                        role = %role,
                        "failed to materialize local bestpractices lookup library: {error}"
                    );
                }
            }
        } else {
            audit.selection_skipped_reason = Some("no library configured".to_string());
            audit.selection_model = None;
            audit.selection_effort = None;
            guardrail_body = None;
        }

        let root_for_step = self.root_for(ticket);
        let preflight_prompt: Option<(String, PreflightPromptSource)> =
            if role == ActorRole::Planner {
                preflight_summary_for_prompt(ticket, root_for_step.as_deref())
                    .map(|summary| (summary, PreflightPromptSource::Change))
                    .or_else(|| {
                        project_preflight_summary_for_prompt(root_for_step.as_deref())
                            .map(|summary| (summary, PreflightPromptSource::ProjectCache))
                    })
            } else {
                preflight_summary_for_prompt(ticket, root_for_step.as_deref())
                    .map(|summary| (summary, PreflightPromptSource::Change))
            };
        let preflight = preflight_prompt
            .as_ref()
            .map(|(summary, source)| PromptPreflight {
                summary: summary.as_str(),
                source: *source,
            });
        let kept_ids = audit.kept_piece_ids();
        let prompt = build_task_prompt_inner(
            ticket,
            role,
            guardrail_body.as_deref().unwrap_or(""),
            &kept_ids,
            preflight,
            lookup_path.as_deref(),
            false,
        );
        if let Err(error) = self
            .gateway
            .send_prompt(&handle.session_id, prompt.clone())
            .await
        {
            if reused_session
                && session_gone_error(&error)
                && let Some(finalizer) = self.finalizer.as_ref()
                && let Err(close_error) = finalizer.mark_session_closed(&handle.session_id).await
            {
                warn!(
                    ticket = %ticket.id,
                    session = %handle.session_id,
                    "closing the gone reused session ledger row failed: {close_error}"
                );
            }
            let summary = format!("failed to deliver the {role} prompt: {error}");
            let outcome =
                RoleOutcome::failed(Some(handle.session_id.clone()), summary.clone(), Vec::new());
            return failed_step(
                audit,
                role,
                ticket.status,
                "task_prompt",
                Some(handle.session_id),
                summary,
                outcome,
            );
        }

        let transcript = match self.gateway.transcript(&handle.session_id).await {
            Ok(transcript) => transcript,
            Err(error) => {
                if reused_session
                    && session_gone_error(&error)
                    && let Some(finalizer) = self.finalizer.as_ref()
                    && let Err(close_error) =
                        finalizer.mark_session_closed(&handle.session_id).await
                {
                    warn!(
                        ticket = %ticket.id,
                        session = %handle.session_id,
                        "closing the gone reused session ledger row failed: {close_error}"
                    );
                }
                let summary = format!("failed to read the {role} transcript: {error}");
                let outcome = RoleOutcome::failed(
                    Some(handle.session_id.clone()),
                    summary.clone(),
                    Vec::new(),
                );
                return failed_step(
                    audit,
                    role,
                    ticket.status,
                    "task_transcript",
                    Some(handle.session_id),
                    summary,
                    outcome,
                );
            }
        };

        // The reused session still contains earlier needfulness/memory turns.
        // Only messages after the task prompt may decide whether the task
        // completed or what verdict it returned.
        let Some(task_transcript) = transcript_slice_after_prompt(&transcript, &prompt) else {
            let summary = format!("the {role} transcript has no task-prompt message");
            let outcome =
                RoleOutcome::failed(Some(handle.session_id.clone()), summary.clone(), Vec::new());
            return failed_step(
                audit,
                role,
                ticket.status,
                "task_prompt_missing",
                Some(handle.session_id),
                summary,
                outcome,
            );
        };

        audit.turn_latency = Some(turn_latency_summary(task_transcript));

        // Parse the bounded compact compliance report and (for verifier
        // steps) QA adherence from the task's final assistant message.
        // Unknown, duplicate, malformed, and over-limit lines become audit
        // warnings; a missing report is flagged once and never fails a valid
        // verdict. Legacy per-piece attestation flags are not populated for
        // new records.
        let kept_ids = audit.kept_piece_ids();
        let parsed = parse_practice_attestations(task_transcript, &kept_ids);
        for warning in &parsed.warnings {
            warn!(
                ticket = %ticket.id,
                role = %role,
                piece_id = ?warning.piece_id,
                warning = %warning.message,
                "compact bestpractices attestation warning"
            );
        }
        audit.compact_attestations = parsed.compact_attestations;
        audit.compact_attestation_warnings = parsed.warnings;
        audit.compact_report_missing = parsed.report_missing;
        if role == ActorRole::Verifier && ticket.status == Status::Verifying {
            audit.qa_adherence = Some(parsed.qa.unwrap_or(QaAdherence::Missing));
        }

        let (verdict, agent_reported_failure) = parse_verdict_with_origin(task_transcript);
        let outcome = match verdict {
            Verdict::Completed { change_id } => {
                audit.needed = Some(true);
                // The planner's drafted change rides the verdict line (D3);
                // when the verdict carries no id, the directory diff decides
                // (D4). Every other role ignores the detail. Resolution
                // happens once here — the attach itself re-runs
                // deterministically from the resolved id on a conflict
                // re-apply (D6).
                let change_id = match role {
                    ActorRole::Planner => {
                        let root = self.root_for(ticket);
                        change_id.or_else(|| {
                            self.resolve_new_change_dir(root.as_deref(), change_snapshot.as_ref())
                        })
                    }
                    _ => None,
                };
                match change_id {
                    Some(id) => RoleOutcome::completed_with_change(&handle.session_id, id),
                    None => RoleOutcome::completed(&handle.session_id),
                }
            }
            Verdict::Failed { summary } => {
                audit.needed = Some(true);
                let outcome = RoleOutcome::failed(
                    Some(handle.session_id.clone()),
                    summary.clone(),
                    Vec::new(),
                );
                if agent_reported_failure {
                    // Explicit agent `unicron-verdict: failed:` line: preserve
                    // that provenance on the outcome (a Gatekeeper refusal at
                    // Proposed is not an ordinary failed step).
                    outcome.with_agent_reported_failure()
                } else {
                    // Synthesized runtime/protocol failure (errored or
                    // interrupted run, missing assistant message or verdict
                    // line, malformed marker): escalate/count as a failed step
                    // and record a distinct audit stage.
                    let stage = if summary.starts_with("run errored:") {
                        "run_errored"
                    } else {
                        "verdict_protocol"
                    };
                    return failed_step(
                        audit,
                        role,
                        ticket.status,
                        stage,
                        Some(handle.session_id),
                        summary,
                        outcome,
                    );
                }
            }
            Verdict::FailingTests { summary } => {
                audit.needed = Some(true);
                RoleOutcome::failing_tests(handle.session_id, summary, Vec::new())
            }
            Verdict::ContradictoryRequirements { reason } => {
                audit.needed = Some(true);
                RoleOutcome::contradictory_requirements(handle.session_id, reason, Vec::new())
            }
            Verdict::HostToolMissing { tool } => {
                audit.needed = Some(true);
                if let Err(reason) = validate_host_tool_name(&tool) {
                    let summary =
                        format!("host tool request rejected by the executable-name rule: {reason}");
                    return failed_step(
                        audit,
                        role,
                        ticket.status,
                        "host_tool_validation",
                        Some(handle.session_id.clone()),
                        summary.clone(),
                        RoleOutcome::failed(Some(handle.session_id), summary, Vec::new()),
                    );
                }
                let preflight = preflight_for_ticket(ticket, self.root_for(ticket).as_deref());
                let mut available = preflight
                    .as_ref()
                    .is_some_and(|preflight| preflight.is_available(&tool));
                // A missing-required entry is sufficient evidence even when
                // the preflight carries no probed entry for the executable.
                let mut missing_evidence = preflight
                    .as_ref()
                    .is_some_and(|preflight| preflight.is_missing(&tool));
                let mut probe_error: Option<String> = None;
                if !available
                    && !missing_evidence
                    && let Some(provisioner) = self.host_tools.as_ref()
                {
                    match provisioner.probe_tool(&tool).await {
                        Ok(true) => available = true,
                        Ok(false) => missing_evidence = true,
                        Err(error) => probe_error = Some(error),
                    }
                }
                if available {
                    // Preflight or a read-only host probe confirms availability:
                    // never escalate an installation.
                    RoleOutcome::host_tool_ready(handle.session_id, tool)
                } else {
                    if !missing_evidence {
                        let probe_detail = probe_error
                            .as_deref()
                            .map(|error| format!("; targeted host probe failed: {error}"))
                            .unwrap_or_default();
                        let summary = format!(
                            "host tool request `{tool}` rejected by the executable-name and preflight rule: the canonical environment preflight does not record `{tool}` unavailable and no targeted host probe confirms its absence{probe_detail}"
                        );
                        return failed_step(
                            audit,
                            role,
                            ticket.status,
                            "host_tool_validation",
                            Some(handle.session_id.clone()),
                            summary.clone(),
                            RoleOutcome::failed(Some(handle.session_id), summary, Vec::new()),
                        );
                    }
                    // The preflight names every executable it identified as
                    // unavailable; add the reported tool when the preflight
                    // only confirms it missing through its tool entry. Each
                    // identified tool is offered to the provisioner so the
                    // block summarizes all missing tools in one list instead
                    // of only the verdict's single tool.
                    let mut missing_tools = preflight
                        .as_ref()
                        .map(EnvironmentPreflight::missing_executable_names)
                        .unwrap_or_default();
                    if !missing_tools.iter().any(|name| name == &tool) {
                        missing_tools.push(tool.clone());
                    }
                    match self.host_tools.as_ref() {
                        None => RoleOutcome::failed(
                            Some(handle.session_id),
                            format!(
                                "host tool `{tool}` is missing and no host tool provisioner is configured"
                            ),
                            vec![format!("host-tool:{tool}")],
                        ),
                        Some(provisioner) => {
                            let mut items = Vec::new();
                            let mut failure: Option<(String, Vec<String>)> = None;
                            for missing in &missing_tools {
                                match provisioner.request_tool_install(missing).await {
                                    Ok(
                                        HostToolInstallOutcome::AlreadyAvailable
                                        | HostToolInstallOutcome::Installed,
                                    ) => {}
                                    Ok(HostToolInstallOutcome::ApprovalRequired(request)) => {
                                        let item_tool = request.tool.clone();
                                        items
                                            .push(HostToolInstallItem::planned(item_tool, request));
                                    }
                                    Ok(HostToolInstallOutcome::ManualRequired {
                                        tool: manual_tool,
                                        guidance,
                                    }) => {
                                        items.push(HostToolInstallItem::manual(
                                            manual_tool,
                                            guidance,
                                        ));
                                    }
                                    Ok(HostToolInstallOutcome::Failed(message)) => {
                                        failure = Some((
                                            format!(
                                                "could not install host tool `{missing}`: {message}"
                                            ),
                                            vec![format!("host-tool:{missing}")],
                                        ));
                                        break;
                                    }
                                    Err(error) => {
                                        failure = Some((
                                            format!(
                                                "host tool install request for `{missing}` failed: \
                                                 {error}"
                                            ),
                                            vec![format!("host-tool:{missing}")],
                                        ));
                                        break;
                                    }
                                }
                            }
                            match failure {
                                Some((summary, evidence)) => {
                                    RoleOutcome::failed(Some(handle.session_id), summary, evidence)
                                }
                                None if items.is_empty() => {
                                    RoleOutcome::host_tool_ready(handle.session_id, tool)
                                }
                                None => RoleOutcome::host_tools_missing(handle.session_id, items),
                            }
                        }
                    }
                }
            }
        };
        attach_step_audit(audit, role, ticket.status, outcome)
    }

    /// The directory-diff fallback (design D4): the exactly-one change
    /// directory created during the step that carries a proposal, under the
    /// project root the step snapshotted (the ticket's stamp, else the
    /// boot-time root). Zero or several candidates leave the link unset —
    /// the fallback never guesses, and a rootless ticket (no stamp, no
    /// boot-time binding) attaches nothing.
    fn resolve_new_change_dir(
        &self,
        root: Option<&Path>,
        snapshot: Option<&HashSet<String>>,
    ) -> Option<String> {
        let root = root?;
        let snapshot = snapshot?;
        let candidates: Vec<String> = change_ids_on_disk(root)
            .difference(snapshot)
            .filter(|id| read_change_artifacts(root, id).has_proposal())
            .cloned()
            .collect();
        (candidates.len() == 1).then(|| candidates.into_iter().next().expect("exactly one"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fanout::CollectorFanout;
    use crate::models::RoleModels;
    use crate::stub::StubSessionGateway;
    use std::path::Path;
    use std::sync::Mutex;
    use unicron_config::{DefaultsConfig, ProjectConfig, RoleConfig, RolesConfig, SidecarSection};
    use unicron_core::{
        Escalation, EscalationCase, EventKind, GateKind, GatewayError, OmissionReason,
        OpenSpecLink, SessionHandle, SuiteResult, TestResults, TicketId, advance,
        memory::InMemoryTicketRepository, memory::InMemoryWorkQueue,
    };

    #[cfg(unix)]
    #[test]
    fn isolated_verifier_socket_round_trips_a_proof_result() {
        use std::os::unix::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("verifier.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut size = [0; 4];
            stream.read_exact(&mut size).unwrap();
            let mut request = vec![0; u32::from_be_bytes(size) as usize];
            stream.read_exact(&mut request).unwrap();
            let request: serde_json::Value = serde_json::from_slice(&request).unwrap();
            assert_eq!(request["change_id"], "demo-change");
            let result = IntentProofResult::verified(
                "demo-change",
                Vec::new(),
                Some("0".repeat(64)),
                Some("Lean (socket test)".into()),
                None,
            );
            let response = serde_json::to_vec(&result).unwrap();
            stream
                .write_all(&(response.len() as u32).to_be_bytes())
                .unwrap();
            stream.write_all(&response).unwrap();
        });

        let result = verify_intent_proof_over_socket(&socket, dir.path(), "demo-change");
        worker.join().unwrap();
        assert!(result.verified);
        assert_eq!(result.change_id, "demo-change");
    }

    fn config() -> unicron_config::Config {
        unicron_config::Config {
            project: ProjectConfig {
                path: Some("/tmp/factory".into()),
            },
            defaults: DefaultsConfig {
                model: Some("test-provider/test-model".into()),
                selection_model: None,
            },
            roles: RolesConfig {
                verifier: Some(RoleConfig {
                    model: Some("other/verifier-model".into()),
                    selection_model: None,
                }),
                ..RolesConfig::default()
            },
            ..unicron_config::Config::default()
        }
    }

    type TestRunner = RoleRunner<
        InMemoryWorkQueue,
        StubSessionGateway,
        InMemoryTicketRepository,
        CollectorFanout,
    >;

    /// An owned runner over the in-memory stack; the ports stay reachable
    /// through the runner's accessors for scripting and assertions.
    fn test_runner() -> TestRunner {
        test_runner_with_factory_root(None)
    }

    /// The same stack with an explicit boot-time factory root (the
    /// per-ticket-stamp tests point it away from the ticket's project).
    fn test_runner_with_factory_root(factory_root: Option<PathBuf>) -> TestRunner {
        RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                factory_root,
                proof_verifier: Some(fake_verified_proof),
                lifecycle: passing_lifecycle_option(),
                ..RunnerOptions::default()
            },
        )
    }

    /// The same stack with a loaded bestpractices section library and an
    /// isolated writable factory root, so the runner rebuilds project memory
    /// there before the task prompt.
    fn test_runner_with_library(library: SidecarLibrary) -> TestRunner {
        let root = tempfile::tempdir().expect("tempdir").keep();
        test_runner_with_library_at(library, root)
    }

    fn test_runner_with_library_at(library: SidecarLibrary, root: PathBuf) -> TestRunner {
        runner_with_library_and_bundles_at(library, Some(section_bundles()), Some(root))
    }

    fn runner_with_library_and_bundles_at(
        library: SidecarLibrary,
        bundles: Option<Arc<BundleManifest>>,
        root: Option<PathBuf>,
    ) -> TestRunner {
        RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                factory_root: root,
                library: Some(Arc::new(library)),
                bundles,
                proof_verifier: Some(fake_verified_proof),
                lifecycle: passing_lifecycle_option(),
                ..RunnerOptions::default()
            },
        )
    }

    fn bundle_with_roles(roles: &[(&str, &[&str])]) -> Arc<BundleManifest> {
        let roles = roles
            .iter()
            .map(|(role, ids)| {
                (
                    (*role).to_string(),
                    ids.iter().map(|id| (*id).to_string()).collect(),
                )
            })
            .collect();
        Arc::new(BundleManifest {
            schema: unicron_config::BUNDLE_SCHEMA,
            universal: Vec::new(),
            roles,
        })
    }

    fn section_bundles() -> Arc<BundleManifest> {
        bundle_with_roles(&[
            ("verifier", &["vol-01-code#1-1-clarity"]),
            ("implementer", &["vol-01-code#1-1-clarity"]),
            ("gatekeeper", &["vol-01-code#1-1-clarity"]),
            ("technical_writer", &["vol-01-code#1-1-clarity"]),
            ("frontend_engineer", &["vol-01-code#1-1-clarity"]),
        ])
    }

    fn two_document_bundles() -> Arc<BundleManifest> {
        bundle_with_roles(&[(
            "verifier",
            &[
                "vol-01-code#1-scope",
                "vol-01-code#1-1-clarity",
                "vol-02-deps#1-scope",
            ],
        )])
    }

    fn three_document_bundles() -> Arc<BundleManifest> {
        bundle_with_roles(&[("verifier", &["a#document", "b#document", "c#document"])])
    }

    fn context_for(library: SidecarLibrary, bundles: Arc<BundleManifest>) -> SidecarContext {
        let bundles = bundles.resolve(&library).expect("test bundle resolves");
        SidecarContext { library, bundles }
    }

    fn preflight_with_tool(name: &str, available: bool) -> EnvironmentPreflight {
        preflight_with_tools(&[(name, available)])
    }

    fn preflight_with_tools(tools: &[(&str, bool)]) -> EnvironmentPreflight {
        let mut preflight = unicron_core::test_support::passing_preflight();
        for (name, available) in tools {
            preflight.tools.push(unicron_core::ProbedExecutable {
                name: (*name).to_string(),
                available: *available,
                path: available.then(|| format!("/usr/bin/{name}")),
                version: available.then(|| format!("{name} 1.0")),
                probe_command: format!("{name} --version"),
                exit_code: Some(if *available { 0 } else { 127 }),
                probe_output: (!available).then(|| "command not found".to_string()),
            });
            if !available {
                preflight.missing_required.push((*name).to_string());
            }
        }
        preflight
    }

    fn section_library() -> SidecarLibrary {
        SidecarLibrary::from_documents([(
            "src/vol-01-code.md".to_string(),
            "# 1. Scope\n\nChapter body.\n\n## 1.1 Clarity\n\nChild body.\n".to_string(),
        )])
    }

    fn two_document_library() -> SidecarLibrary {
        SidecarLibrary::from_documents([
            (
                "src/vol-01-code.md".to_string(),
                "# 1. Scope\n\nChapter body.\n\n## 1.1 Clarity\n\nChild body.\n".to_string(),
            ),
            (
                "src/vol-02-deps.md".to_string(),
                "# 1. Scope\n\nDependency body.\n\n## 1.1 Selection\n\nDependency child.\n"
                    .to_string(),
            ),
        ])
    }

    /// Three headingless documents whose pieces have distinctive verbatim
    /// text and character lengths 4, 10, and 2 (`a#document`, `b#document`,
    /// `c#document`) for deterministic bundle memory tests.
    fn three_document_library() -> SidecarLibrary {
        SidecarLibrary::from_documents([
            ("a.md".to_string(), "AAAA".to_string()),
            ("b.md".to_string(), "BBBBBBBBBB".to_string()),
            ("c.md".to_string(), "QQ".to_string()),
        ])
    }

    /// Test-only post-Done lifecycle port: returns a completed report for
    /// the ticket's linked change so gate/advance tests can reach Done.
    struct PassingLifecycle;

    impl ProjectLifecycle for PassingLifecycle {
        fn finalize_done<'a>(
            &'a self,
            ticket: &'a Ticket,
            _project_root: &'a Path,
        ) -> BoxFuture<'a, Result<LifecycleReport, String>> {
            Box::pin(async move {
                let change_id = ticket
                    .openspec
                    .as_ref()
                    .map(|link| link.change_id.clone())
                    .unwrap_or_default();
                Ok(unicron_core::test_support::passing_lifecycle(&change_id))
            })
        }
    }

    fn passing_lifecycle_option() -> Option<Arc<dyn ProjectLifecycle>> {
        Some(Arc::new(PassingLifecycle))
    }

    struct FakeHostToolProvisioner {
        reply: Result<HostToolInstallOutcome, String>,
        probe_reply: Result<bool, String>,
        requested: Arc<Mutex<Vec<String>>>,
    }

    impl HostToolProvisioner for FakeHostToolProvisioner {
        fn request_tool_install<'a>(
            &'a self,
            tool: &'a str,
        ) -> BoxFuture<'a, Result<HostToolInstallOutcome, String>> {
            Box::pin(async move {
                self.requested.lock().unwrap().push(tool.to_string());
                self.reply.clone()
            })
        }

        fn probe_tool<'a>(&'a self, _tool: &'a str) -> BoxFuture<'a, Result<bool, String>> {
            Box::pin(async move { self.probe_reply.clone() })
        }
    }

    fn host_tool_runner(
        reply: Result<HostToolInstallOutcome, String>,
    ) -> (TestRunner, Arc<Mutex<Vec<String>>>) {
        host_tool_runner_with_probe(reply, Err("host probe not configured".to_string()))
    }

    fn host_tool_runner_with_probe(
        reply: Result<HostToolInstallOutcome, String>,
        probe_reply: Result<bool, String>,
    ) -> (TestRunner, Arc<Mutex<Vec<String>>>) {
        let requested = Arc::new(Mutex::new(Vec::new()));
        let runner = RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                proof_verifier: Some(fake_verified_proof),
                lifecycle: passing_lifecycle_option(),
                host_tools: Some(Arc::new(FakeHostToolProvisioner {
                    reply,
                    probe_reply,
                    requested: requested.clone(),
                })),
                ..RunnerOptions::default()
            },
        );
        (runner, requested)
    }

    struct PerToolHostToolProvisioner {
        replies: HashMap<String, Result<HostToolInstallOutcome, String>>,
        requested: Arc<Mutex<Vec<String>>>,
    }

    impl HostToolProvisioner for PerToolHostToolProvisioner {
        fn request_tool_install<'a>(
            &'a self,
            tool: &'a str,
        ) -> BoxFuture<'a, Result<HostToolInstallOutcome, String>> {
            Box::pin(async move {
                self.requested.lock().unwrap().push(tool.to_string());
                match self.replies.get(tool) {
                    Some(reply) => reply.clone(),
                    None => Err(format!("unexpected host tool install request `{tool}`")),
                }
            })
        }

        fn probe_tool<'a>(&'a self, _tool: &'a str) -> BoxFuture<'a, Result<bool, String>> {
            Box::pin(async move { Err("host probe not configured".to_string()) })
        }
    }

    fn per_tool_host_tool_runner(
        replies: impl IntoIterator<Item = (&'static str, Result<HostToolInstallOutcome, String>)>,
    ) -> (TestRunner, Arc<Mutex<Vec<String>>>) {
        let requested = Arc::new(Mutex::new(Vec::new()));
        let runner = RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                proof_verifier: Some(fake_verified_proof),
                lifecycle: passing_lifecycle_option(),
                host_tools: Some(Arc::new(PerToolHostToolProvisioner {
                    replies: replies
                        .into_iter()
                        .map(|(tool, reply)| (tool.to_string(), reply))
                        .collect(),
                    requested: requested.clone(),
                })),
                ..RunnerOptions::default()
            },
        );
        (runner, requested)
    }

    fn host_tool_plan(tool: &str, install_command: &str) -> unicron_core::HostToolInstallRequest {
        unicron_core::HostToolInstallRequest {
            tool: tool.to_string(),
            package_manager: "apt".to_string(),
            packages: vec![tool.to_string()],
            install_command: install_command.to_string(),
            requires_approval: true,
            sudo_required: true,
            reason: Some(format!("role needs {tool}")),
        }
    }

    enum LifecycleOutcome {
        Completed,
        FailedReport(String),
        Error(String),
    }

    struct RecordingLifecycle {
        calls: Arc<Mutex<usize>>,
        outcome: LifecycleOutcome,
    }

    impl ProjectLifecycle for RecordingLifecycle {
        fn finalize_done<'a>(
            &'a self,
            ticket: &'a Ticket,
            _project_root: &'a Path,
        ) -> BoxFuture<'a, Result<LifecycleReport, String>> {
            Box::pin(async move {
                *self.calls.lock().unwrap() += 1;
                let change_id = ticket
                    .openspec
                    .as_ref()
                    .map(|link| link.change_id.clone())
                    .unwrap_or_default();
                match &self.outcome {
                    LifecycleOutcome::Completed => {
                        Ok(unicron_core::test_support::passing_lifecycle(&change_id))
                    }
                    LifecycleOutcome::FailedReport(error) => {
                        Ok(LifecycleReport::failed(&change_id, error.clone()))
                    }
                    LifecycleOutcome::Error(error) => Err(error.clone()),
                }
            })
        }
    }

    /// Test-only intent proof verifier (RunnerOptions::proof_verifier): the
    /// in-memory runner tests exercise attach/gate behavior without needing a
    /// Lean toolchain. Real Lean semantics are covered by core's
    /// `intent_proof` tests and the Docker full-flow E2E.
    fn fake_verified_proof(_root: &Path, change_id: &str, _lean_bin: &Path) -> IntentProofResult {
        IntentProofResult::verified(
            change_id,
            Vec::new(),
            Some("0".repeat(64)),
            Some("Lean (test seam)".to_string()),
            None,
        )
    }

    fn fake_failed_proof(_root: &Path, change_id: &str, _lean_bin: &Path) -> IntentProofResult {
        IntentProofResult::failed(change_id, "proof failed in the test seam")
    }

    fn slow_failed_proof(_root: &Path, change_id: &str, _lean_bin: &Path) -> IntentProofResult {
        std::thread::sleep(Duration::from_millis(150));
        IntentProofResult::failed(change_id, "slow proof test seam")
    }

    /// A hook that only verifies when the project root carries a marker file:
    /// used to prove proof verification follows the ticket's project root.
    fn marker_verified_proof(root: &Path, change_id: &str, _lean_bin: &Path) -> IntentProofResult {
        if root.join("verify-here.marker").is_file() {
            IntentProofResult::verified(
                change_id,
                Vec::new(),
                Some("0".repeat(64)),
                Some("Lean (marker seam)".to_string()),
                None,
            )
        } else {
            IntentProofResult::failed(change_id, "wrong project root")
        }
    }

    /// Repository-relative honest test-results fixture: both required suites
    /// executed and passed with repo-relative evidence and output_ref.
    fn honest_results_json(
        unit_summary: &str,
        integration_summary: &str,
        passed: bool,
    ) -> &'static str {
        let status = if passed { "true" } else { "false" };
        Box::leak(
            format!(
                r#"{{"unit":{{"passed":{status},"summary":"{unit_summary}","status":"executed","evidence":["tests/unit.rs","openspec/changes/add-login/evidence/unit.log"],"output_ref":"openspec/changes/add-login/evidence/unit.log"}},"integration":{{"passed":{status},"summary":"{integration_summary}","status":"executed","evidence":["tests/integration.rs","openspec/changes/add-login/evidence/integration.log"],"output_ref":"openspec/changes/add-login/evidence/integration.log"}}}}"#
            )
            .into_boxed_str(),
        )
    }

    fn honest_results_pass() -> &'static str {
        honest_results_json("42 passed", "7 passed", true)
    }

    fn honest_results_pass_with(summary: &str) -> &'static str {
        honest_results_json(summary, summary, true)
    }

    fn honest_results_failure(summary: &str) -> &'static str {
        honest_results_json(summary, summary, false)
    }

    fn honest_results_unit_only(summary: &str) -> &'static str {
        Box::leak(
            format!(
                r#"{{"unit":{{"passed":true,"summary":"{summary}","status":"executed","evidence":["tests/unit.rs"],"output_ref":"openspec/changes/add-login/evidence/unit.log"}}}}"#
            )
            .into_boxed_str(),
        )
    }

    /// A fixture ticket advanced to `status` through every gate (mirrors
    /// core's `test_support` fixtures).
    fn ticket_in(status: Status) -> Ticket {
        let mut ticket = Ticket::for_openspec_change(
            "Ship login",
            "add-login",
            "INVEST: add cookie-based login as one deliverable",
        );
        ticket.approve_proposal("alice");
        ticket.record_atomicity(
            true,
            "one independently deliverable outcome",
            Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
        );
        ticket.write_current_state_doc("current state: auth is ad hoc");
        ticket
            .attach_verification_plan(unicron_core::test_support::passing_verification_plan(false));
        ticket.attach_environment_preflight(unicron_core::test_support::passing_preflight());
        while ticket.status != status {
            let next = ticket
                .status
                .next_status()
                .expect("target is on the pipeline");
            advance(&mut ticket, next, Actor::system(), &RuleBasedGateDecider)
                .expect("fixture ticket passes every gate");
        }
        ticket
    }

    /// A fixture ticket at the final non-terminal status with every DoD input
    /// except the lifecycle report already attached.
    fn final_status_ticket() -> Ticket {
        let mut ticket = ticket_in(Status::PrivacyComplianceEngineer);
        ticket.attach_test_results(unicron_core::test_support::passing_results(false));
        ticket.attach_intent_proof(unicron_core::test_support::passing_intent_proof(
            "add-login",
        ));
        ticket
    }

    /// Seeds a project root with a valid verifier `test-results.json`, which
    /// the final-status handoff refreshes from disk before the lifecycle
    /// finalizer and Definition of Done gate.
    fn seed_passing_test_results(root: &Path) {
        let change = root.join("openspec/changes/add-login");
        std::fs::create_dir_all(&change).expect("create change directory");
        std::fs::write(change.join("test-results.json"), honest_results_pass())
            .expect("seed passing test results");
    }

    fn assistant_entry(content: &str) -> TranscriptEntry {
        TranscriptEntry {
            speaker: "assistant".to_string(),
            content: content.to_string(),
            at: unicron_core::time::now(),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        }
    }

    /// The run's terminal marker as the gateway renders it: `run succeeded`,
    /// `run failed: <error>`, or `run interrupted`.
    fn idle_entry(marker: &str) -> TranscriptEntry {
        TranscriptEntry {
            speaker: crate::gateway::SPEAKER_IDLE.to_string(),
            content: marker.to_string(),
            at: unicron_core::time::now(),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        }
    }

    /// A gateway whose "agent" drafts OpenSpec changes into the factory
    /// while it runs (the planner's real behavior): `send_prompt` creates
    /// `<root>/openspec/changes/<id>/` with the scripted files before the
    /// transcript is read, so the runner's before-step snapshot and after-
    /// step diff see a real on-disk change.
    struct DraftingGateway {
        inner: StubSessionGateway,
        root: PathBuf,
        drafts: Vec<(String, Vec<(&'static str, &'static str)>)>,
    }

    impl DraftingGateway {
        fn set_transcript(&self, transcript: Vec<TranscriptEntry>) {
            self.inner.set_transcript(transcript);
        }
    }

    impl SessionGateway for DraftingGateway {
        async fn open(&self, request: SessionRequest) -> Result<SessionHandle, GatewayError> {
            self.inner.open(request).await
        }

        async fn send_prompt_without_tools(
            &self,
            session_id: &str,
            prompt: String,
        ) -> Result<(), GatewayError> {
            self.inner
                .send_prompt_without_tools(session_id, prompt)
                .await
        }

        async fn send_prompt(&self, session_id: &str, prompt: String) -> Result<(), GatewayError> {
            for (id, files) in &self.drafts {
                let dir = self.root.join("openspec").join("changes").join(id);
                std::fs::create_dir_all(&dir).expect("draft directory");
                for (name, content) in files {
                    std::fs::write(dir.join(name), content).expect("draft file");
                }
            }
            self.inner.send_prompt(session_id, prompt).await
        }

        async fn switch_model(&self, session_id: &str, model: &str) -> Result<(), GatewayError> {
            self.inner.switch_model(session_id, model).await
        }

        async fn transcript(&self, session_id: &str) -> Result<Vec<TranscriptEntry>, GatewayError> {
            self.inner.transcript(session_id).await
        }

        async fn close(&self, session_id: &str) -> Result<(), GatewayError> {
            self.inner.close(session_id).await
        }
    }

    /// Drafting gateway whose first task prompt blocks until released, letting
    /// a test hold the first trigger mid-step while a duplicate arrives.
    struct BlockingDraftingGateway {
        inner: DraftingGateway,
        block_started: tokio::sync::Notify,
        block_release: tokio::sync::Notify,
        block_armed: Mutex<bool>,
    }

    impl BlockingDraftingGateway {
        fn new(root: &Path, drafts: Vec<(String, Vec<(&'static str, &'static str)>)>) -> Self {
            Self {
                inner: DraftingGateway {
                    inner: StubSessionGateway::new(),
                    root: root.to_path_buf(),
                    drafts,
                },
                block_started: tokio::sync::Notify::new(),
                block_release: tokio::sync::Notify::new(),
                block_armed: Mutex::new(true),
            }
        }

        fn set_transcript(&self, transcript: Vec<TranscriptEntry>) {
            self.inner.set_transcript(transcript);
        }

        fn requests(&self) -> Vec<SessionRequest> {
            self.inner.inner.requests()
        }

        async fn wait_started(&self) {
            self.block_started.notified().await;
        }

        fn release(&self) {
            self.block_release.notify_one();
        }
    }

    impl SessionGateway for BlockingDraftingGateway {
        async fn open(&self, request: SessionRequest) -> Result<SessionHandle, GatewayError> {
            self.inner.open(request).await
        }

        async fn send_prompt_without_tools(
            &self,
            session_id: &str,
            prompt: String,
        ) -> Result<(), GatewayError> {
            self.inner
                .send_prompt_without_tools(session_id, prompt)
                .await
        }

        async fn send_prompt(&self, session_id: &str, prompt: String) -> Result<(), GatewayError> {
            let block = {
                let mut armed = self.block_armed.lock().unwrap();
                if *armed {
                    *armed = false;
                    true
                } else {
                    false
                }
            };
            if block {
                self.block_started.notify_one();
                self.block_release.notified().await;
            }
            self.inner.send_prompt(session_id, prompt).await
        }

        async fn switch_model(&self, session_id: &str, model: &str) -> Result<(), GatewayError> {
            self.inner.switch_model(session_id, model).await
        }

        async fn transcript(&self, session_id: &str) -> Result<Vec<TranscriptEntry>, GatewayError> {
            self.inner.transcript(session_id).await
        }

        async fn close(&self, session_id: &str) -> Result<(), GatewayError> {
            self.inner.close(session_id).await
        }
    }

    type DraftingRunner =
        RoleRunner<InMemoryWorkQueue, DraftingGateway, InMemoryTicketRepository, CollectorFanout>;

    /// A runner whose factory root is a real temp directory, wired with the
    /// drafting gateway: the planner's draft detection runs against disk.
    fn drafting_runner(
        root: &Path,
        drafts: Vec<(String, Vec<(&'static str, &'static str)>)>,
    ) -> DraftingRunner {
        drafting_runner_with_factory_root(root, Some(root.to_path_buf()), drafts)
    }

    /// A drafting runner whose drafts land in `draft_root` while the
    /// boot-time factory root is `factory_root` — the two differ in the
    /// per-ticket-stamp tests (D4): the gateway writes where the ticket's
    /// project is, the runner's fallback binding points elsewhere.
    fn drafting_runner_with_factory_root(
        draft_root: &Path,
        factory_root: Option<PathBuf>,
        drafts: Vec<(String, Vec<(&'static str, &'static str)>)>,
    ) -> DraftingRunner {
        RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            DraftingGateway {
                inner: StubSessionGateway::new(),
                root: draft_root.to_path_buf(),
                drafts,
            },
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                factory_root,
                proof_verifier: Some(fake_verified_proof),
                lifecycle: passing_lifecycle_option(),
                ..RunnerOptions::default()
            },
        )
    }

    /// A drafting runner with an explicit proof hook (for failure-path
    /// tests that need a failing proof result).
    fn drafting_runner_with_proof_hook(
        root: &Path,
        drafts: Vec<(String, Vec<(&'static str, &'static str)>)>,
        proof_verifier: fn(&Path, &str, &Path) -> IntentProofResult,
    ) -> DraftingRunner {
        RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            DraftingGateway {
                inner: StubSessionGateway::new(),
                root: root.to_path_buf(),
                drafts,
            },
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                factory_root: Some(root.to_path_buf()),
                proof_verifier: Some(proof_verifier),
                lifecycle: passing_lifecycle_option(),
                ..RunnerOptions::default()
            },
        )
    }

    /// A gateway whose "agent" writes arbitrary files relative to the project
    /// root during `send_prompt`, used to prove the post-verification file
    /// guard sees real on-disk changes.
    struct FileWritingGateway {
        inner: StubSessionGateway,
        root: PathBuf,
        writes: Vec<(String, String)>,
    }

    impl FileWritingGateway {
        fn set_transcript(&self, transcript: Vec<TranscriptEntry>) {
            self.inner.set_transcript(transcript);
        }
    }

    impl SessionGateway for FileWritingGateway {
        async fn open(&self, request: SessionRequest) -> Result<SessionHandle, GatewayError> {
            self.inner.open(request).await
        }

        async fn send_prompt_without_tools(
            &self,
            session_id: &str,
            prompt: String,
        ) -> Result<(), GatewayError> {
            self.inner
                .send_prompt_without_tools(session_id, prompt)
                .await
        }

        async fn send_prompt(&self, session_id: &str, prompt: String) -> Result<(), GatewayError> {
            for (relative, content) in &self.writes {
                let path = self.root.join(relative);
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).expect("create file parent");
                }
                std::fs::write(path, content).expect("write step file");
            }
            self.inner.send_prompt(session_id, prompt).await
        }

        async fn switch_model(&self, session_id: &str, model: &str) -> Result<(), GatewayError> {
            self.inner.switch_model(session_id, model).await
        }

        async fn transcript(&self, session_id: &str) -> Result<Vec<TranscriptEntry>, GatewayError> {
            self.inner.transcript(session_id).await
        }

        async fn close(&self, session_id: &str) -> Result<(), GatewayError> {
            self.inner.close(session_id).await
        }
    }

    type WritingRunner = RoleRunner<
        InMemoryWorkQueue,
        FileWritingGateway,
        InMemoryTicketRepository,
        CollectorFanout,
    >;

    fn writing_runner(root: &Path, writes: Vec<(String, String)>) -> WritingRunner {
        RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            FileWritingGateway {
                inner: StubSessionGateway::new(),
                root: root.to_path_buf(),
                writes,
            },
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                factory_root: Some(root.to_path_buf()),
                proof_verifier: Some(fake_verified_proof),
                lifecycle: passing_lifecycle_option(),
                ..RunnerOptions::default()
            },
        )
    }

    /// The draft files a believable planner leaves behind: proposal,
    /// checklist (atomicity evidence), and design (current-state seed).
    fn draft_files() -> Vec<(&'static str, &'static str)> {
        vec![
            ("proposal.md", "INVEST: one deliverable"),
            ("checklist.md", "- [ ] a\n- [ ] b\n- [ ] c\n"),
            ("design.md", "current state: ad hoc"),
        ]
    }

    #[tokio::test]
    async fn the_runner_opens_sessions_with_the_role_agent_and_resolved_model() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        // One session, opened for the verifier with ITS resolved model.
        let requests = runner.gateway().requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].role, ActorRole::Verifier);
        assert_eq!(requests[0].model.as_deref(), Some("other/verifier-model"));
        assert_eq!(requests[0].ticket_id, ticket_id);

        // The first prompt is the tool-free needfulness determination carrying
        // the ticket context and step ask; the task prompt follows it.
        let prompts = runner.gateway().prompts();
        assert_eq!(
            prompts.len(),
            2,
            "needfulness determination then task prompt"
        );
        let needfulness = &prompts[0].1;
        assert!(
            needfulness.contains("acting as the verifier"),
            "{needfulness}"
        );
        assert!(
            needfulness.contains("INVEST: add cookie-based login"),
            "{needfulness}"
        );
        assert!(
            needfulness.contains("current state: auth is ad hoc"),
            "{needfulness}"
        );
        assert!(needfulness.contains("Run the test suites"), "{needfulness}");
        assert!(needfulness.contains("test-results.json"), "{needfulness}");
        assert!(needfulness.contains(NEEDFULNESS_PREFIX), "{needfulness}");
        assert!(
            !needfulness.contains(VERDICT_PREFIX),
            "the needfulness turn asks only for its marker line: {needfulness}"
        );
        let prompt = &prompts[1].1;
        assert!(
            prompt.contains("carry out the verifier step for ticket"),
            "{prompt}"
        );
        assert!(
            prompt.contains("reuse the ticket context already in this session above"),
            "{prompt}"
        );
        assert!(
            !prompt.contains("INVEST: add cookie-based login"),
            "follow-up omits duplicated context: {prompt}"
        );
        assert!(prompt.contains("record what actually ran"), "{prompt}");
        assert!(prompt.contains("test-results.json"), "{prompt}");
        assert!(prompt.contains("failing-tests"), "{prompt}");
        assert!(prompt.contains(VERDICT_PREFIX), "{prompt}");
        assert_eq!(runner.gateway().tool_free_prompts().len(), 1);

        // The verifier completion advanced the board to the next lifecycle
        // status (devops_release_engineer) and is auditable and fanned out.
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::DevopsReleaseEngineer);
        let audit = latest_step_audit(&saved);
        assert!(
            audit.step_duration_ms.is_some(),
            "trigger path records step duration"
        );
        assert!(
            audit.queue_wait_ms.is_some(),
            "trigger path records queue wait"
        );
        assert!(
            audit
                .turn_latency
                .as_ref()
                .is_some_and(|latency| latency.assistant_turns >= 1),
            "trigger path records turn latency"
        );
        let activity: Vec<_> = saved.agent_activity().collect();
        assert_eq!(activity.len(), 1);
        assert_eq!(activity[0].actor.role, ActorRole::Verifier);
        assert!(matches!(
            activity[0].kind,
            EventKind::AgentAction {
                outcome: ActionOutcome::Succeeded,
                ..
            }
        ));
        let fanout_names: Vec<_> = runner
            .fanout()
            .events()
            .iter()
            .map(|event| event.kind.name())
            .collect();
        assert!(fanout_names.contains(&"agent_action"), "{fanout_names:?}");
    }

    #[tokio::test]
    async fn work_gate_refusal_skips_the_step_without_opening_a_session() {
        struct DenyGate;

        impl WorkGate for DenyGate {
            fn ensure_ready<'a>(
                &'a self,
                _ticket: &'a Ticket,
            ) -> BoxFuture<'a, Result<Box<dyn WorkAdmission>, String>> {
                Box::pin(async { Err("project bootstrap failed".to_string()) })
            }
        }

        let runner = RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                work_gate: Some(SharedWorkGate::new(Arc::new(DenyGate))),
                ..RunnerOptions::default()
            },
        );
        let mut ticket = ticket_in(Status::Verifying);
        let id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(id, Status::Verifying))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());
        assert!(
            runner.gateway().requests().is_empty(),
            "the refused project never opened a session"
        );
        assert!(
            runner.gateway().prompts().is_empty(),
            "no prompt was sent for the refused project"
        );
        let saved = runner.repo().get(id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Verifying);
        assert!(
            !saved
                .events
                .iter()
                .any(|event| matches!(event.kind, EventKind::AgentAction { .. })),
            "the gate refusal leaves the ticket untouched: {:?}",
            saved.events
        );
    }

    #[tokio::test]
    async fn work_gate_success_rechecks_ticket_status_before_dispatch() {
        struct BlockingGate {
            started: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
        }

        impl WorkGate for BlockingGate {
            fn ensure_ready<'a>(
                &'a self,
                _ticket: &'a Ticket,
            ) -> BoxFuture<'a, Result<Box<dyn WorkAdmission>, String>> {
                Box::pin(async move {
                    self.started.notify_one();
                    self.release.notified().await;
                    Ok(Box::new(()) as Box<dyn WorkAdmission>)
                })
            }
        }

        let gate = Arc::new(BlockingGate {
            started: Arc::new(tokio::sync::Notify::new()),
            release: Arc::new(tokio::sync::Notify::new()),
        });
        let runner = RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                work_gate: Some(SharedWorkGate::new(gate.clone())),
                ..RunnerOptions::default()
            },
        );
        let mut ticket = ticket_in(Status::Verifying);
        let id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(id, Status::Verifying))
            .await
            .unwrap();

        let processing = runner.run_once();
        let move_ticket = async {
            gate.started.notified().await;
            ticket.status = Status::Blocked;
            runner.repo().save(&mut ticket).await.unwrap();
            gate.release.notify_one();
        };
        let (processed, ()) = tokio::join!(processing, move_ticket);

        assert!(processed.unwrap());
        assert!(
            runner.gateway().requests().is_empty(),
            "a ticket moved during bootstrap must not open a session"
        );
        assert!(
            runner.gateway().prompts().is_empty(),
            "a ticket moved during bootstrap must not receive prompts"
        );
        let saved = runner.repo().get(id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Blocked);
    }

    #[tokio::test]
    async fn work_gate_success_rechecks_ticket_project_before_dispatch() {
        struct BlockingGate {
            started: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
        }

        impl WorkGate for BlockingGate {
            fn ensure_ready<'a>(
                &'a self,
                _ticket: &'a Ticket,
            ) -> BoxFuture<'a, Result<Box<dyn WorkAdmission>, String>> {
                Box::pin(async move {
                    self.started.notify_one();
                    self.release.notified().await;
                    Ok(Box::new(()) as Box<dyn WorkAdmission>)
                })
            }
        }

        let gate = Arc::new(BlockingGate {
            started: Arc::new(tokio::sync::Notify::new()),
            release: Arc::new(tokio::sync::Notify::new()),
        });
        let runner = RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                work_gate: Some(SharedWorkGate::new(gate.clone())),
                ..RunnerOptions::default()
            },
        );
        let mut ticket = ticket_in(Status::Verifying);
        ticket.project = Some("/checked/project".to_string());
        let id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(id, Status::Verifying))
            .await
            .unwrap();

        let processing = runner.run_once();
        let move_ticket = async {
            gate.started.notified().await;
            ticket.project = Some("/different/project".to_string());
            runner.repo().save(&mut ticket).await.unwrap();
            gate.release.notify_one();
        };
        let (processed, ()) = tokio::join!(processing, move_ticket);

        assert!(processed.unwrap());
        assert!(
            runner.gateway().requests().is_empty(),
            "a ticket whose project changed during bootstrap must not open a session"
        );
        assert!(
            runner.gateway().prompts().is_empty(),
            "a ticket whose project changed during bootstrap must not receive prompts"
        );
        let saved = runner.repo().get(id).await.unwrap().unwrap();
        assert_eq!(saved.project.as_deref(), Some("/different/project"));
    }

    /// A work-gate admission token stays alive until the role session has
    /// opened, then drops before the rest of the step: the provider's
    /// binding lock protects the check through session start without being
    /// held for minutes-long agent work.
    #[tokio::test]
    async fn work_gate_admission_is_held_through_session_open() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct AdmissionGuard {
            live: Arc<AtomicBool>,
            recorded: Arc<Mutex<Vec<(SessionHandle, bool)>>>,
        }
        impl Drop for AdmissionGuard {
            fn drop(&mut self) {
                self.live.store(false, Ordering::SeqCst);
            }
        }
        impl WorkAdmission for AdmissionGuard {
            fn record_session_opened<'a>(
                &'a self,
                handle: &'a SessionHandle,
            ) -> BoxFuture<'a, Result<(), String>> {
                let live = self.live.load(Ordering::SeqCst);
                self.recorded.lock().unwrap().push((handle.clone(), live));
                Box::pin(async { Ok(()) })
            }
        }

        struct HoldingGate {
            live: Arc<AtomicBool>,
            recorded: Arc<Mutex<Vec<(SessionHandle, bool)>>>,
        }
        impl WorkGate for HoldingGate {
            fn ensure_ready<'a>(
                &'a self,
                _ticket: &'a Ticket,
            ) -> BoxFuture<'a, Result<Box<dyn WorkAdmission>, String>> {
                let live = self.live.clone();
                let recorded = self.recorded.clone();
                Box::pin(async move {
                    live.store(true, Ordering::SeqCst);
                    Ok(Box::new(AdmissionGuard { live, recorded }) as Box<dyn WorkAdmission>)
                })
            }
        }

        struct AdmissionCheckingGateway {
            inner: StubSessionGateway,
            live: Arc<AtomicBool>,
            opened_while_held: Arc<AtomicBool>,
        }
        impl SessionGateway for AdmissionCheckingGateway {
            async fn open(&self, request: SessionRequest) -> Result<SessionHandle, GatewayError> {
                self.opened_while_held
                    .store(self.live.load(Ordering::SeqCst), Ordering::SeqCst);
                SessionGateway::open(&self.inner, request).await
            }

            async fn send_prompt(
                &self,
                session_id: &str,
                prompt: String,
            ) -> Result<(), GatewayError> {
                SessionGateway::send_prompt(&self.inner, session_id, prompt).await
            }

            async fn transcript(
                &self,
                session_id: &str,
            ) -> Result<Vec<TranscriptEntry>, GatewayError> {
                SessionGateway::transcript(&self.inner, session_id).await
            }

            async fn close(&self, session_id: &str) -> Result<(), GatewayError> {
                SessionGateway::close(&self.inner, session_id).await
            }
        }

        let live = Arc::new(AtomicBool::new(false));
        let opened_while_held = Arc::new(AtomicBool::new(false));
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let gateway = AdmissionCheckingGateway {
            inner: StubSessionGateway::new(),
            live: live.clone(),
            opened_while_held: opened_while_held.clone(),
        };
        let runner = RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            gateway,
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                work_gate: Some(SharedWorkGate::new(Arc::new(HoldingGate {
                    live: live.clone(),
                    recorded: recorded.clone(),
                }))),
                ..RunnerOptions::default()
            },
        );
        let mut ticket = ticket_in(Status::Verifying);
        let id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(id, Status::Verifying))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());
        assert!(
            opened_while_held.load(Ordering::SeqCst),
            "the gate's admission token must still be alive when the session opens"
        );
        assert!(
            !live.load(Ordering::SeqCst),
            "the admission token drops once the session has opened"
        );
        let recorded = recorded.lock().unwrap();
        assert_eq!(
            recorded.len(),
            1,
            "the admission callback runs once for the opened session"
        );
        assert_eq!(
            recorded[0].0.ticket_id, id,
            "the callback receives the opened session handle"
        );
        assert!(
            recorded[0].1,
            "the admission token is still alive while the callback records the session"
        );
    }

    /// Regression for the auto-approval/mirror race: the runner must persist
    /// the opened session before releasing work admission, so the server sees
    /// the session in flight even when the async transcript mirror has not
    /// delivered `session.created` yet.
    #[tokio::test]
    async fn runner_records_opened_session_before_releasing_admission() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct AdmissionGuard(Arc<AtomicBool>);
        impl Drop for AdmissionGuard {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        impl WorkAdmission for AdmissionGuard {}

        struct HoldingGate {
            live: Arc<AtomicBool>,
        }
        impl WorkGate for HoldingGate {
            fn ensure_ready<'a>(
                &'a self,
                _ticket: &'a Ticket,
            ) -> BoxFuture<'a, Result<Box<dyn WorkAdmission>, String>> {
                let live = self.live.clone();
                Box::pin(async move {
                    live.store(true, Ordering::SeqCst);
                    Ok(Box::new(AdmissionGuard(live)) as Box<dyn WorkAdmission>)
                })
            }
        }

        struct RecordingFinalizer {
            live: Arc<AtomicBool>,
            recorded_while_held: Arc<AtomicBool>,
            recorded_session: Arc<Mutex<Option<String>>>,
        }
        impl TranscriptFinalizer for RecordingFinalizer {
            fn snapshot<'a>(&'a self, _session_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
                Box::pin(async { Ok(()) })
            }

            fn finalize_ticket<'a>(
                &'a self,
                _ticket_id: TicketId,
            ) -> BoxFuture<'a, Result<u32, String>> {
                Box::pin(async { Ok(0) })
            }

            fn record_opened<'a>(
                &'a self,
                handle: &'a SessionHandle,
            ) -> BoxFuture<'a, Result<(), String>> {
                Box::pin(async move {
                    self.recorded_while_held
                        .store(self.live.load(Ordering::SeqCst), Ordering::SeqCst);
                    *self.recorded_session.lock().unwrap() = Some(handle.session_id.clone());
                    Ok(())
                })
            }
        }

        let live = Arc::new(AtomicBool::new(false));
        let recorded_while_held = Arc::new(AtomicBool::new(false));
        let recorded_session = Arc::new(Mutex::new(None));
        let runner = RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                work_gate: Some(SharedWorkGate::new(Arc::new(HoldingGate {
                    live: live.clone(),
                }))),
                finalizer: Some(Arc::new(RecordingFinalizer {
                    live: live.clone(),
                    recorded_while_held: recorded_while_held.clone(),
                    recorded_session: recorded_session.clone(),
                })),
                ..RunnerOptions::default()
            },
        );
        let mut ticket = ticket_in(Status::Verifying);
        let id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(id, Status::Verifying))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());
        assert!(
            recorded_while_held.load(Ordering::SeqCst),
            "the opened session must be recorded while the work admission is held"
        );
        assert!(
            !live.load(Ordering::SeqCst),
            "the admission token drops once the session has opened and been recorded"
        );
        assert!(
            recorded_session.lock().unwrap().is_some(),
            "the opened session binding must be persisted"
        );
    }

    #[derive(Default)]
    struct ReuseTestState {
        reusable: Mutex<Option<StoredSession>>,
        opened: Mutex<Vec<SessionHandle>>,
        closed: Mutex<Vec<String>>,
        refreshed: Mutex<Vec<String>>,
    }

    struct ReuseTestFinalizer(Arc<ReuseTestState>);

    impl TranscriptFinalizer for ReuseTestFinalizer {
        fn snapshot<'a>(&'a self, _session_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }

        fn finalize_ticket<'a>(
            &'a self,
            _ticket_id: TicketId,
        ) -> BoxFuture<'a, Result<u32, String>> {
            Box::pin(async { Ok(0) })
        }

        fn record_opened<'a>(
            &'a self,
            handle: &'a SessionHandle,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                self.0.opened.lock().unwrap().push(handle.clone());
                *self.0.reusable.lock().unwrap() = Some(StoredSession {
                    handle: handle.clone(),
                    closed: false,
                    closed_at: None,
                    closing: false,
                    closing_phase: None,
                    last_step_at: Some(unicron_core::time::now()),
                    directory: None,
                    current_role: Some(handle.role),
                    role_history: vec![unicron_core::ports::SessionRoleStep {
                        role: handle.role,
                        model: handle.model.clone(),
                        switched_at: handle.opened_at,
                    }],
                });
                Ok(())
            })
        }

        fn record_session_switch<'a>(
            &'a self,
            session_id: &'a str,
            role: ActorRole,
            model: Option<&'a str>,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                let mut reusable = self.0.reusable.lock().unwrap();
                if let Some(session) = reusable.as_mut()
                    && session.handle.session_id == session_id
                {
                    if session.role_history.is_empty() {
                        session
                            .role_history
                            .push(unicron_core::ports::SessionRoleStep {
                                role: session.current_role(),
                                model: session.handle.model.clone(),
                                switched_at: session.handle.opened_at,
                            });
                    }
                    session.current_role = Some(role);
                    session.handle.model = model.map(str::to_string);
                    session
                        .role_history
                        .push(unicron_core::ports::SessionRoleStep {
                            role,
                            model: model.map(str::to_string),
                            switched_at: unicron_core::time::now(),
                        });
                    session.last_step_at = Some(unicron_core::time::now());
                }
                Ok(())
            })
        }

        fn mark_session_closed<'a>(
            &'a self,
            session_id: &'a str,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                self.0.closed.lock().unwrap().push(session_id.to_string());
                let mut reusable = self.0.reusable.lock().unwrap();
                if reusable
                    .as_ref()
                    .is_some_and(|session| session.handle.session_id == session_id)
                {
                    *reusable = None;
                }
                Ok(())
            })
        }
    }

    struct ReuseAdmission {
        state: Arc<ReuseTestState>,
        reusable: Option<StoredSession>,
    }

    impl WorkAdmission for ReuseAdmission {
        fn reusable_session(&self) -> Option<StoredSession> {
            self.reusable.clone()
        }

        fn refresh_reused_session<'a>(
            &'a self,
            session_id: &'a str,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                self.state
                    .refreshed
                    .lock()
                    .unwrap()
                    .push(session_id.to_string());
                Ok(())
            })
        }
    }

    struct ReuseGate {
        state: Arc<ReuseTestState>,
    }

    impl WorkGate for ReuseGate {
        fn ensure_ready<'a>(
            &'a self,
            _ticket: &'a Ticket,
        ) -> BoxFuture<'a, Result<Box<dyn WorkAdmission>, String>> {
            Box::pin(async move {
                Ok(Box::new(ReuseAdmission {
                    state: self.state.clone(),
                    reusable: self.state.reusable.lock().unwrap().clone(),
                }) as Box<dyn WorkAdmission>)
            })
        }
    }

    fn reuse_test_runner(state: Arc<ReuseTestState>, factory_root: Option<PathBuf>) -> TestRunner {
        reuse_test_runner_with_scope(state, factory_root, SessionScope::Ticket)
    }

    fn reuse_test_runner_with_scope(
        state: Arc<ReuseTestState>,
        factory_root: Option<PathBuf>,
        session_scope: SessionScope,
    ) -> TestRunner {
        RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                factory_root,
                work_gate: Some(SharedWorkGate::new(Arc::new(ReuseGate {
                    state: state.clone(),
                }))),
                finalizer: Some(Arc::new(ReuseTestFinalizer(state))),
                proof_verifier: Some(fake_verified_proof),
                lifecycle: passing_lifecycle_option(),
                session_scope,
                ..RunnerOptions::default()
            },
        )
    }

    fn stored_session(handle: SessionHandle, model: &str) -> StoredSession {
        let mut handle = handle;
        handle.model = Some(model.to_string());
        StoredSession {
            handle,
            closed: false,
            closed_at: None,
            closing: false,
            closing_phase: None,
            last_step_at: Some(unicron_core::time::now()),
            directory: None,
            current_role: None,
            role_history: Vec::new(),
        }
    }

    #[test]
    fn transcript_slice_after_repeated_prompt_resolves_the_latest_prompt() {
        let prompt = "same prompt";
        let transcript = vec![
            TranscriptEntry {
                speaker: "user".to_string(),
                content: prompt.to_string(),
                at: unicron_core::time::now(),
                model: None,
                previous_model: None,
                tools: Vec::new(),
            },
            assistant_entry("unicron-verdict: failed: old attempt"),
            TranscriptEntry {
                speaker: "user".to_string(),
                content: prompt.to_string(),
                at: unicron_core::time::now(),
                model: None,
                previous_model: None,
                tools: Vec::new(),
            },
            assistant_entry("unicron-verdict: ok"),
        ];
        let slice = transcript_slice_after_prompt(&transcript, prompt).expect("prompt found");
        assert_eq!(slice.len(), 1);
        assert!(slice[0].content.contains("unicron-verdict: ok"));
    }

    #[tokio::test]
    async fn reuses_open_session_per_ticket_role_across_retries() {
        let state = Arc::new(ReuseTestState::default());
        let runner = reuse_test_runner(state.clone(), None);
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        // A protocol failure (no verdict line) keeps the verifier retry path
        // in `verifying`; an explicit agent-reported `failed:` verdict routes
        // back to the implementer instead.
        runner.gateway().set_transcript(vec![assistant_entry(
            "verifier step ended without a verdict",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();
        assert!(runner.run_once().await.unwrap());
        let failed = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(failed.status, Status::Verifying);
        assert_eq!(failed.consecutive_failures, 1);
        assert_eq!(runner.gateway().requests().len(), 1);
        let first_session = state
            .reusable
            .lock()
            .unwrap()
            .as_ref()
            .expect("first opened session stored")
            .handle
            .session_id
            .clone();
        assert_eq!(state.opened.lock().unwrap().len(), 1);

        // Retry the same ticket and role: admission returns the open session;
        // the runner reuses it without calling gateway.open and resolves the
        // latest needfulness/task prompts from the accumulated transcript.
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("suites ran\nunicron-verdict: ok")]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();
        assert!(runner.run_once().await.unwrap());

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::DevopsReleaseEngineer);
        assert_eq!(
            runner.gateway().requests().len(),
            1,
            "the retry reuses the stored session instead of opening another"
        );
        assert_eq!(
            state.opened.lock().unwrap().len(),
            1,
            "no new session binding is recorded on reuse"
        );
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 4, "two prompts per attempt");
        assert!(
            prompts.iter().all(|(id, _)| id == &first_session),
            "retry prompts stay on the reused session: {prompts:?}"
        );
        assert!(state.closed.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn reuses_open_session_across_ready_and_implementing() {
        let state = Arc::new(ReuseTestState::default());
        let root = tempfile::tempdir().expect("tempdir").keep();
        let runner = reuse_test_runner(state.clone(), Some(root));
        let mut ticket = ticket_in(Status::Ready);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "unicron-verdict: failed: implementer retry",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Ready))
            .await
            .unwrap();
        assert!(runner.run_once().await.unwrap());

        let after_ready = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(after_ready.status, Status::Implementing);
        assert_eq!(runner.gateway().requests().len(), 1);
        let first_session = state
            .reusable
            .lock()
            .unwrap()
            .as_ref()
            .expect("implementer session stored")
            .handle
            .session_id
            .clone();

        runner
            .gateway()
            .set_transcript(vec![assistant_entry("implemented\nunicron-verdict: ok")]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();
        assert!(runner.run_once().await.unwrap());

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::FrontendEngineer);
        assert_eq!(
            runner.gateway().requests().len(),
            1,
            "Implementer across Ready and Implementing reuses one session"
        );
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 4);
        assert!(
            prompts.iter().all(|(id, _)| id == &first_session),
            "all prompts remain on the reused implementer session"
        );
        assert_eq!(state.opened.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn reused_ready_session_refreshes_marker_after_entry_save() {
        let state = Arc::new(ReuseTestState::default());
        let runner = reuse_test_runner(state.clone(), None);
        let mut ticket = ticket_in(Status::Ready);
        let ticket_id = ticket.id;
        let implementer_model = RoleModels::from_config(&config())
            .expect("models resolve")
            .for_actor(ActorRole::Implementer)
            .expect("implementer model")
            .to_string();
        let existing_handle = runner
            .gateway()
            .open(SessionRequest {
                ticket_id,
                role: ActorRole::Implementer,
                model: Some(implementer_model.clone()),
                directory: None,
            })
            .await
            .expect("register the pre-existing remote session");
        let existing = stored_session(existing_handle.clone(), &implementer_model);
        *state.reusable.lock().unwrap() = Some(existing);
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "unicron-verdict: failed: implementer retry",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Ready))
            .await
            .unwrap();
        assert!(runner.run_once().await.unwrap());

        let after = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(after.status, Status::Implementing);
        assert_eq!(
            runner.gateway().requests().len(),
            1,
            "the reusable implementer session is reused without opening a new one"
        );
        let prompts = runner.gateway().prompts();
        assert!(!prompts.is_empty());
        assert!(
            prompts
                .iter()
                .all(|(id, _)| id == &existing_handle.session_id),
            "reused-session prompts stay on the pre-existing session: {prompts:?}"
        );
        assert_eq!(
            state.refreshed.lock().unwrap().as_slice(),
            std::slice::from_ref(&existing_handle.session_id),
            "the runner refreshes the reused session step marker after the Ready entry save"
        );
        assert!(
            state.opened.lock().unwrap().is_empty(),
            "reuse does not record a new session row"
        );
    }

    #[tokio::test]
    async fn reused_remote_gone_session_is_closed_and_a_fresh_session_opens_once() {
        let state = Arc::new(ReuseTestState::default());
        let ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        let model = RoleModels::from_config(&config())
            .expect("models resolve")
            .for_actor(ActorRole::Verifier)
            .expect("verifier model")
            .to_string();
        let gone = stored_session(
            SessionHandle {
                session_id: "remote-gone-session".to_string(),
                ticket_id,
                role: ActorRole::Verifier,
                model: Some(model),
                opened_at: unicron_core::time::now(),
            },
            RoleModels::from_config(&config())
                .expect("models resolve")
                .for_actor(ActorRole::Verifier)
                .expect("verifier model"),
        );
        *state.reusable.lock().unwrap() = Some(gone);
        let runner = reuse_test_runner(state.clone(), None);
        let mut stored = ticket.clone();
        runner.repo().save(&mut stored).await.unwrap();
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("suites ran\nunicron-verdict: ok")]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::DevopsReleaseEngineer);
        assert_eq!(
            state.closed.lock().unwrap().as_slice(),
            ["remote-gone-session"],
            "the gone reused session ledger row is closed cleanly"
        );
        let requests = runner.gateway().requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].role, ActorRole::Verifier);
        let fresh = state.opened.lock().unwrap();
        assert_eq!(fresh.len(), 1, "one fresh session opened for the attempt");
        assert_ne!(fresh[0].session_id, "remote-gone-session");
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 2);
        assert!(prompts.iter().all(|(id, _)| id == &fresh[0].session_id));
    }

    #[tokio::test]
    async fn model_change_switches_the_reused_ticket_session() {
        let state = Arc::new(ReuseTestState::default());
        let ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        let stale = stored_session(
            SessionHandle {
                session_id: "old-model-session".to_string(),
                ticket_id,
                role: ActorRole::Verifier,
                model: Some("old/model#low".to_string()),
                opened_at: unicron_core::time::now(),
            },
            "old/model#low",
        );
        *state.reusable.lock().unwrap() = Some(stale);
        let runner = reuse_test_runner(state.clone(), None);
        runner.gateway().track_session(
            "old-model-session",
            ActorRole::Verifier,
            Some("old/model#low"),
        );
        let mut stored = ticket.clone();
        runner.repo().save(&mut stored).await.unwrap();
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("suites ran\nunicron-verdict: ok")]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::DevopsReleaseEngineer);
        assert!(
            runner.gateway().requests().is_empty(),
            "ticket-scoped reuse switches the existing session instead of opening fresh"
        );
        assert_eq!(
            runner.gateway().model_switches(),
            vec![(
                "old-model-session".to_string(),
                "other/verifier-model".to_string()
            )],
            "the reused session switches to the current role model"
        );
        assert!(runner.gateway().agent_switches().is_empty());
        assert!(state.opened.lock().unwrap().is_empty());
        assert!(state.closed.lock().unwrap().is_empty());
        let reusable = state.reusable.lock().unwrap();
        let reusable = reusable.as_ref().expect("shared session remains reusable");
        assert_eq!(
            reusable.handle.model.as_deref(),
            Some("other/verifier-model")
        );
        assert_eq!(reusable.current_role(), ActorRole::Verifier);
    }

    #[tokio::test]
    async fn role_scope_model_change_opens_a_fresh_session_instead_of_reusing() {
        let state = Arc::new(ReuseTestState::default());
        let ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        let stale = stored_session(
            SessionHandle {
                session_id: "old-model-session".to_string(),
                ticket_id,
                role: ActorRole::Verifier,
                model: Some("old/model#low".to_string()),
                opened_at: unicron_core::time::now(),
            },
            "old/model#low",
        );
        *state.reusable.lock().unwrap() = Some(stale);
        let runner = reuse_test_runner_with_scope(state.clone(), None, SessionScope::Role);
        let mut stored = ticket.clone();
        runner.repo().save(&mut stored).await.unwrap();
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("suites ran\nunicron-verdict: ok")]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::DevopsReleaseEngineer);
        let requests = runner.gateway().requests();
        assert_eq!(
            requests.len(),
            1,
            "role-scoped fallback opens a fresh session on a model mismatch"
        );
        assert_eq!(
            requests[0].model.as_deref(),
            Some("other/verifier-model"),
            "fresh session binds the current role model"
        );
        assert!(runner.gateway().model_switches().is_empty());
        let fresh = state.opened.lock().unwrap();
        assert_eq!(fresh.len(), 1);
        assert_ne!(fresh[0].session_id, "old-model-session");
        assert!(state.closed.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn ticket_scope_switches_agent_and_model_across_roles() {
        let state = Arc::new(ReuseTestState::default());
        let ticket = ticket_in(Status::DevopsReleaseEngineer);
        let ticket_id = ticket.id;
        let models = RoleModels::from_config(&config()).expect("models resolve");
        let devops_model = models
            .for_actor(ActorRole::DevopsReleaseEngineer)
            .expect("devops model")
            .to_string();
        let shared = stored_session(
            SessionHandle {
                session_id: "shared-session".to_string(),
                ticket_id,
                role: ActorRole::SiteReliabilityEngineer,
                model: Some("old/model#low".to_string()),
                opened_at: unicron_core::time::now(),
            },
            "old/model#low",
        );
        *state.reusable.lock().unwrap() = Some(shared);
        let runner = reuse_test_runner(state.clone(), None);
        runner.gateway().track_session(
            "shared-session",
            ActorRole::SiteReliabilityEngineer,
            Some("old/model#low"),
        );
        let mut stored = ticket.clone();
        runner.repo().save(&mut stored).await.unwrap();
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("unicron-verdict: ok")]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::DevopsReleaseEngineer,
            ))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());
        assert!(runner.gateway().requests().is_empty());
        assert_eq!(
            runner.gateway().agent_switches(),
            vec![(
                "shared-session".to_string(),
                "devops_release_engineer".to_string()
            )]
        );
        let model_switches = runner.gateway().model_switches();
        assert_eq!(model_switches.len(), 1, "{model_switches:?}");
        assert_eq!(model_switches[0].0, "shared-session");
        assert_eq!(model_switches[0].1, devops_model);
        assert!(state.closed.lock().unwrap().is_empty());
        let reusable = state.reusable.lock().unwrap();
        let reusable = reusable.as_ref().expect("shared session remains reusable");
        assert_eq!(reusable.current_role(), ActorRole::DevopsReleaseEngineer);
        let roles: Vec<ActorRole> = reusable.role_history.iter().map(|s| s.role).collect();
        assert_eq!(
            roles,
            vec![
                ActorRole::SiteReliabilityEngineer,
                ActorRole::DevopsReleaseEngineer
            ]
        );
    }

    #[tokio::test]
    async fn ticket_scope_switch_failures_fail_the_step_before_prompts() {
        for failure in ["agent", "model"] {
            let state = Arc::new(ReuseTestState::default());
            let ticket = ticket_in(Status::DevopsReleaseEngineer);
            let ticket_id = ticket.id;
            let models = RoleModels::from_config(&config()).expect("models resolve");
            let devops_model = models
                .for_actor(ActorRole::DevopsReleaseEngineer)
                .expect("devops model")
                .to_string();
            let shared = stored_session(
                SessionHandle {
                    session_id: "shared-session".to_string(),
                    ticket_id,
                    role: ActorRole::SiteReliabilityEngineer,
                    model: Some(devops_model.clone()),
                    opened_at: unicron_core::time::now(),
                },
                &devops_model,
            );
            *state.reusable.lock().unwrap() = Some(shared);
            let runner = reuse_test_runner(state.clone(), None);
            runner.gateway().track_session(
                "shared-session",
                ActorRole::SiteReliabilityEngineer,
                Some(&devops_model),
            );
            if failure == "agent" {
                runner
                    .gateway()
                    .fail_switch_agent(GatewayError::Backend("agent switch refused".to_string()));
            } else {
                // Same role (devops) with a different current model forces a
                // model switch failure.
                let mut shared = stored_session(
                    SessionHandle {
                        session_id: "shared-session".to_string(),
                        ticket_id,
                        role: ActorRole::DevopsReleaseEngineer,
                        model: Some("old/model#low".to_string()),
                        opened_at: unicron_core::time::now(),
                    },
                    "old/model#low",
                );
                shared.current_role = Some(ActorRole::DevopsReleaseEngineer);
                *state.reusable.lock().unwrap() = Some(shared);
                runner
                    .gateway()
                    .fail_switch_model(GatewayError::Backend("model switch refused".to_string()));
            }
            let mut stored = ticket.clone();
            runner.repo().save(&mut stored).await.unwrap();
            runner
                .queue()
                .publish(WorkTrigger::for_status(
                    ticket_id,
                    Status::DevopsReleaseEngineer,
                ))
                .await
                .unwrap();

            assert!(runner.run_once().await.unwrap());
            let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
            assert_eq!(saved.status, Status::DevopsReleaseEngineer, "{failure}");
            assert_eq!(saved.consecutive_failures, 1, "{failure}");
            assert!(
                runner.gateway().prompts().is_empty(),
                "{failure}: no prompt is delivered after a switch failure"
            );
            assert!(
                runner.gateway().requests().is_empty(),
                "{failure}: no fresh session opens on a non-gone switch failure"
            );
            assert!(state.closed.lock().unwrap().is_empty(), "{failure}");
        }
    }

    #[tokio::test]
    async fn ticket_scope_gone_on_switch_closes_ledger_and_opens_one_fresh_session() {
        let state = Arc::new(ReuseTestState::default());
        let ticket = ticket_in(Status::DevopsReleaseEngineer);
        let ticket_id = ticket.id;
        let models = RoleModels::from_config(&config()).expect("models resolve");
        let devops_model = models
            .for_actor(ActorRole::DevopsReleaseEngineer)
            .expect("devops model")
            .to_string();
        let shared = stored_session(
            SessionHandle {
                session_id: "shared-gone".to_string(),
                ticket_id,
                role: ActorRole::SiteReliabilityEngineer,
                model: Some(devops_model.clone()),
                opened_at: unicron_core::time::now(),
            },
            &devops_model,
        );
        *state.reusable.lock().unwrap() = Some(shared);
        let runner = reuse_test_runner(state.clone(), None);
        runner
            .gateway()
            .fail_switch_agent(GatewayError::SessionNotFound("shared-gone".to_string()));
        let mut stored = ticket.clone();
        runner.repo().save(&mut stored).await.unwrap();
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("unicron-verdict: ok")]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::DevopsReleaseEngineer,
            ))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::SiteReliabilityEngineer);
        assert_eq!(state.closed.lock().unwrap().as_slice(), ["shared-gone"]);
        let requests = runner.gateway().requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].role, ActorRole::DevopsReleaseEngineer);
        let fresh = state.opened.lock().unwrap();
        assert_eq!(fresh.len(), 1);
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 2);
        assert!(prompts.iter().all(|(id, _)| id == &fresh[0].session_id));
    }

    #[tokio::test]
    async fn ticket_scope_directory_mismatch_opens_a_fresh_session() {
        let state = Arc::new(ReuseTestState::default());
        let ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        let models = RoleModels::from_config(&config()).expect("models resolve");
        let verifier_model = models
            .for_actor(ActorRole::Verifier)
            .expect("verifier model")
            .to_string();
        let mut shared = stored_session(
            SessionHandle {
                session_id: "other-directory-session".to_string(),
                ticket_id,
                role: ActorRole::Verifier,
                model: Some(verifier_model.clone()),
                opened_at: unicron_core::time::now(),
            },
            &verifier_model,
        );
        shared.directory = Some("/projects/other".to_string());
        *state.reusable.lock().unwrap() = Some(shared);
        let runner = reuse_test_runner(state.clone(), Some(PathBuf::from("/projects/current")));
        let mut stored = ticket.clone();
        runner.repo().save(&mut stored).await.unwrap();
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("suites ran\nunicron-verdict: ok")]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());
        let requests = runner.gateway().requests();
        assert_eq!(
            requests.len(),
            1,
            "directory mismatch opens a fresh session"
        );
        assert_eq!(requests[0].directory.as_deref(), Some("/projects/current"));
        let fresh = state.opened.lock().unwrap();
        assert_eq!(fresh.len(), 1);
        assert_ne!(fresh[0].session_id, "other-directory-session");
        assert!(runner.gateway().agent_switches().is_empty());
        assert!(runner.gateway().model_switches().is_empty());
    }

    #[tokio::test]
    async fn closed_reusable_session_opens_a_fresh_session() {
        let state = Arc::new(ReuseTestState::default());
        let ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        let mut closed = stored_session(
            SessionHandle {
                session_id: "closed-session".to_string(),
                ticket_id,
                role: ActorRole::Verifier,
                model: Some("other/verifier-model".to_string()),
                opened_at: unicron_core::time::now(),
            },
            "other/verifier-model",
        );
        closed.closed = true;
        *state.reusable.lock().unwrap() = Some(closed);
        let runner = reuse_test_runner(state.clone(), None);
        let mut stored = ticket.clone();
        runner.repo().save(&mut stored).await.unwrap();
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("suites ran\nunicron-verdict: ok")]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());
        assert_eq!(
            runner.gateway().requests().len(),
            1,
            "closed stored session is not reused"
        );
        let fresh = state.opened.lock().unwrap();
        assert_eq!(fresh.len(), 1);
        assert_ne!(fresh[0].session_id, "closed-session");
    }

    /// Regression for fail-closed admission release: if recording the opened
    /// session fails, the runner must not send any prompt or release admission
    /// before closing the unstarted session, and the step must fail.
    #[tokio::test]
    async fn runner_fails_closed_when_session_record_fails_before_releasing_admission() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        struct AdmissionGuard(Arc<AtomicBool>);
        impl Drop for AdmissionGuard {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        impl WorkAdmission for AdmissionGuard {}

        struct HoldingGate {
            live: Arc<AtomicBool>,
        }
        impl WorkGate for HoldingGate {
            fn ensure_ready<'a>(
                &'a self,
                _ticket: &'a Ticket,
            ) -> BoxFuture<'a, Result<Box<dyn WorkAdmission>, String>> {
                let live = self.live.clone();
                Box::pin(async move {
                    live.store(true, Ordering::SeqCst);
                    Ok(Box::new(AdmissionGuard(live)) as Box<dyn WorkAdmission>)
                })
            }
        }

        struct FailingFinalizer;
        impl TranscriptFinalizer for FailingFinalizer {
            fn snapshot<'a>(&'a self, _session_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
                Box::pin(async { Ok(()) })
            }

            fn finalize_ticket<'a>(
                &'a self,
                _ticket_id: TicketId,
            ) -> BoxFuture<'a, Result<u32, String>> {
                Box::pin(async { Ok(0) })
            }

            fn record_opened<'a>(
                &'a self,
                _handle: &'a SessionHandle,
            ) -> BoxFuture<'a, Result<(), String>> {
                Box::pin(async { Err("session store unavailable".to_string()) })
            }
        }

        struct AdmissionObservingGateway {
            inner: Arc<StubSessionGateway>,
            live: Arc<AtomicBool>,
            prompt_attempts: Arc<AtomicUsize>,
            close_called: Arc<AtomicBool>,
            close_while_held: Arc<AtomicBool>,
        }
        impl SessionGateway for AdmissionObservingGateway {
            async fn open(&self, request: SessionRequest) -> Result<SessionHandle, GatewayError> {
                SessionGateway::open(&*self.inner, request).await
            }

            async fn send_prompt(
                &self,
                session_id: &str,
                prompt: String,
            ) -> Result<(), GatewayError> {
                self.prompt_attempts.fetch_add(1, Ordering::SeqCst);
                SessionGateway::send_prompt(&*self.inner, session_id, prompt).await
            }

            async fn send_prompt_without_tools(
                &self,
                session_id: &str,
                prompt: String,
            ) -> Result<(), GatewayError> {
                self.prompt_attempts.fetch_add(1, Ordering::SeqCst);
                SessionGateway::send_prompt_without_tools(&*self.inner, session_id, prompt).await
            }

            async fn transcript(
                &self,
                session_id: &str,
            ) -> Result<Vec<TranscriptEntry>, GatewayError> {
                SessionGateway::transcript(&*self.inner, session_id).await
            }

            async fn close(&self, session_id: &str) -> Result<(), GatewayError> {
                self.close_called.store(true, Ordering::SeqCst);
                self.close_while_held
                    .store(self.live.load(Ordering::SeqCst), Ordering::SeqCst);
                SessionGateway::close(&*self.inner, session_id).await
            }
        }

        let live = Arc::new(AtomicBool::new(false));
        let prompt_attempts = Arc::new(AtomicUsize::new(0));
        let close_called = Arc::new(AtomicBool::new(false));
        let close_while_held = Arc::new(AtomicBool::new(false));
        let stub = Arc::new(StubSessionGateway::new());
        let runner = RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            AdmissionObservingGateway {
                inner: stub.clone(),
                live: live.clone(),
                prompt_attempts: prompt_attempts.clone(),
                close_called: close_called.clone(),
                close_while_held: close_while_held.clone(),
            },
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                work_gate: Some(SharedWorkGate::new(Arc::new(HoldingGate {
                    live: live.clone(),
                }))),
                finalizer: Some(Arc::new(FailingFinalizer)),
                ..RunnerOptions::default()
            },
        );
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());
        assert!(
            close_called.load(Ordering::SeqCst),
            "the unstarted session must be closed when recording fails"
        );
        assert!(
            close_while_held.load(Ordering::SeqCst),
            "the close must happen while work admission is still held"
        );
        assert!(
            !live.load(Ordering::SeqCst),
            "admission drops after the close attempt"
        );
        assert_eq!(
            prompt_attempts.load(Ordering::SeqCst),
            0,
            "no prompt may be sent after failing to record the session"
        );
        assert!(stub.prompts().is_empty());
        let closed = stub.closed();
        assert_eq!(closed.len(), 1, "unstarted session closed: {closed:?}");
        assert!(closed[0].starts_with("stub-"), "{}", closed[0]);
        assert_eq!(stub.requests().len(), 1);

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Verifying);
        assert_eq!(saved.consecutive_failures, 1);
        let failure = saved.failure_history.last().expect("failed step recorded");
        assert!(
            failure
                .summary
                .contains("failed to record the opened session before releasing admission"),
            "{}",
            failure.summary
        );
        assert!(
            failure.summary.contains("session store unavailable"),
            "{}",
            failure.summary
        );
        let audit = saved
            .events
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                EventKind::BestPracticesAudit { audit } => Some(audit),
                _ => None,
            })
            .expect("audit recorded");
        assert_eq!(audit.outcome, StepOutcome::Failed);
        assert_eq!(audit.failure_stage.as_deref(), Some("session_open"));
    }

    /// A failed admission-ledger write must fail the step before any prompt
    /// is sent and close the just-opened unstarted session while the
    /// admission token is still held, so a restarted worker can never admit
    /// duplicate work against the remote run.
    #[tokio::test]
    async fn failed_admission_ledger_write_fails_step_without_prompts_and_closes_session() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct FailingAdmission {
            live: Arc<AtomicBool>,
        }
        impl Drop for FailingAdmission {
            fn drop(&mut self) {
                self.live.store(false, Ordering::SeqCst);
            }
        }
        impl WorkAdmission for FailingAdmission {
            fn record_session_opened<'a>(
                &'a self,
                _handle: &'a SessionHandle,
            ) -> BoxFuture<'a, Result<(), String>> {
                Box::pin(async { Err("admission ledger unavailable".to_string()) })
            }
        }

        struct FailingGate {
            live: Arc<AtomicBool>,
        }
        impl WorkGate for FailingGate {
            fn ensure_ready<'a>(
                &'a self,
                _ticket: &'a Ticket,
            ) -> BoxFuture<'a, Result<Box<dyn WorkAdmission>, String>> {
                let live = self.live.clone();
                Box::pin(async move {
                    live.store(true, Ordering::SeqCst);
                    Ok(Box::new(FailingAdmission { live }) as Box<dyn WorkAdmission>)
                })
            }
        }

        struct CloseTrackingGateway {
            inner: StubSessionGateway,
            live: Arc<AtomicBool>,
            closes: Arc<Mutex<Vec<(String, bool)>>>,
        }
        impl SessionGateway for CloseTrackingGateway {
            async fn open(&self, request: SessionRequest) -> Result<SessionHandle, GatewayError> {
                SessionGateway::open(&self.inner, request).await
            }

            async fn send_prompt(
                &self,
                session_id: &str,
                prompt: String,
            ) -> Result<(), GatewayError> {
                SessionGateway::send_prompt(&self.inner, session_id, prompt).await
            }

            async fn transcript(
                &self,
                session_id: &str,
            ) -> Result<Vec<TranscriptEntry>, GatewayError> {
                SessionGateway::transcript(&self.inner, session_id).await
            }

            async fn close(&self, session_id: &str) -> Result<(), GatewayError> {
                self.closes
                    .lock()
                    .unwrap()
                    .push((session_id.to_string(), self.live.load(Ordering::SeqCst)));
                SessionGateway::close(&self.inner, session_id).await
            }
        }

        let live = Arc::new(AtomicBool::new(false));
        let closes = Arc::new(Mutex::new(Vec::new()));
        let gateway = CloseTrackingGateway {
            inner: StubSessionGateway::new(),
            live: live.clone(),
            closes: closes.clone(),
        };
        let runner = RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            gateway,
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                work_gate: Some(SharedWorkGate::new(Arc::new(FailingGate {
                    live: live.clone(),
                }))),
                ..RunnerOptions::default()
            },
        );
        let mut ticket = ticket_in(Status::Verifying);
        let id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(id, Status::Verifying))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());
        assert!(
            !live.load(Ordering::SeqCst),
            "the admission token drops after the failed step"
        );
        assert!(
            runner.gateway().inner.prompts().is_empty(),
            "no prompt may be sent when the admission ledger write failed"
        );
        {
            let closes = closes.lock().unwrap();
            assert_eq!(
                closes.len(),
                1,
                "the newly opened unstarted session is closed once"
            );
            assert!(
                !closes[0].0.is_empty(),
                "the opened session id is passed to close"
            );
            assert!(
                closes[0].1,
                "the session is closed while the admission token is still held"
            );
        }

        let saved = runner.repo().get(id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Verifying);
        let audit = latest_step_audit(&saved);
        assert_eq!(audit.failure_stage.as_deref(), Some("session_admission"));
        assert_eq!(audit.outcome, StepOutcome::Failed);
        assert!(
            saved.failure_history.iter().any(|failure| failure
                .summary
                .contains("failed to record opened session for work admission")),
            "the failed step records a clear admission summary: {:?}",
            saved.failure_history
        );
    }

    #[tokio::test]
    async fn an_unmet_definition_of_ready_prevents_implementer_dispatch() {
        let runner = test_runner();
        let mut ticket = Ticket::new("not ready");
        ticket.status = Status::Ready;
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Ready))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Ready);
        assert!(
            !saved
                .latest_gate_result(GateKind::DefinitionOfReady)
                .expect("DoR evaluated")
                .approved
        );
        assert!(runner.gateway().requests().is_empty());
        assert!(saved.events.iter().any(|event| matches!(
            event.kind,
            EventKind::GateFailed {
                gate: GateKind::DefinitionOfReady,
                ..
            }
        )));
    }

    #[tokio::test]
    async fn an_unapproved_ready_ticket_escalates_for_approval_instead_of_running() {
        let runner = test_runner();
        // Ready through the pipeline, but no human has approved the
        // proposal: the Definition of Ready is unmet before any agent acts.
        let mut ticket = Ticket::for_openspec_change(
            "Ship login",
            "add-login",
            "INVEST: add cookie-based login as one deliverable",
        );
        ticket.record_atomicity(
            true,
            "one independently deliverable outcome",
            Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
        );
        ticket.write_current_state_doc("current state: auth is ad hoc");
        advance(
            &mut ticket,
            Status::Ready,
            Actor::system(),
            &RuleBasedGateDecider,
        )
        .expect("ungated");
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Ready))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());

        // No agent ran; the spec's "proposal awaits human approval" case
        // moved the ticket to blocked for review.
        assert!(
            runner.gateway().requests().is_empty(),
            "no implementer session was opened"
        );
        let stored = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert!(stored.is_blocked());
        assert_eq!(
            stored.blocked.as_ref().expect("blocked with a case").case,
            EscalationCase::ProposalApproval
        );
        assert!(stored.events.iter().any(|event| matches!(
            event.kind,
            EventKind::Escalated {
                case: EscalationCase::ProposalApproval,
                ..
            }
        )));
        assert!(
            runner.fanout().events().iter().any(|event| matches!(
                event.kind,
                EventKind::Escalated {
                    case: EscalationCase::ProposalApproval,
                    ..
                }
            )),
            "committed refusal events are published"
        );
    }

    #[tokio::test]
    async fn a_gate_refusal_is_rechecked_after_a_conflict_and_can_continue() {
        struct ApprovingRepo {
            inner: InMemoryTicketRepository,
            approve_before_next_save: Mutex<bool>,
        }

        impl TicketRepository for ApprovingRepo {
            async fn save(&self, ticket: &mut Ticket) -> Result<(), StorageError> {
                let approve = {
                    let mut armed = self
                        .approve_before_next_save
                        .lock()
                        .expect("approving repo poisoned");
                    std::mem::take(&mut *armed)
                };
                if approve {
                    let mut approved = self.inner.get(ticket.id).await?.expect("the ticket exists");
                    approved.approve_proposal("alice");
                    self.inner.save(&mut approved).await?;
                }
                self.inner.save(ticket).await
            }

            async fn get(&self, id: TicketId) -> Result<Option<Ticket>, StorageError> {
                self.inner.get(id).await
            }

            async fn list(&self) -> Result<Vec<Ticket>, StorageError> {
                self.inner.list().await
            }
        }

        let repo = ApprovingRepo {
            inner: InMemoryTicketRepository::new(),
            approve_before_next_save: Mutex::new(false),
        };
        let runner: RoleRunner<
            InMemoryWorkQueue,
            StubSessionGateway,
            ApprovingRepo,
            CollectorFanout,
        > = RoleRunner::new(
            InMemoryWorkQueue::new(),
            repo,
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions::default(),
        );
        let mut ticket = Ticket::for_openspec_change(
            "Ship login",
            "add-login",
            "INVEST: add cookie-based login as one deliverable",
        );
        ticket.record_atomicity(
            true,
            "one independently deliverable outcome",
            Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
        );
        ticket.write_current_state_doc("current state: auth is ad hoc");
        ticket
            .attach_verification_plan(unicron_core::test_support::passing_verification_plan(false));
        ticket.attach_environment_preflight(unicron_core::test_support::passing_preflight());
        advance(
            &mut ticket,
            Status::Ready,
            Actor::system(),
            &RuleBasedGateDecider,
        )
        .expect("ticket can enter Ready before approval");
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        *runner
            .repo()
            .approve_before_next_save
            .lock()
            .expect("approving repo poisoned") = true;
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Ready))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(
            saved.status,
            Status::FrontendEngineer,
            "the implementer step completed after the fresh Ready gate passed"
        );
        assert!(
            runner
                .gateway()
                .requests()
                .iter()
                .any(|request| request.role == ActorRole::Implementer),
            "the implementer continues after the fresh gate passes"
        );
        let published: Vec<_> = runner
            .fanout()
            .events()
            .iter()
            .map(|event| event.kind.name())
            .collect();
        assert!(published.contains(&"gate_approved"), "{published:?}");
        assert!(!published.contains(&"gate_failed"), "{published:?}");
    }

    #[tokio::test]
    async fn reapplying_a_gate_refusal_preserves_unmet_criteria_and_publishes_fresh_events() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Ready);
        ticket.approval = None;
        ticket.current_state_doc = None;
        runner.repo().save(&mut ticket).await.unwrap();
        let mut fresh = ticket.clone();
        let before = ticket.events.len();
        assert!(matches!(
            machine::advance(
                &mut ticket,
                Status::Implementing,
                Actor::system(),
                &RuleBasedGateDecider,
            ),
            Err(TransitionError::GateRefused { .. })
        ));
        runner.record_gate_refusal(&mut ticket);
        let pending = ticket.events[before..].to_vec();
        fresh.approve_proposal("alice");
        runner.repo().save(&mut fresh).await.unwrap();
        let fresh_start = fresh.events.len();
        let trigger = WorkTrigger::for_status(ticket.id, Status::Ready);

        let result = runner
            .persist(
                &mut ticket,
                &trigger,
                &pending,
                Step::GateRefusal,
                false,
                None,
            )
            .await
            .unwrap();
        let Persisted::Refused(events) = result else {
            panic!("remaining unmet criteria must stop the agent");
        };
        assert_eq!(ticket.status, Status::Ready);
        assert!(
            !ticket
                .latest_gate_result(GateKind::DefinitionOfReady)
                .unwrap()
                .approved
        );
        assert_eq!(events, ticket.events[fresh_start..]);
        assert!(matches!(events[0].kind, EventKind::GateFailed { .. }));
    }

    #[tokio::test]
    async fn prolonged_gate_contention_rechecks_gate_without_manufacturing_agent_failures() {
        struct GateContendingRepo {
            inner: InMemoryTicketRepository,
            conflicts: Mutex<u32>,
        }

        impl TicketRepository for GateContendingRepo {
            async fn save(&self, ticket: &mut Ticket) -> Result<(), StorageError> {
                let conflict = {
                    let mut remaining = self.conflicts.lock().unwrap();
                    let conflict = *remaining > 0;
                    *remaining = remaining.saturating_sub(1);
                    conflict
                };
                if conflict {
                    Err(StorageError::Conflict("gate contention".into()))
                } else {
                    self.inner.save(ticket).await
                }
            }

            async fn get(&self, id: TicketId) -> Result<Option<Ticket>, StorageError> {
                self.inner.get(id).await
            }

            async fn list(&self) -> Result<Vec<Ticket>, StorageError> {
                self.inner.list().await
            }
        }

        for approved in [false, true] {
            let mut ticket = ticket_in(Status::Ready);
            if !approved {
                ticket.approval = None;
            }
            let inner = InMemoryTicketRepository::new();
            inner.save(&mut ticket).await.unwrap();
            let runner = RoleRunner::new(
                InMemoryWorkQueue::new(),
                GateContendingRepo {
                    inner,
                    conflicts: Mutex::new(STEP_REAPPLIES + 3),
                },
                StubSessionGateway::new(),
                CollectorFanout::new(),
                RoleModels::from_config(&config()).unwrap(),
                RunnerOptions {
                    poll_interval: Duration::from_millis(10),
                    ..RunnerOptions::default()
                },
            );
            let trigger = WorkTrigger::for_status(ticket.id, Status::Ready);
            let before = ticket.events.len();
            let step = match machine::advance(
                &mut ticket,
                Status::Implementing,
                Actor::system(),
                &RuleBasedGateDecider,
            ) {
                Ok(_) => Step::Gate,
                Err(TransitionError::GateRefused { .. }) => {
                    runner.record_gate_refusal(&mut ticket);
                    Step::GateRefusal
                }
                Err(error) => panic!("{error}"),
            };
            let pending = ticket.events[before..].to_vec();
            let persisted = tokio::time::timeout(
                Duration::from_secs(2),
                runner.persist(&mut ticket, &trigger, &pending, step, false, None),
            )
            .await
            .expect("gate retries eventually succeed")
            .unwrap();
            let events = match persisted {
                Persisted::Applied { events, .. } if approved => events,
                Persisted::Refused(events) if !approved => events,
                _ => panic!("gate continuation must match the fresh readiness inputs"),
            };
            assert_eq!(
                ticket.status,
                if approved {
                    Status::Implementing
                } else {
                    Status::Blocked
                }
            );
            assert_eq!(ticket.consecutive_failures, 0);
            assert!(ticket.agent_activity().next().is_none());
            assert!(runner.gateway().requests().is_empty());
            assert!(!events.iter().any(|event| matches!(
                event.kind,
                EventKind::AgentAction { .. } | EventKind::FailureRecorded { .. }
            )));
            let saved = runner.repo().get(ticket.id).await.unwrap().unwrap();
            assert_eq!(events, saved.events[before..]);
        }
    }

    #[tokio::test]
    async fn changed_verification_results_publish_only_the_reapplied_decisions() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Verifying);
        ticket.attach_test_results(TestResults {
            unit: Some(SuiteResult {
                passed: true,
                summary: "passed".into(),
                output_ref: Some("openspec/changes/demo-change/evidence/unit.log".into()),
                status: unicron_core::SuiteStatus::Executed,
                evidence: vec!["tests/unit.rs".into()],
                residual_risk: None,
                browser_engine: None,
                browser_runner_evidence: None,
            }),
            integration: Some(SuiteResult {
                passed: true,
                summary: "passed".into(),
                output_ref: Some("openspec/changes/demo-change/evidence/integration.log".into()),
                status: unicron_core::SuiteStatus::Executed,
                evidence: vec!["tests/integration.rs".into()],
                residual_risk: None,
                browser_engine: None,
                browser_runner_evidence: None,
            }),
            e2e: None,
            host_e2e: None,
            residual_risk: None,
        });
        runner.repo().save(&mut ticket).await.unwrap();
        let mut fresh = ticket.clone();
        let before = ticket.events.len();
        let outcome = RoleOutcome::completed("verifier-session");
        let delegated = runner
            .apply_step_outcome(&mut ticket, ActorRole::Verifier, &outcome)
            .await;
        let pending = ticket.events[before..].to_vec();
        fresh.attach_test_results(TestResults {
            unit: Some(SuiteResult {
                passed: false,
                summary: "concurrent failure".into(),
                output_ref: Some("openspec/changes/demo-change/evidence/unit.log".into()),
                status: unicron_core::SuiteStatus::Executed,
                evidence: vec!["tests/unit.rs".into()],
                residual_risk: None,
                browser_engine: None,
                browser_runner_evidence: None,
            }),
            integration: None,
            e2e: None,
            host_e2e: None,
            residual_risk: None,
        });
        runner.repo().save(&mut fresh).await.unwrap();
        let fresh_start = fresh.events.len();
        let trigger = WorkTrigger::for_status(ticket.id, Status::Verifying);

        let result = runner
            .persist(
                &mut ticket,
                &trigger,
                &pending,
                Step::Outcome {
                    role: ActorRole::Verifier,
                    outcome: &outcome,
                    step_start_status: Status::Verifying,
                },
                delegated,
                None,
            )
            .await
            .unwrap();
        let Persisted::Applied { delegated, events } = result else {
            panic!("the fresh verification outcome must persist");
        };
        assert_eq!(ticket.status, Status::Blocked);
        assert!(!delegated);
        assert_eq!(events, ticket.events[fresh_start..]);
        assert!(!events.iter().any(|event| matches!(
            event.kind,
            EventKind::StatusChanged {
                to: Status::Done,
                ..
            }
        )));
    }

    #[tokio::test]
    async fn a_ready_ticket_passes_dor_before_opening_the_implementer_session() {
        let runner =
            test_runner_with_factory_root(Some(tempfile::tempdir().expect("tempdir").keep()));
        let mut ticket = ticket_in(Status::Ready);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Ready))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(
            saved.status,
            Status::FrontendEngineer,
            "the implementer step completed after the DoR gate moved Ready to Implementing"
        );
        assert!(
            saved
                .latest_gate_result(GateKind::DefinitionOfReady)
                .expect("DoR evaluated")
                .approved
        );
        assert_eq!(runner.gateway().requests().len(), 1);
        assert!(saved.events.iter().any(|event| matches!(
            event.kind,
            EventKind::StatusChanged {
                from: Status::Ready,
                to: Status::Implementing,
            }
        )));
    }

    #[tokio::test]
    async fn a_completed_step_advances_the_pipeline_and_delegates() {
        let runner =
            test_runner_with_factory_root(Some(tempfile::tempdir().expect("tempdir").keep()));
        let mut ticket = ticket_in(Status::Implementing);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());

        // The implementer completed: implementing -> frontend_engineer
        // (ungated), and a fresh trigger delegates to the next status role.
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::FrontendEngineer);
        let requests = runner.gateway().requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].role, ActorRole::Implementer);
        let delegated = runner
            .queue()
            .receive()
            .await
            .unwrap()
            .expect("delegated trigger");
        assert_eq!(delegated.ticket_id, ticket_id);
        assert_eq!(delegated.status, Status::FrontendEngineer);
        assert_eq!(delegated.role, Some(ActorRole::FrontendEngineer));
        assert!(runner.queue().receive().await.unwrap().is_none());
        // The status change reached the fan-out (board moves without reload).
        assert!(runner.fanout().events().iter().any(|event| matches!(
            event.kind,
            EventKind::StatusChanged {
                from: Status::Implementing,
                to: Status::FrontendEngineer,
            }
        )));
    }

    #[tokio::test]
    async fn host_tool_missing_with_approval_required_blocks_with_the_request() {
        let request = unicron_core::HostToolInstallRequest {
            tool: "zip".to_string(),
            package_manager: "apt".to_string(),
            packages: vec!["zip".to_string()],
            install_command: "sudo apt-get install -y zip".to_string(),
            requires_approval: true,
            sudo_required: true,
            reason: Some("packaging needs zip".to_string()),
        };
        let (runner, requested) = host_tool_runner(Ok(HostToolInstallOutcome::ApprovalRequired(
            request.clone(),
        )));
        let mut ticket = ticket_in(Status::Implementing);
        ticket.attach_environment_preflight(preflight_with_tool("zip", false));
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "packaging failed\nunicron-verdict: host-tool-missing: zip",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Blocked);
        assert_eq!(saved.consecutive_failures, 0);
        let blocked = saved.blocked.as_ref().expect("blocked");
        assert_eq!(blocked.case, EscalationCase::HostToolInstallation);
        assert_eq!(blocked.host_tool, Some(request.clone()));
        assert_eq!(
            blocked.host_tools,
            vec![HostToolInstallItem::planned("zip".to_string(), request)]
        );
        assert_eq!(blocked.prior_status, Status::Implementing);
        assert!(
            blocked
                .reason
                .contains("missing host tools require permission to install on the host")
        );
        assert!(
            blocked.reason.contains("`zip`")
                && blocked.reason.contains("sudo apt-get install -y zip")
        );
        assert_eq!(*requested.lock().unwrap(), vec!["zip".to_string()]);
        assert!(
            runner.queue().receive().await.unwrap().is_none(),
            "a blocked ticket delegates nothing"
        );
    }

    #[tokio::test]
    async fn host_tool_ready_keeps_status_and_republishes_the_same_status_trigger() {
        for outcome in [
            HostToolInstallOutcome::AlreadyAvailable,
            HostToolInstallOutcome::Installed,
        ] {
            let (runner, requested) = host_tool_runner(Ok(outcome));
            let mut ticket = ticket_in(Status::Implementing);
            ticket.attach_environment_preflight(preflight_with_tool("zip", false));
            let ticket_id = ticket.id;
            runner.repo().save(&mut ticket).await.unwrap();
            runner.gateway().set_transcript(vec![assistant_entry(
                "packaging failed\nunicron-verdict: host-tool-missing: zip",
            )]);
            runner
                .queue()
                .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
                .await
                .unwrap();

            runner.run_once().await.unwrap();

            let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
            assert_eq!(
                saved.status,
                Status::Implementing,
                "the ready tool does not advance the status"
            );
            assert_eq!(saved.consecutive_failures, 0);
            assert!(saved.failure_history.is_empty());
            assert!(saved.blocked.is_none());
            assert_eq!(*requested.lock().unwrap(), vec!["zip".to_string()]);
            let retried = runner
                .queue()
                .receive()
                .await
                .unwrap()
                .expect("same-status retry trigger");
            assert_eq!(retried.ticket_id, ticket_id);
            assert_eq!(retried.status, Status::Implementing);
            assert_eq!(retried.role, Some(ActorRole::Implementer));
            assert!(runner.queue().receive().await.unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn host_tool_missing_without_a_provisioner_records_a_failed_step() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Implementing);
        ticket.attach_environment_preflight(preflight_with_tool("zip", false));
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "packaging failed\nunicron-verdict: host-tool-missing: zip",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Implementing);
        assert_eq!(saved.consecutive_failures, 1);
        assert_eq!(saved.failure_history.len(), 1);
        assert!(
            saved.failure_history[0]
                .summary
                .contains("host tool `zip` is missing and no host tool provisioner is configured")
        );
        assert!(
            saved.failure_history[0]
                .evidence
                .contains(&"host-tool:zip".to_string())
        );
        assert!(runner.queue().receive().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn host_tool_missing_aggregates_all_preflight_missing_tools_into_one_block() {
        let zip_plan = host_tool_plan("zip", "sudo apt-get install -y zip");
        let tar_plan = host_tool_plan("tar", "sudo apt-get install -y tar");
        let (runner, requested) = per_tool_host_tool_runner([
            (
                "zip",
                Ok(HostToolInstallOutcome::ApprovalRequired(zip_plan.clone())),
            ),
            (
                "tar",
                Ok(HostToolInstallOutcome::ApprovalRequired(tar_plan.clone())),
            ),
        ]);
        let mut ticket = ticket_in(Status::Implementing);
        ticket.attach_environment_preflight(preflight_with_tools(&[
            ("zip", false),
            ("tar", false),
            ("rust", false),
            ("browser", false),
        ]));
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "packaging failed\nunicron-verdict: host-tool-missing: zip",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Blocked);
        assert_eq!(saved.consecutive_failures, 0);
        let blocked = saved.blocked.as_ref().expect("blocked");
        assert_eq!(blocked.case, EscalationCase::HostToolInstallation);
        assert_eq!(blocked.prior_status, Status::Implementing);
        assert_eq!(
            blocked.host_tool, None,
            "multiple tools never populate legacy host_tool"
        );
        assert_eq!(
            blocked.host_tools,
            vec![
                HostToolInstallItem::planned("zip".to_string(), zip_plan),
                HostToolInstallItem::planned("tar".to_string(), tar_plan),
            ]
        );
        assert!(
            blocked
                .reason
                .contains("missing host tools require permission to install on the host"),
            "{}",
            blocked.reason
        );
        for expected in [
            "`zip` (install: sudo apt-get install -y zip)",
            "`tar` (install: sudo apt-get install -y tar)",
        ] {
            assert!(blocked.reason.contains(expected), "{}", blocked.reason);
        }
        for expected in [
            "host-tool:zip",
            "install-command:sudo apt-get install -y zip",
            "host-tool:tar",
            "install-command:sudo apt-get install -y tar",
        ] {
            assert!(
                blocked.evidence.contains(&expected.to_string()),
                "missing evidence {expected:?}: {:?}",
                blocked.evidence
            );
        }
        assert!(
            blocked
                .evidence
                .iter()
                .any(|evidence| evidence.starts_with("session:")),
            "{:?}",
            blocked.evidence
        );
        assert_eq!(*requested.lock().unwrap(), vec!["zip", "tar"]);
        assert!(
            runner.queue().receive().await.unwrap().is_none(),
            "a blocked ticket delegates nothing"
        );
    }

    #[tokio::test]
    async fn host_tool_missing_manual_required_blocks_with_manual_guidance() {
        let guidance = "install `mytool` manually on the host PATH";
        let (runner, requested) = per_tool_host_tool_runner([(
            "mytool",
            Ok(HostToolInstallOutcome::ManualRequired {
                tool: "mytool".to_string(),
                guidance: guidance.to_string(),
            }),
        )]);
        let mut ticket = ticket_in(Status::Implementing);
        ticket.attach_environment_preflight(preflight_with_tool("mytool", false));
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "custom packaging failed\nunicron-verdict: host-tool-missing: mytool",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Blocked);
        assert_eq!(saved.consecutive_failures, 0);
        let blocked = saved.blocked.as_ref().expect("blocked");
        assert_eq!(blocked.case, EscalationCase::HostToolInstallation);
        assert_eq!(blocked.host_tool, None);
        assert_eq!(
            blocked.host_tools,
            vec![HostToolInstallItem::manual("mytool", guidance)]
        );
        let item = &blocked.host_tools[0];
        assert_eq!(item.tool, "mytool");
        assert!(item.plan.is_none());
        assert_eq!(item.manual_guidance.as_deref(), Some(guidance));
        assert!(item.is_manual());
        assert!(
            blocked.reason.contains("`mytool`")
                && blocked
                    .reason
                    .contains(&format!("manual install: {guidance}")),
            "{}",
            blocked.reason
        );
        for expected in [
            "host-tool:mytool".to_string(),
            format!("manual-install:mytool: {guidance}"),
        ] {
            assert!(
                blocked.evidence.contains(&expected),
                "missing evidence {expected:?}: {:?}",
                blocked.evidence
            );
        }
        assert!(
            blocked
                .evidence
                .iter()
                .any(|evidence| evidence.starts_with("session:")),
            "{:?}",
            blocked.evidence
        );
        assert_eq!(*requested.lock().unwrap(), vec!["mytool"]);
    }

    #[tokio::test]
    async fn host_tool_missing_lists_only_unresolved_tools_when_some_are_ready() {
        let zip_plan = host_tool_plan("zip", "sudo apt-get install -y zip");
        let guidance = "use the host package manager for unzip";
        let (runner, requested) = per_tool_host_tool_runner([
            (
                "zip",
                Ok(HostToolInstallOutcome::ApprovalRequired(zip_plan.clone())),
            ),
            ("tar", Ok(HostToolInstallOutcome::Installed)),
            (
                "unzip",
                Ok(HostToolInstallOutcome::ManualRequired {
                    tool: "unzip".to_string(),
                    guidance: guidance.to_string(),
                }),
            ),
            ("gzip", Ok(HostToolInstallOutcome::AlreadyAvailable)),
        ]);
        let mut ticket = ticket_in(Status::Implementing);
        ticket.attach_environment_preflight(preflight_with_tools(&[
            ("zip", false),
            ("tar", false),
            ("unzip", false),
            ("gzip", false),
        ]));
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "packaging failed\nunicron-verdict: host-tool-missing: zip",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Blocked);
        let blocked = saved.blocked.as_ref().expect("blocked");
        assert_eq!(
            blocked.host_tools,
            vec![
                HostToolInstallItem::planned("zip".to_string(), zip_plan),
                HostToolInstallItem::manual("unzip", guidance),
            ]
        );
        assert!(
            blocked.reason.contains("`zip`")
                && blocked.reason.contains("sudo apt-get install -y zip")
                && blocked.reason.contains("`unzip`")
                && blocked.reason.contains(guidance),
            "{}",
            blocked.reason
        );
        assert!(!blocked.reason.contains("`tar`"), "{}", blocked.reason);
        assert!(!blocked.reason.contains("`gzip`"), "{}", blocked.reason);
        assert!(!blocked.evidence.contains(&"host-tool:tar".to_string()));
        assert!(!blocked.evidence.contains(&"host-tool:gzip".to_string()));
        assert!(
            blocked
                .evidence
                .contains(&format!("manual-install:unzip: {guidance}"))
        );
        assert_eq!(
            *requested.lock().unwrap(),
            vec!["zip", "tar", "unzip", "gzip"]
        );
    }

    #[tokio::test]
    async fn host_tool_missing_all_ready_retries_same_status_without_failure() {
        let (runner, requested) = per_tool_host_tool_runner([
            ("zip", Ok(HostToolInstallOutcome::AlreadyAvailable)),
            ("tar", Ok(HostToolInstallOutcome::Installed)),
        ]);
        let mut ticket = ticket_in(Status::Implementing);
        ticket
            .attach_environment_preflight(preflight_with_tools(&[("zip", false), ("tar", false)]));
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "packaging failed\nunicron-verdict: host-tool-missing: zip",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Implementing);
        assert_eq!(saved.consecutive_failures, 0);
        assert!(saved.failure_history.is_empty());
        assert!(saved.blocked.is_none());
        assert_eq!(*requested.lock().unwrap(), vec!["zip", "tar"]);
        let audit = latest_step_audit(&saved);
        assert_eq!(audit.outcome, StepOutcome::HostTool);
        assert_eq!(audit.failure_stage, None);
        let retried = runner
            .queue()
            .receive()
            .await
            .unwrap()
            .expect("same-status retry trigger");
        assert_eq!(retried.ticket_id, ticket_id);
        assert_eq!(retried.status, Status::Implementing);
        assert_eq!(retried.role, Some(ActorRole::Implementer));
        assert!(runner.queue().receive().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn host_tool_provisioner_failed_and_error_record_failed_steps() {
        for (reply, expected_summary) in [
            (
                Ok(HostToolInstallOutcome::Failed(
                    "no supported package manager".to_string(),
                )),
                "could not install host tool `zip`: no supported package manager",
            ),
            (
                Err("host bridge unavailable".to_string()),
                "host tool install request for `zip` failed: host bridge unavailable",
            ),
        ] {
            let (runner, requested) = host_tool_runner(reply);
            let mut ticket = ticket_in(Status::Implementing);
            ticket.attach_environment_preflight(preflight_with_tools(&[
                ("zip", false),
                ("tar", false),
            ]));
            let ticket_id = ticket.id;
            runner.repo().save(&mut ticket).await.unwrap();
            runner.gateway().set_transcript(vec![assistant_entry(
                "packaging failed\nunicron-verdict: host-tool-missing: zip",
            )]);
            runner
                .queue()
                .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
                .await
                .unwrap();

            runner.run_once().await.unwrap();

            let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
            assert_eq!(saved.status, Status::Implementing);
            assert_eq!(saved.consecutive_failures, 1);
            assert!(saved.blocked.is_none());
            assert_eq!(saved.failure_history.len(), 1);
            let failure = &saved.failure_history[0];
            assert!(
                failure.summary.contains(expected_summary),
                "{}",
                failure.summary
            );
            assert!(failure.evidence.contains(&"host-tool:zip".to_string()));
            assert_eq!(*requested.lock().unwrap(), vec!["zip"]);
            let audit = latest_step_audit(&saved);
            assert_eq!(audit.outcome, StepOutcome::Failed);
            assert_eq!(audit.failure_stage, None);
            assert!(runner.queue().receive().await.unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn host_tool_missing_required_entry_without_probe_still_grounds_request() {
        let request = host_tool_plan("zip", "sudo apt-get install -y zip");
        let (runner, requested) = host_tool_runner(Ok(HostToolInstallOutcome::ApprovalRequired(
            request.clone(),
        )));
        let mut ticket = ticket_in(Status::Implementing);
        let mut preflight = unicron_core::test_support::passing_preflight();
        preflight.missing_required.push("zip".to_string());
        ticket.attach_environment_preflight(preflight);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "packaging failed\nunicron-verdict: host-tool-missing: zip",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Blocked);
        let blocked = saved.blocked.as_ref().expect("blocked");
        assert_eq!(blocked.case, EscalationCase::HostToolInstallation);
        assert_eq!(blocked.host_tool, Some(request));
        assert_eq!(*requested.lock().unwrap(), vec!["zip"]);
    }

    #[tokio::test]
    async fn gatekeeper_reload_uses_the_reviewed_verification_plan_before_ready_gate() {
        let root = std::env::current_dir()
            .expect("project directory")
            .join("target")
            .join("gatekeeper-verification-plan-tests")
            .join(Ticket::new("gatekeeper test").id.to_string());
        let change_dir = root.join("openspec/changes/add-login");
        std::fs::create_dir_all(&change_dir).expect("change directory");

        let runner = test_runner_with_factory_root(Some(root.clone()));
        let mut ticket = ticket_in(Status::Proposed);
        let mut reviewed_plan = unicron_core::test_support::passing_verification_plan(false);
        reviewed_plan.environment = "reviewed environment probe".to_string();
        std::fs::write(
            change_dir.join("verification-plan.json"),
            serde_json::to_vec(&reviewed_plan).expect("serialize reviewed plan"),
        )
        .expect("write reviewed plan");
        let mut reviewed_preflight = unicron_core::test_support::passing_preflight();
        reviewed_preflight.environment = "reviewed environment preflight".to_string();
        std::fs::write(
            change_dir.join("environment-preflight.json"),
            serde_json::to_vec(&reviewed_preflight).expect("serialize reviewed preflight"),
        )
        .expect("write reviewed preflight");

        let delegated = runner
            .apply_step_outcome(
                &mut ticket,
                ActorRole::Gatekeeper,
                &RoleOutcome::completed("gatekeeper-session"),
            )
            .await;

        assert!(
            delegated,
            "gatekeeper completion delegates to the implementer"
        );
        assert_eq!(ticket.status, Status::Ready);
        assert_eq!(ticket.verification_plan.as_ref(), Some(&reviewed_plan));
        assert_eq!(
            ticket
                .environment_preflight
                .as_ref()
                .map(|preflight| preflight.environment.as_str()),
            Some("reviewed environment preflight")
        );
        assert!(ticket.environment_preflight_error.is_none());
        machine::advance(
            &mut ticket,
            Status::Implementing,
            Actor::system(),
            &RuleBasedGateDecider,
        )
        .expect("the next step's readiness gate sees the reviewed plan and preflight");
        std::fs::remove_dir_all(root).expect("remove gatekeeper test root");
    }

    #[tokio::test]
    async fn gatekeeper_reload_clears_missing_or_malformed_verification_plans() {
        for malformed in [false, true] {
            let root = std::env::current_dir()
                .expect("project directory")
                .join("target")
                .join("gatekeeper-verification-plan-tests")
                .join(Ticket::new("gatekeeper test").id.to_string());
            let change_dir = root.join("openspec/changes/add-login");
            std::fs::create_dir_all(&change_dir).expect("change directory");
            if malformed {
                std::fs::write(change_dir.join("verification-plan.json"), "{not json")
                    .expect("write malformed plan");
            }

            let runner = test_runner_with_factory_root(Some(root.clone()));
            let mut ticket = ticket_in(Status::Proposed);
            assert!(
                ticket.verification_plan.is_some(),
                "fixture starts with a plan"
            );
            assert!(
                ticket.environment_preflight.is_some(),
                "fixture starts with a preflight"
            );

            let delegated = runner
                .apply_step_outcome(
                    &mut ticket,
                    ActorRole::Gatekeeper,
                    &RoleOutcome::completed("gatekeeper-session"),
                )
                .await;

            assert!(
                delegated,
                "gatekeeper completion delegates to the implementer"
            );
            assert_eq!(ticket.status, Status::Ready);
            assert!(ticket.verification_plan.is_none());
            assert!(
                ticket.environment_preflight.is_none(),
                "missing or malformed preflight clears the stale input"
            );
            assert!(matches!(
                machine::advance(
                    &mut ticket,
                    Status::Implementing,
                    Actor::system(),
                    &RuleBasedGateDecider
                ),
                Err(TransitionError::GateRefused {
                    gate: GateKind::DefinitionOfReady,
                    ..
                })
            ));
            let refusal = ticket
                .latest_gate_result(GateKind::DefinitionOfReady)
                .expect("readiness gate evaluated");
            assert!(!refusal.approved);
            assert!(
                refusal
                    .unmet_criteria
                    .iter()
                    .any(|criterion| criterion.contains("verification plan"))
            );
            assert!(
                refusal
                    .unmet_criteria
                    .iter()
                    .any(|criterion| criterion.contains("environment preflight"))
            );
            std::fs::remove_dir_all(root).expect("remove gatekeeper test root");
        }
    }

    #[tokio::test]
    async fn gatekeeper_reload_clears_a_malformed_preflight_while_keeping_the_reviewed_plan() {
        let root = std::env::current_dir()
            .expect("project directory")
            .join("target")
            .join("gatekeeper-verification-plan-tests")
            .join(Ticket::new("gatekeeper test").id.to_string());
        let change_dir = root.join("openspec/changes/add-login");
        std::fs::create_dir_all(&change_dir).expect("change directory");
        let reviewed_plan = unicron_core::test_support::passing_verification_plan(false);
        std::fs::write(
            change_dir.join("verification-plan.json"),
            serde_json::to_vec(&reviewed_plan).expect("serialize reviewed plan"),
        )
        .expect("write reviewed plan");
        std::fs::write(change_dir.join("environment-preflight.json"), "{not json")
            .expect("write malformed preflight");

        let runner = test_runner_with_factory_root(Some(root.clone()));
        let mut ticket = ticket_in(Status::Proposed);
        assert!(ticket.environment_preflight.is_some());

        let delegated = runner
            .apply_step_outcome(
                &mut ticket,
                ActorRole::Gatekeeper,
                &RoleOutcome::completed("gatekeeper-session"),
            )
            .await;
        assert!(delegated);
        assert_eq!(ticket.status, Status::Ready);
        assert_eq!(ticket.verification_plan.as_ref(), Some(&reviewed_plan));
        assert!(ticket.environment_preflight.is_none());
        let parse_error = ticket
            .environment_preflight_error
            .as_deref()
            .expect("malformed preflight records its parse error detail");
        assert!(
            parse_error.contains("environment-preflight.json"),
            "{parse_error}"
        );
        assert!(
            parse_error.contains("malformed") || parse_error.contains("invalid"),
            "{parse_error}"
        );
        let prompt = build_prompt(&ticket, ActorRole::Gatekeeper);
        assert!(
            prompt.contains("## Environment preflight parse error"),
            "{prompt}"
        );
        assert!(prompt.contains(parse_error), "{prompt}");

        assert!(matches!(
            machine::advance(
                &mut ticket,
                Status::Implementing,
                Actor::system(),
                &RuleBasedGateDecider
            ),
            Err(TransitionError::GateRefused {
                gate: GateKind::DefinitionOfReady,
                ..
            })
        ));
        let refusal = ticket
            .latest_gate_result(GateKind::DefinitionOfReady)
            .expect("readiness gate evaluated");
        assert!(
            refusal
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("environment preflight"))
        );
        std::fs::remove_dir_all(root).expect("remove gatekeeper test root");
    }

    #[tokio::test]
    async fn a_gate_refusal_is_recorded_and_the_ticket_waits() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::PrivacyComplianceEngineer);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::PrivacyComplianceEngineer,
            ))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        // The final-status step completed, but the DoD is unmet (no test
        // results recorded): the refusal is on the audit trail and the step
        // is recorded as failed, counted toward the threshold. The ticket
        // stays in privacy_compliance_engineer: nothing is delegated until a
        // human advances or a resume re-runs the step.
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::PrivacyComplianceEngineer);
        let refused = saved
            .latest_gate_result(GateKind::DefinitionOfDone)
            .expect("gate evaluated");
        assert!(!refused.approved);
        assert!(
            saved
                .events
                .iter()
                .any(|event| event.kind.name() == "gate_failed"),
            "the refusal is on the audit trail"
        );
        assert_eq!(saved.consecutive_failures, 1);
        assert!(runner.queue().receive().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn stale_unknown_and_roleless_triggers_invoke_no_agent() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();

        // Roleless (status without a configured role): nothing to invoke.
        runner
            .queue()
            .publish(WorkTrigger {
                role: None,
                ..WorkTrigger::for_status(ticket_id, Status::Verifying)
            })
            .await
            .unwrap();
        // Unknown ticket.
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                Ticket::new("ghost").id,
                Status::Idea,
            ))
            .await
            .unwrap();
        // Stale: the ticket is in verifying, the trigger says ready.
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Ready))
            .await
            .unwrap();

        let processed = runner.run_until_idle(8).await.unwrap();
        assert_eq!(processed, 3);
        assert!(
            runner.gateway().requests().is_empty(),
            "no session was opened"
        );
        assert!(runner.fanout().is_empty());
    }

    #[tokio::test]
    async fn a_failed_verdict_records_a_failure_toward_the_threshold() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Implementing);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "attempted the change\nunicron-verdict: failed: build broke on step 2",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_until_idle(4).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.consecutive_failures, 1);
        assert!(!saved.is_blocked(), "below the default threshold of 3");
        assert_eq!(saved.failure_history.len(), 1);
        assert!(
            saved.failure_history[0]
                .evidence
                .iter()
                .any(|link| link.starts_with("session:")),
            "the failing session is linked: {:?}",
            saved.failure_history[0].evidence
        );
        assert!(matches!(
            saved.events.last().unwrap().kind,
            EventKind::FailureRecorded { .. }
        ));
    }

    #[tokio::test]
    async fn verifier_failed_verdict_routes_back_to_implementer_with_failure_context() {
        let runner =
            test_runner_with_factory_root(Some(tempfile::tempdir().expect("tempdir").keep()));
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        let summary = "the legal clearance check still exits 0 when expires_on is missing";
        runner
            .gateway()
            .set_transcript(vec![assistant_entry(&format!(
                "verification failed\nunicron-verdict: failed: {summary}"
            ))]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());

        let after_failure = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(after_failure.status, Status::Implementing);
        assert_eq!(after_failure.consecutive_failures, 1);
        assert_eq!(after_failure.failure_history.len(), 1);
        assert!(after_failure.failure_history[0].summary.contains(summary));
        assert!(after_failure.events.iter().any(|event| matches!(
            event.kind,
            EventKind::StatusChanged {
                from: Status::Verifying,
                to: Status::Implementing,
            }
        )));
        let requests = runner.gateway().requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].role, ActorRole::Verifier);

        // The delegated implementing trigger runs the implementer, whose
        // prompt carries the verifier's failure summary as previous-attempt
        // context.
        runner.gateway().set_transcript(vec![assistant_entry(
            "repaired the clearance check\nunicron-verdict: ok",
        )]);
        assert!(runner.run_once().await.unwrap());

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::FrontendEngineer);
        let requests = runner.gateway().requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].role, ActorRole::Implementer);
        let retry_prompt = runner
            .gateway()
            .prompts()
            .into_iter()
            .find(|(_, prompt)| prompt.contains("## Previous attempt failed"))
            .expect("implementer retry prompt carries prior failure context")
            .1;
        assert!(retry_prompt.contains(summary), "{retry_prompt}");
        assert!(
            !retry_prompt.contains("## Previous verification attempt failed"),
            "{retry_prompt}"
        );
    }

    #[tokio::test]
    async fn repeated_verifier_failures_route_through_implementer_then_block() {
        let inner = InMemoryTicketRepository::new();
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        inner.save(&mut ticket).await.unwrap();
        let runner = RoleRunner::new(
            InMemoryWorkQueue::new(),
            inner,
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                factory_root: Some(tempfile::tempdir().expect("tempdir").keep()),
                failure_threshold: 2,
                proof_verifier: Some(fake_verified_proof),
                lifecycle: passing_lifecycle_option(),
                ..RunnerOptions::default()
            },
        );
        runner.gateway().set_transcript(vec![assistant_entry(
            "verification failed\nunicron-verdict: failed: clearance defect remains",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        // First failure: back to implementing for rework, failure counted.
        assert!(runner.run_once().await.unwrap());
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Implementing);
        assert_eq!(saved.consecutive_failures, 1);
        assert!(!saved.is_blocked());

        // The implementer fixes and advances; run the ungated chain up to the
        // verifier trigger, then fail verification a second time.
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("fixed it\nunicron-verdict: ok")]);
        for _ in 0..8 {
            let current = runner.repo().get(ticket_id).await.unwrap().unwrap();
            if current.status == Status::Verifying {
                break;
            }
            assert!(runner.run_once().await.unwrap());
        }
        assert_eq!(
            runner.repo().get(ticket_id).await.unwrap().unwrap().status,
            Status::Verifying
        );
        runner.gateway().set_transcript(vec![assistant_entry(
            "verification failed again\nunicron-verdict: failed: clearance defect remains",
        )]);
        assert!(runner.run_once().await.unwrap());
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Implementing);
        assert_eq!(saved.consecutive_failures, 2);

        // Third failed verification exceeds the threshold of 2: the escalation
        // blocks the ticket and no rework trigger is delegated.
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("fixed it\nunicron-verdict: ok")]);
        for _ in 0..8 {
            let current = runner.repo().get(ticket_id).await.unwrap().unwrap();
            if current.status == Status::Verifying {
                break;
            }
            assert!(runner.run_once().await.unwrap());
        }
        assert_eq!(
            runner.repo().get(ticket_id).await.unwrap().unwrap().status,
            Status::Verifying
        );
        runner.gateway().set_transcript(vec![assistant_entry(
            "verification failed a third time\nunicron-verdict: failed: clearance defect remains",
        )]);
        assert!(runner.run_once().await.unwrap());
        let blocked = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(blocked.status, Status::Blocked);
        assert_eq!(
            blocked.blocked.as_ref().map(|block| block.case),
            Some(EscalationCase::RepeatedlyFailingLoop)
        );
        assert_eq!(blocked.consecutive_failures, 3);
        assert!(
            runner.queue().receive().await.unwrap().is_none(),
            "no rework trigger is delegated once escalation blocks the ticket"
        );
    }

    #[tokio::test]
    async fn verifier_protocol_failure_stays_in_verifying_without_rework() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![
            assistant_entry("partial verification"),
            idle_entry("run failed: provider.free-limit: usage limit reached"),
        ]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        assert!(runner.run_once().await.unwrap());
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Verifying);
        assert_eq!(saved.consecutive_failures, 1);
        assert!(!saved.events.iter().any(|event| matches!(
            event.kind,
            EventKind::StatusChanged {
                from: Status::Verifying,
                to: Status::Implementing,
            }
        )));
        assert!(
            runner.queue().receive().await.unwrap().is_none(),
            "the verifier retry waits for a fresh trigger instead of delegating rework"
        );
    }

    #[tokio::test]
    async fn an_errored_run_records_the_provider_error_as_a_failure() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Implementing);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        // The provider killed the run mid-flight: chatter exists, the
        // terminal idle marker carries the error, no verdict line does.
        runner.gateway().set_transcript(vec![
            assistant_entry("partway through the change"),
            idle_entry("run failed: provider.free-limit: usage limit reached, retry after 54m"),
        ]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_until_idle(4).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.consecutive_failures, 1);
        assert!(!saved.is_blocked(), "below the default threshold of 3");
        assert_eq!(saved.failure_history.len(), 1);
        assert!(
            saved.failure_history[0]
                .summary
                .contains("provider.free-limit: usage limit reached"),
            "the provider error is surfaced on the ticket: {:?}",
            saved.failure_history[0].summary
        );
        let activity: Vec<_> = saved.agent_activity().collect();
        assert!(activity.iter().all(|event| matches!(
            event.kind,
            EventKind::AgentAction {
                outcome: ActionOutcome::Failed,
                ..
            }
        )));
    }

    #[tokio::test]
    async fn repeated_errored_runs_block_the_ticket_at_the_threshold() {
        let mut ticket = ticket_in(Status::Implementing);
        let ticket_id = ticket.id;
        let inner = InMemoryTicketRepository::new();
        inner.save(&mut ticket).await.unwrap();
        let runner = RoleRunner::new(
            InMemoryWorkQueue::new(),
            inner,
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                failure_threshold: 2,
                ..RunnerOptions::default()
            },
        );
        runner.gateway().set_transcript(vec![idle_entry(
            "run failed: provider.free-limit: usage limit reached",
        )]);
        // threshold + 1 errored triggers: two stay unescalated, the third
        // crosses the repeatedly-failing-loop threshold.
        for _ in 0..3 {
            runner
                .queue()
                .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
                .await
                .unwrap();
        }

        runner.run_until_idle(8).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.consecutive_failures, 3);
        assert_eq!(saved.status, Status::Blocked);
        assert_eq!(
            saved.blocked.as_ref().expect("escalated").case,
            EscalationCase::RepeatedlyFailingLoop
        );
        assert!(
            saved.failure_history.iter().all(|record| record
                .summary
                .contains("provider.free-limit: usage limit reached")),
            "every failure carries the provider error: {:?}",
            saved.failure_history
        );
    }

    #[tokio::test]
    async fn a_silent_run_is_a_failed_step_never_a_completion() {
        // An assistant message without a verdict line, and a transcript
        // with no assistant message at all: both are protocol violations
        // recorded as failures (D2).
        for transcript in [
            vec![assistant_entry("worked on it, looks good to me")],
            Vec::new(),
        ] {
            let runner = test_runner();
            let mut ticket = ticket_in(Status::Implementing);
            let ticket_id = ticket.id;
            runner.repo().save(&mut ticket).await.unwrap();
            runner.gateway().set_transcript(transcript);
            runner
                .queue()
                .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
                .await
                .unwrap();

            runner.run_until_idle(4).await.unwrap();

            let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
            assert_eq!(saved.consecutive_failures, 1, "{:?}", saved.status);
            assert!(!saved.is_blocked(), "below the default threshold of 3");
            assert_eq!(saved.failure_history.len(), 1);
            let activity: Vec<_> = saved.agent_activity().collect();
            assert!(activity.iter().all(|event| matches!(
                event.kind,
                EventKind::AgentAction {
                    outcome: ActionOutcome::Failed,
                    ..
                }
            )));
        }
    }

    #[tokio::test]
    async fn the_planners_completed_verdict_attaches_the_named_draft() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runner = drafting_runner(
            dir.path(),
            vec![("planner-draft".to_string(), draft_files())],
        );
        runner.gateway().set_transcript(vec![assistant_entry(
            "drafted the proposal\nunicron-verdict: ok: planner-draft",
        )]);
        let mut ticket = Ticket::new("a raw idea");
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Idea))
            .await
            .unwrap();

        runner.run_until_idle(5).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        // The draft is linked with its on-disk artifacts, and the gate
        // inputs were re-derived exactly as for a create-with-change ticket.
        let link = saved.openspec.as_ref().expect("draft linked");
        assert_eq!(link.change_id, "planner-draft");
        assert_eq!(link.proposal.as_deref(), Some("INVEST: one deliverable"));
        let atomicity = saved.atomicity.as_ref().expect("atomicity derived");
        assert!(atomicity.atomic);
        assert_eq!(
            saved.current_state_doc.as_deref(),
            Some("current state: ad hoc")
        );

        // The same completion flow advanced the ticket off idea to the next
        // lifecycle status: the proposal gate passed, ux_researcher was
        // delegated, and the chain reached ready where the unmet DoR (no
        // human approval yet) blocked the ticket for review.
        assert!(saved.events.iter().any(|event| matches!(
            event.kind,
            EventKind::StatusChanged {
                from: Status::Idea,
                to: Status::UxResearcher,
                ..
            }
        )));
        assert_eq!(saved.status, Status::Blocked);
        assert_eq!(
            saved.blocked.as_ref().expect("blocked").case,
            EscalationCase::ProposalApproval
        );
    }

    #[tokio::test]
    async fn a_draft_without_a_verdict_id_is_found_by_the_directory_diff() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runner = drafting_runner(
            dir.path(),
            vec![("unannounced-draft".to_string(), draft_files())],
        );
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("drafted it\nunicron-verdict: ok")]);
        let mut ticket = Ticket::new("a raw idea");
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Idea))
            .await
            .unwrap();

        runner.run_until_idle(5).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        let link = saved.openspec.as_ref().expect("the draft was found");
        assert_eq!(link.change_id, "unannounced-draft");
        assert_eq!(saved.status, Status::Blocked);
        assert_eq!(
            saved.blocked.as_ref().expect("blocked").case,
            EscalationCase::ProposalApproval
        );
    }

    #[tokio::test]
    async fn an_ambiguous_or_absent_draft_leaves_the_link_unset() {
        // Several new directories, or none: the fallback never guesses, and
        // the advance is refused as before this change.
        for drafts in [
            vec![
                ("draft-one".to_string(), draft_files()),
                ("draft-two".to_string(), draft_files()),
            ],
            Vec::new(),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let runner = drafting_runner(dir.path(), drafts);
            runner
                .gateway()
                .set_transcript(vec![assistant_entry("unicron-verdict: ok")]);
            let mut ticket = Ticket::new("a raw idea");
            let ticket_id = ticket.id;
            runner.repo().save(&mut ticket).await.unwrap();
            runner
                .queue()
                .publish(WorkTrigger::for_status(ticket_id, Status::Idea))
                .await
                .unwrap();

            runner.run_until_idle(4).await.unwrap();

            let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
            assert!(
                saved.openspec.is_none(),
                "no unambiguous draft must not attach: {:?}",
                saved.openspec
            );
            assert_eq!(saved.status, Status::Idea);
            assert_eq!(saved.consecutive_failures, 0, "not a step failure");
        }
    }

    #[tokio::test]
    async fn a_named_draft_that_vanished_attaches_nothing_and_the_refusal_is_recorded() {
        let dir = tempfile::tempdir().expect("tempdir");
        // The verdict names a draft the factory never received (D6).
        let runner = drafting_runner(dir.path(), Vec::new());
        runner.gateway().set_transcript(vec![assistant_entry(
            "drafted it\nunicron-verdict: ok: ghost-draft",
        )]);
        let mut ticket = Ticket::new("a raw idea");
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Idea))
            .await
            .unwrap();

        runner.run_until_idle(4).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert!(saved.openspec.is_none());
        assert_eq!(saved.status, Status::Idea);
        assert_eq!(saved.consecutive_failures, 0);
    }

    /// A ticket stamped with a project addresses that project, never the
    /// boot-time factory root (D4 of create-projects-on-volume): the
    /// planner's draft detection snapshots, diffs, and attaches against the
    /// stamped directory — the draft left there links even though the
    /// boot-time binding points elsewhere, and a decoy change pre-existing
    /// under the boot root stays invisible.
    #[tokio::test]
    async fn a_stamped_ticket_drafts_from_its_own_project_never_the_factory_root() {
        let stamped = tempfile::tempdir().expect("stamped project tempdir");
        let boot = tempfile::tempdir().expect("boot factory tempdir");
        // A believable draft pre-exists under the boot-time root: if the
        // runner ever addressed it, this is what the attach would see.
        let decoy = boot.path().join("openspec/changes/boot-decoy");
        std::fs::create_dir_all(&decoy).unwrap();
        std::fs::write(decoy.join("proposal.md"), "INVEST: decoy").unwrap();

        let runner = drafting_runner_with_factory_root(
            stamped.path(),
            Some(boot.path().to_path_buf()),
            vec![("planner-draft".to_string(), draft_files())],
        );
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("drafted it\nunicron-verdict: ok")]);
        let mut ticket = Ticket::new("a raw idea");
        ticket.project = Some(stamped.path().to_string_lossy().into_owned());
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Idea))
            .await
            .unwrap();

        runner.run_until_idle(5).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        let link = saved.openspec.as_ref().expect("the stamped draft linked");
        assert_eq!(
            link.change_id, "planner-draft",
            "the attach addressed the ticket's project, not the boot root"
        );
        assert_eq!(link.proposal.as_deref(), Some("INVEST: one deliverable"));
        assert_eq!(
            saved.status,
            Status::Blocked,
            "the attach flowed into the advance (blocked on proposal approval)"
        );
    }

    /// A stamped ticket's verifier results are read from its own project,
    /// never the boot-time factory root (D4): the stamped change directory
    /// records passing suites — the boot root carries a failing decoy that
    /// would block the ticket if it were ever read.
    #[tokio::test]
    async fn a_stamped_ticket_verifies_against_its_own_project_never_the_factory_root() {
        let stamped = tempfile::tempdir().expect("stamped project tempdir");
        let boot = tempfile::tempdir().expect("boot factory tempdir");
        let stamped_results = stamped
            .path()
            .join("openspec/changes/add-login/test-results.json");
        std::fs::create_dir_all(stamped_results.parent().unwrap()).unwrap();
        std::fs::write(&stamped_results, honest_results_pass()).unwrap();
        let boot_results = boot
            .path()
            .join("openspec/changes/add-login/test-results.json");
        std::fs::create_dir_all(boot_results.parent().unwrap()).unwrap();
        std::fs::write(&boot_results, honest_results_failure("decoy failure")).unwrap();

        let runner = drafting_runner_with_factory_root(
            stamped.path(),
            Some(boot.path().to_path_buf()),
            Vec::new(),
        );
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("suites ran\nunicron-verdict: ok")]);
        let mut ticket = ticket_in(Status::Verifying);
        ticket.project = Some(stamped.path().to_string_lossy().into_owned());
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        runner.run_until_idle(5).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        let results = saved.test_results.as_ref().expect("stamped results");
        assert_eq!(
            results.unit.as_ref().expect("unit").summary,
            "42 passed",
            "the results came from the ticket's project, not the boot root"
        );
        assert!(
            saved
                .intent_proof
                .as_ref()
                .is_some_and(|proof| proof.verified && proof.change_id == "add-login"),
            "the proof was verified for the stamped change"
        );
        assert_eq!(
            saved.status,
            Status::Done,
            "the stamped passing results clear the definition of done"
        );
    }

    #[tokio::test]
    async fn failed_verifier_proof_refuses_the_dod_and_counts_as_a_failed_step() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runner = drafting_runner_with_proof_hook(
            dir.path(),
            vec![(
                "add-login".to_string(),
                vec![("test-results.json", honest_results_pass())],
            )],
            fake_failed_proof,
        );
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("suites ran\nunicron-verdict: ok")]);
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        // The verifier's failed proof is attached before advancing the board
        // to the next lifecycle status; it does not fail this verifier step.
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::DevopsReleaseEngineer);
        let proof = saved.intent_proof.as_ref().expect("failed proof attached");
        assert!(!proof.verified);
        assert!(proof.error.as_deref().unwrap().contains("test seam"));
        assert_eq!(saved.consecutive_failures, 0);
        // Drain the delegated devops-release trigger before moving the ticket
        // manually to the final status (the fixture advances without running
        // the intermediate specialist agents).
        let delegated = runner
            .queue()
            .receive()
            .await
            .unwrap()
            .expect("delegated trigger");
        assert_eq!(delegated.status, Status::DevopsReleaseEngineer);

        // At the final non-terminal status the Definition of Done gate
        // refuses the transition into done because the attached proof is
        // invalid; that refusal fails the final status step and counts.
        let mut final_ticket = saved;
        while final_ticket.status != Status::PrivacyComplianceEngineer {
            let next = final_ticket
                .status
                .next_status()
                .expect("final status reachable");
            advance(
                &mut final_ticket,
                next,
                Actor::system(),
                &RuleBasedGateDecider,
            )
            .expect("intermediate transitions are ungated");
        }
        runner.repo().save(&mut final_ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::PrivacyComplianceEngineer,
            ))
            .await
            .unwrap();
        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::PrivacyComplianceEngineer);
        assert_eq!(saved.consecutive_failures, 1);
        let refused = saved
            .latest_gate_result(GateKind::DefinitionOfDone)
            .expect("gate refusal");
        assert!(!refused.approved);
        assert!(
            refused
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("Lean intent proof verifies"))
        );
        assert!(
            saved
                .failure_history
                .iter()
                .any(|failure| failure.summary.contains("definition-of-done gate refused"))
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn intent_proof_verification_does_not_block_the_tokio_executor() {
        let dir = tempfile::tempdir().expect("project root");
        let runner = drafting_runner_with_proof_hook(dir.path(), Vec::new(), slow_failed_proof);
        let ticket = ticket_in(Status::Verifying);
        let started = std::time::Instant::now();
        let apply = tokio::spawn(async move {
            let mut ticket = ticket;
            let outcome = RoleOutcome::completed("verifier-session");
            runner
                .apply_step_outcome(&mut ticket, ActorRole::Verifier, &outcome)
                .await;
            ticket
        });
        tokio::pin!(apply);
        let timer = tokio::time::sleep(Duration::from_millis(10));
        tokio::pin!(timer);
        tokio::select! {
            _ = &mut timer => assert!(started.elapsed() < Duration::from_millis(100)),
            _ = &mut apply => panic!("the blocking proof hook should still be running"),
        }
        let ticket = apply.await.expect("proof task completes");
        assert!(
            ticket
                .intent_proof
                .as_ref()
                .is_some_and(|proof| !proof.verified)
        );
    }

    #[tokio::test]
    async fn verifier_with_no_project_or_link_clears_a_stale_proof() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Verifying);
        ticket.project = None;
        ticket.attach_intent_proof(unicron_core::test_support::passing_intent_proof(
            "add-login",
        ));
        let outcome = RoleOutcome::completed("verifier-session");
        runner
            .apply_step_outcome(&mut ticket, ActorRole::Verifier, &outcome)
            .await;
        assert!(
            ticket.intent_proof.is_none(),
            "a stale proof cannot survive when there is no project to verify against"
        );
    }

    #[tokio::test]
    async fn non_verifier_steps_never_touch_the_intent_proof() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Implementing);
        let original = unicron_core::test_support::passing_intent_proof("add-login");
        ticket.attach_intent_proof(original.clone());
        let outcome = RoleOutcome::completed("implementer-session");
        runner
            .apply_step_outcome(&mut ticket, ActorRole::Implementer, &outcome)
            .await;
        assert_eq!(ticket.intent_proof.as_ref(), Some(&original));
    }

    #[tokio::test]
    async fn proof_verification_follows_the_ticket_project_not_the_boot_root() {
        let stamped = tempfile::tempdir().expect("stamped tempdir");
        let boot = tempfile::tempdir().expect("boot tempdir");
        std::fs::write(stamped.path().join("verify-here.marker"), "stamped").unwrap();
        let stamped_change = stamped.path().join("openspec/changes/add-login");
        std::fs::create_dir_all(&stamped_change).unwrap();
        std::fs::write(
            stamped_change.join("test-results.json"),
            honest_results_pass(),
        )
        .unwrap();
        let boot_change = boot.path().join("openspec/changes/add-login");
        std::fs::create_dir_all(&boot_change).unwrap();
        std::fs::write(
            boot_change.join("test-results.json"),
            honest_results_pass_with("decoy"),
        )
        .unwrap();
        let runner = RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                factory_root: Some(boot.path().to_path_buf()),
                proof_verifier: Some(marker_verified_proof),
                lifecycle: passing_lifecycle_option(),
                ..RunnerOptions::default()
            },
        );
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("suites ran\nunicron-verdict: ok")]);
        let mut ticket = ticket_in(Status::Verifying);
        ticket.project = Some(stamped.path().to_string_lossy().into_owned());
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        runner.run_until_idle(5).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert!(
            saved
                .intent_proof
                .as_ref()
                .is_some_and(|proof| proof.verified),
            "the marker exists only in the stamped project root"
        );
        assert_eq!(saved.status, Status::Done);
    }

    /// An unstamped ticket without a boot-time factory root has no project
    /// to address: the draft attach attaches nothing even when the verdict
    /// names a change — the pre-change in-memory semantics (D4).
    #[tokio::test]
    async fn an_unstamped_ticket_without_a_factory_root_attaches_nothing() {
        let runner = test_runner();
        runner.gateway().set_transcript(vec![assistant_entry(
            "drafted it\nunicron-verdict: ok: named-draft",
        )]);
        let mut ticket = Ticket::new("a raw idea");
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Idea))
            .await
            .unwrap();

        runner.run_until_idle(4).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert!(saved.openspec.is_none(), "nothing to attach from");
        assert_eq!(saved.status, Status::Idea);
        assert_eq!(saved.consecutive_failures, 0, "not a step failure");
    }

    /// The session a step opens runs in the ticket's project directory: a
    /// stamped ticket's session opens in its own project even though the
    /// boot-time factory root points elsewhere (D4).
    #[tokio::test]
    async fn a_stamped_step_opens_its_session_in_the_tickets_project() {
        let stamped = tempfile::tempdir().expect("stamped project tempdir");
        let boot = tempfile::tempdir().expect("boot factory tempdir");
        let runner = test_runner_with_factory_root(Some(boot.path().to_path_buf()));
        let mut ticket = ticket_in(Status::Implementing);
        ticket.project = Some(stamped.path().to_string_lossy().into_owned());
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let requests = runner.gateway().requests();
        assert_eq!(requests.len(), 1);
        let stamped_path = stamped.path().to_string_lossy().into_owned();
        assert_eq!(
            requests[0].directory.as_deref(),
            Some(stamped_path.as_str()),
            "the session opens in the ticket's project, not the boot root"
        );
    }

    /// An unstamped ticket keeps the pre-change behavior: its session falls
    /// back to the boot-time factory root when one was bound, and opens
    /// with no directory at all when none was (the gateway then applies its
    /// own fallback).
    #[tokio::test]
    async fn an_unstamped_step_falls_back_to_the_factory_root_or_none() {
        // Boot-time root bound: the session runs there.
        let boot = tempfile::tempdir().expect("boot factory tempdir");
        let runner = test_runner_with_factory_root(Some(boot.path().to_path_buf()));
        let mut ticket = ticket_in(Status::Implementing);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();
        runner.run_once().await.unwrap();
        let boot_path = boot.path().to_string_lossy().into_owned();
        assert_eq!(
            runner.gateway().requests()[0].directory.as_deref(),
            Some(boot_path.as_str()),
            "the unstamped ticket addresses the boot-time root"
        );

        // No boot-time root: no directory at all — the gateway's own
        // fallback decides.
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Implementing);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();
        runner.run_once().await.unwrap();
        assert_eq!(
            runner.gateway().requests()[0].directory,
            None,
            "no root, no directory on the request"
        );
    }

    #[tokio::test]
    async fn a_non_planner_ok_detail_never_attaches_a_change() {
        let dir = tempfile::tempdir().expect("tempdir");
        // The gateway creates a draft during the step, but the role is the
        // verifier: its `ok: <id>` detail is ignored.
        let runner = drafting_runner(
            dir.path(),
            vec![("verifier-draft".to_string(), draft_files())],
        );
        runner.gateway().set_transcript(vec![assistant_entry(
            "verified\nunicron-verdict: ok: verifier-draft",
        )]);
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        let link = saved.openspec.as_ref().expect("the fixture link stays");
        assert_eq!(link.change_id, "add-login", "no attach from a verifier");
        assert_eq!(saved.status, Status::DevopsReleaseEngineer);
    }

    #[tokio::test]
    async fn the_verifiers_recorded_results_reach_the_done_gate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runner = drafting_runner(
            dir.path(),
            vec![(
                "add-login".to_string(),
                vec![("test-results.json", honest_results_pass())],
            )],
        );
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("suites ran\nunicron-verdict: ok")]);
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        // The verifier plus the full remaining lifecycle chain (devops,
        // SRE, support, privacy compliance) reach done: the verifier's
        // attached results and proof feed the final Definition of Done gate.
        runner.run_until_idle(5).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        let results = saved.test_results.as_ref().expect("results attached");
        assert!(results.unit.as_ref().expect("unit").passed);
        assert!(results.integration.as_ref().expect("integration").passed);
        let proof = saved.intent_proof.as_ref().expect("proof attached");
        assert!(proof.verified);
        assert_eq!(proof.change_id, "add-login");
        assert_eq!(saved.status, Status::Done);
        assert!(saved.events.iter().any(|event| matches!(
            event.kind,
            EventKind::StatusChanged {
                from: Status::Verifying,
                to: Status::DevopsReleaseEngineer,
                ..
            }
        )));
        assert!(saved.events.iter().any(|event| matches!(
            event.kind,
            EventKind::StatusChanged {
                from: Status::PrivacyComplianceEngineer,
                to: Status::Done,
                ..
            }
        )));
    }

    #[tokio::test]
    async fn a_retry_with_missing_or_malformed_results_clears_previous_results() {
        for malformed in [false, true] {
            let dir = tempfile::tempdir().expect("tempdir");
            let change = dir.path().join("openspec/changes/add-login");
            std::fs::create_dir_all(&change).unwrap();
            let results = change.join("test-results.json");
            std::fs::write(&results, honest_results_pass_with("passed")).unwrap();
            let runner = drafting_runner(dir.path(), Vec::new());
            // A protocol failure (no verdict line) keeps the verifier in
            // `verifying` for the retry that must reload or clear results.
            runner.gateway().set_transcript(vec![assistant_entry(
                "incomplete verification without a verdict",
            )]);
            let mut ticket = ticket_in(Status::Verifying);
            let ticket_id = ticket.id;
            runner.repo().save(&mut ticket).await.unwrap();
            runner
                .queue()
                .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
                .await
                .unwrap();
            runner.run_once().await.unwrap();
            let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
            assert!(saved.test_results.is_some());
            assert_eq!(saved.status, Status::Verifying);

            if malformed {
                std::fs::write(&results, "{not json").unwrap();
            } else {
                std::fs::remove_file(&results).unwrap();
            }
            runner
                .gateway()
                .set_transcript(vec![assistant_entry("unicron-verdict: ok")]);
            runner
                .queue()
                .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
                .await
                .unwrap();
            runner.run_once().await.unwrap();

            let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
            assert!(saved.test_results.is_none(), "malformed: {malformed}");
            assert_eq!(
                saved.status,
                Status::DevopsReleaseEngineer,
                "the ok verifier step handed off to the next board status"
            );
        }
    }

    #[tokio::test]
    async fn a_planners_completion_never_attaches_test_results() {
        let dir = tempfile::tempdir().expect("tempdir");
        // The draft carries a results file, but the planner's step must not
        // set the DoD gate's inputs — they come from the verifier.
        let runner = drafting_runner(
            dir.path(),
            vec![(
                "planner-draft".to_string(),
                vec![
                    ("proposal.md", "INVEST: one deliverable"),
                    ("test-results.json", honest_results_unit_only("forged")),
                ],
            )],
        );
        runner.gateway().set_transcript(vec![assistant_entry(
            "drafted the proposal\nunicron-verdict: ok: planner-draft",
        )]);
        let mut ticket = Ticket::new("a raw idea");
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Idea))
            .await
            .unwrap();

        runner.run_until_idle(4).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert!(saved.openspec.is_some(), "the draft itself links");
        assert!(saved.test_results.is_none(), "no results from a planner");
    }

    #[tokio::test]
    async fn a_refused_done_gate_after_a_verifier_ok_fails_the_step() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::PrivacyComplianceEngineer);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        // No results file or attached DoD inputs: the final-status ok cannot
        // clear the DoD gate. The escalation blocks past the threshold (more
        // than 3 consecutive failures), so one round past the limit proves
        // the counting.
        for _ in 0..(DEFAULT_FAILURE_THRESHOLD + 1) {
            runner
                .queue()
                .publish(WorkTrigger::for_status(
                    ticket_id,
                    Status::PrivacyComplianceEngineer,
                ))
                .await
                .unwrap();
            runner.run_once().await.unwrap();
            ticket = runner.repo().get(ticket_id).await.unwrap().unwrap();
        }

        // The refusal is a failed final-status step every time: visible in
        // the failure history with the gate's unmet criteria, counted by the
        // threshold, and blocking for a human past the limit.
        assert_eq!(ticket.consecutive_failures, DEFAULT_FAILURE_THRESHOLD + 1);
        assert_eq!(ticket.status, Status::Blocked);
        assert_eq!(
            ticket.blocked.as_ref().expect("blocked").case,
            EscalationCase::RepeatedlyFailingLoop
        );
        assert!(
            ticket
                .failure_history
                .iter()
                .any(|f| f.summary.contains("definition-of-done gate refused"))
        );
        // The unmet criteria ride as evidence — the blocked card names what
        // the gate found missing.
        let blocked = ticket.blocked.as_ref().expect("blocked");
        assert!(
            blocked
                .evidence
                .iter()
                .any(|item| item.contains("unit test results are recorded"))
        );
        assert!(
            blocked
                .evidence
                .iter()
                .any(|item| item.contains("integration test results are recorded"))
        );
    }

    #[tokio::test]
    async fn gateway_failures_become_failed_steps() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .gateway()
            .fail_open(GatewayError::Backend("opencode is down".to_string()));
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        runner.run_until_idle(4).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.consecutive_failures, 1);
        assert_eq!(saved.failure_history.len(), 1);
        assert!(
            saved.failure_history[0]
                .summary
                .contains("opencode is down")
        );
        assert!(
            saved.failure_history[0].evidence.is_empty(),
            "no session to link"
        );
        // The invocation is auditable as failed.
        let activity: Vec<_> = saved.agent_activity().collect();
        assert!(activity.iter().all(|event| matches!(
            event.kind,
            EventKind::AgentAction {
                outcome: ActionOutcome::Failed,
                ..
            }
        )));
    }

    #[tokio::test]
    async fn failing_results_recorded_on_the_ticket_escalate_to_blocked() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Verifying);
        ticket.attach_test_results(TestResults {
            unit: Some(SuiteResult {
                passed: true,
                summary: "12 passed".into(),
                output_ref: Some("openspec/changes/demo-change/evidence/unit.log".into()),
                status: unicron_core::SuiteStatus::Executed,
                evidence: vec!["tests/unit.rs".into()],
                residual_risk: None,
                browser_engine: None,
                browser_runner_evidence: None,
            }),
            integration: Some(SuiteResult {
                passed: false,
                summary: "2 failed".into(),
                output_ref: Some("openspec/changes/demo-change/evidence/integration.log".into()),
                status: unicron_core::SuiteStatus::Executed,
                evidence: vec!["tests/integration.rs".into()],
                residual_risk: None,
                browser_engine: None,
                browser_runner_evidence: None,
            }),
            e2e: None,
            host_e2e: None,
            residual_risk: None,
        });
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        runner.run_until_idle(4).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Blocked);
        assert_eq!(
            saved.blocked.as_ref().expect("blocked").case,
            EscalationCase::FailingTests
        );
        assert_eq!(saved.consecutive_failures, 0, "not a step failure");
        assert!(
            runner.queue().receive().await.unwrap().is_none(),
            "blocked tickets delegate nothing"
        );
    }

    #[tokio::test]
    async fn the_run_loop_stops_on_shutdown() {
        let runner = test_runner();
        let (shutdown, receiver) = watch::channel(false);
        let handle = tokio::spawn(async move { runner.run_loop(receiver).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        shutdown.send(true).expect("send shutdown");
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("loop stopped")
            .expect("no panic");
    }

    /// A ticket repository that simulates a concurrent writer: while armed,
    /// the next save is preceded by a human blocking the ticket from the
    /// board (a concurrent save that bumps the stored version), so the
    /// caller's save hits a conflict (design D2).
    struct ContendingRepo {
        inner: InMemoryTicketRepository,
        armed: Mutex<bool>,
    }

    impl ContendingRepo {
        fn new() -> Self {
            Self {
                inner: InMemoryTicketRepository::new(),
                armed: Mutex::new(false),
            }
        }

        fn arm_mid_step_block(&self) {
            *self.armed.lock().expect("contending repo poisoned") = true;
        }
    }

    impl TicketRepository for ContendingRepo {
        async fn save(&self, ticket: &mut Ticket) -> Result<(), StorageError> {
            let armed = {
                let mut flag = self.armed.lock().expect("contending repo poisoned");
                std::mem::take(&mut *flag)
            };
            if armed {
                // The human's block is a separate writer with its own view
                // of the aggregate; it lands before the runner's save.
                let mut human_view = self.inner.get(ticket.id).await?.expect("the ticket exists");
                escalate(
                    &mut human_view,
                    Escalation::new(EscalationCase::FailingTests, "human blocked the ticket")
                        .with_evidence(vec!["board".to_string()]),
                    Actor::human("carol"),
                )
                .expect("the human block applies");
                self.inner.save(&mut human_view).await?;
            }
            self.inner.save(ticket).await
        }

        async fn get(&self, id: TicketId) -> Result<Option<Ticket>, StorageError> {
            self.inner.get(id).await
        }

        async fn list(&self) -> Result<Vec<Ticket>, StorageError> {
            self.inner.list().await
        }
    }

    /// A human blocking the ticket while the step runs must survive the
    /// step's save (design D2): the save conflicts, the step's decisions
    /// re-apply only as audit events, and the block stands.
    #[tokio::test]
    async fn a_mid_step_block_survives_the_step() {
        let repo = ContendingRepo::new();
        let runner: RoleRunner<
            InMemoryWorkQueue,
            StubSessionGateway,
            ContendingRepo,
            CollectorFanout,
        > = RoleRunner::new(
            InMemoryWorkQueue::new(),
            repo,
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions::default(),
        );
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        // The human blocks while the (stub) step runs.
        runner.repo().arm_mid_step_block();
        runner.run_until_idle(4).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Blocked, "the human block survives");
        assert!(saved.blocked.is_some());
        assert_eq!(
            saved.consecutive_failures, 0,
            "a moved-on ticket is not failed due to stale persistence"
        );
        // The step is auditable on the moved ticket (visible, not
        // destructive — design D2), but nothing delegated or advanced. The
        // step was a verifier completion at a non-final status, so no DoD
        // refusal fails it: its audit batch is the succeeded run and the
        // structured bestpractices audit record, appended as audit only so
        // the failure count stays the human's.
        let activity: Vec<_> = saved.agent_activity().collect();
        assert_eq!(activity.len(), 1, "the step's audit events are recorded");
        let published = runner.fanout().events();
        assert_eq!(published.len(), 2);
        assert!(matches!(published[0].kind, EventKind::AgentAction { .. }));
        assert!(matches!(
            published[1].kind,
            EventKind::BestPracticesAudit { .. }
        ));
        assert_eq!(
            published.last().expect("events published"),
            saved.events.last().expect("audit was saved")
        );
        assert!(
            runner.queue().receive().await.unwrap().is_none(),
            "a blocked ticket delegates nothing"
        );
    }

    /// Retry exhaustion keeps the failure write in flight with backoff,
    /// without re-running the agent, and shutdown can cancel it.
    #[tokio::test]
    async fn permanent_contention_backs_off_and_shutdown_cancels_failure_persistence() {
        struct AlwaysConflictingRepo {
            inner: InMemoryTicketRepository,
            saves: Mutex<u32>,
        }

        impl TicketRepository for AlwaysConflictingRepo {
            async fn save(&self, _ticket: &mut Ticket) -> Result<(), StorageError> {
                *self.saves.lock().expect("contending repo poisoned") += 1;
                Err(StorageError::Conflict("always stale".to_string()))
            }

            async fn get(&self, id: TicketId) -> Result<Option<Ticket>, StorageError> {
                self.inner.get(id).await
            }

            async fn list(&self) -> Result<Vec<Ticket>, StorageError> {
                self.inner.list().await
            }
        }

        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        let seed_repo = InMemoryTicketRepository::new();
        seed_repo.save(&mut ticket).await.unwrap();

        let runner: RoleRunner<
            InMemoryWorkQueue,
            StubSessionGateway,
            AlwaysConflictingRepo,
            CollectorFanout,
        > = RoleRunner::new(
            InMemoryWorkQueue::new(),
            AlwaysConflictingRepo {
                inner: seed_repo,
                saves: Mutex::new(0),
            },
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions::default(),
        );
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        let (shutdown, receiver) = watch::channel(false);
        let signal = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            shutdown.send(true).expect("send shutdown");
        });
        tokio::time::timeout(Duration::from_secs(2), runner.run_loop(receiver))
            .await
            .expect("shutdown cancels the in-flight failure persistence");
        signal.await.unwrap();
        assert_eq!(
            runner.gateway().requests().len(),
            1,
            "the step ran exactly once; only its persistence retried"
        );
        assert!(runner.fanout().events().is_empty());
        assert_eq!(
            *runner
                .repo()
                .saves
                .lock()
                .expect("contending repo poisoned"),
            STEP_REAPPLIES + 2,
            "after the bounded step retries, failure persistence backs off"
        );
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(
            saved.consecutive_failures, 0,
            "failed failure-persistence must not claim a durable failure"
        );
    }

    #[tokio::test]
    async fn exhausted_step_contention_is_persisted_as_a_failure() {
        struct ConflictsThenSavesRepo {
            inner: InMemoryTicketRepository,
            remaining_conflicts: Mutex<u32>,
        }

        impl TicketRepository for ConflictsThenSavesRepo {
            async fn save(&self, ticket: &mut Ticket) -> Result<(), StorageError> {
                let conflict = {
                    let mut remaining = self
                        .remaining_conflicts
                        .lock()
                        .expect("contending repo poisoned");
                    if *remaining == 0 {
                        false
                    } else {
                        *remaining -= 1;
                        true
                    }
                };
                if conflict {
                    Err(StorageError::Conflict("transient contention".to_string()))
                } else {
                    self.inner.save(ticket).await
                }
            }

            async fn get(&self, id: TicketId) -> Result<Option<Ticket>, StorageError> {
                self.inner.get(id).await
            }

            async fn list(&self) -> Result<Vec<Ticket>, StorageError> {
                self.inner.list().await
            }
        }

        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        let inner = InMemoryTicketRepository::new();
        inner.save(&mut ticket).await.unwrap();
        let runner: RoleRunner<
            InMemoryWorkQueue,
            StubSessionGateway,
            ConflictsThenSavesRepo,
            CollectorFanout,
        > = RoleRunner::new(
            InMemoryWorkQueue::new(),
            ConflictsThenSavesRepo {
                inner,
                remaining_conflicts: Mutex::new(STEP_REAPPLIES + 1),
            },
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                failure_threshold: 1,
                poll_interval: Duration::from_millis(10),
                ..RunnerOptions::default()
            },
        );
        for _ in 0..2 {
            *runner
                .repo()
                .remaining_conflicts
                .lock()
                .expect("contending repo poisoned") = 2 * (STEP_REAPPLIES + 1);
            runner
                .queue()
                .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
                .await
                .unwrap();
            runner.run_until_idle(4).await.unwrap();
        }

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.consecutive_failures, 2);
        assert_eq!(saved.status, Status::Blocked);
        assert_eq!(
            saved
                .blocked
                .as_ref()
                .expect("failure-loop escalation")
                .case,
            EscalationCase::RepeatedlyFailingLoop
        );
        assert!(saved.events.iter().any(|event| matches!(
            event.kind,
            EventKind::FailureRecorded {
                consecutive_failures: 1,
                ..
            }
        )));
        assert!(
            runner
                .fanout()
                .events()
                .iter()
                .any(|event| matches!(event.kind, EventKind::FailureRecorded { .. })),
            "durable contention failure is published"
        );
        assert_eq!(
            runner.gateway().requests().len(),
            2,
            "contention does not rerun the agent"
        );
    }

    #[tokio::test]
    async fn contention_exhaustion_on_a_moved_ticket_preserves_only_the_observed_audit() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Implementing);
        runner.repo().save(&mut ticket).await.unwrap();
        let mut fresh = ticket.clone();
        let before = ticket.events.len();
        let outcome = RoleOutcome::completed("implementer-session");
        runner
            .apply_step_outcome(&mut ticket, ActorRole::Implementer, &outcome)
            .await;
        let pending = ticket.events[before..].to_vec();
        escalate(
            &mut fresh,
            Escalation::new(EscalationCase::FailingTests, "human blocked the ticket"),
            Actor::human("carol"),
        )
        .unwrap();
        runner.repo().save(&mut fresh).await.unwrap();
        let fresh_start = fresh.events.len();
        let trigger = WorkTrigger::for_status(ticket.id, Status::Implementing);

        let result = runner
            .persist_contention_failure(
                &mut ticket,
                &trigger,
                Step::Outcome {
                    role: ActorRole::Implementer,
                    outcome: &outcome,
                    step_start_status: Status::Implementing,
                },
                &pending,
                "last retry lost to the human block".into(),
            )
            .await
            .unwrap();
        let Persisted::Applied { delegated, events } = result else {
            panic!("the observed audit should be saved");
        };
        assert!(!delegated);
        assert_eq!(ticket.status, Status::Blocked);
        assert_eq!(ticket.blocked, fresh.blocked);
        assert_eq!(ticket.consecutive_failures, 0);
        assert_eq!(events, ticket.events[fresh_start..]);
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0].kind,
            EventKind::AgentAction {
                outcome: ActionOutcome::Succeeded,
                ..
            }
        ));
    }

    #[test]
    fn verdicts_parse_from_the_last_assistant_message() {
        let transcript = vec![
            assistant_entry("thinking out loud"),
            assistant_entry("all good\nunicron-verdict: ok"),
        ];
        assert_eq!(
            parse_verdict(&transcript),
            Verdict::Completed { change_id: None }
        );

        let transcript = vec![assistant_entry(
            "worked on it\nunicron-verdict: failed: tests crashed on login",
        )];
        assert_eq!(
            parse_verdict(&transcript),
            Verdict::Failed {
                summary: "tests crashed on login".to_string()
            }
        );

        let transcript = vec![assistant_entry(
            "ran suites\nunicron-verdict: failing-tests: integration fails on /login",
        )];
        assert_eq!(
            parse_verdict(&transcript),
            Verdict::FailingTests {
                summary: "integration fails on /login".to_string()
            }
        );

        let transcript = vec![assistant_entry(
            "reviewed\nunicron-verdict: contradictory-requirements: conflicts with drop-legacy-auth",
        )];
        assert_eq!(
            parse_verdict(&transcript),
            Verdict::ContradictoryRequirements {
                reason: "conflicts with drop-legacy-auth".to_string()
            }
        );

        // No assistant message at all, or no verdict line: failed (D2) —
        // a finished-but-silent run is a protocol violation.
        assert_eq!(
            parse_verdict(&[TranscriptEntry {
                speaker: "user".into(),
                content: "do the thing".into(),
                at: unicron_core::time::now(),
                model: None,
                previous_model: None,
                tools: Vec::new(),
            }]),
            Verdict::Failed {
                summary: "the transcript has no assistant message".to_string()
            }
        );
        assert_eq!(
            parse_verdict(&[]),
            Verdict::Failed {
                summary: "the transcript has no assistant message".to_string()
            }
        );
        assert_eq!(
            parse_verdict(&[assistant_entry("worked on it, all green")]),
            Verdict::Failed {
                summary: "the final assistant message has no verdict line".to_string()
            }
        );

        // The LAST verdict line wins; an unrecognized marker is a failure.
        let transcript = vec![assistant_entry(
            "unicron-verdict: ok\nunicron-verdict: failed: late report",
        )];
        assert_eq!(
            parse_verdict(&transcript),
            Verdict::Failed {
                summary: "late report".to_string()
            }
        );
        let transcript = vec![assistant_entry(
            "unicron-verdict: banana\nunicron-verdict: ok",
        )];
        assert_eq!(
            parse_verdict(&transcript),
            Verdict::Completed { change_id: None }
        );
        assert_eq!(
            parse_verdict(&[assistant_entry("unicron-verdict: banana")]),
            Verdict::Failed {
                summary: "the verdict line was not recognized".to_string()
            }
        );

        // A recognized verdict line wrapped in one matching pair of inline-code
        // backticks is normalized before parsing; unmatched or mismatched
        // backticks still fail.
        assert_eq!(
            parse_verdict(&[assistant_entry(
                "implemented and verified\n`unicron-verdict: ok`"
            )]),
            Verdict::Completed { change_id: None }
        );
        assert_eq!(
            parse_verdict(&[assistant_entry(
                "implemented and verified\n`unicron-verdict: failed: tests broke`"
            )]),
            Verdict::Failed {
                summary: "tests broke".to_string()
            }
        );
        assert_eq!(
            parse_verdict(&[assistant_entry("`unicron-verdict: ok")]),
            Verdict::Failed {
                summary: "the final assistant message has no verdict line".to_string()
            }
        );
        assert_eq!(
            parse_verdict(&[assistant_entry("``unicron-verdict: ok``")]),
            Verdict::Failed {
                summary: "the final assistant message has no verdict line".to_string()
            }
        );
    }

    #[test]
    fn verdict_origin_distinguishes_explicit_agent_failures_from_runtime_protocol_failures() {
        let explicit = vec![assistant_entry(
            "reviewed\nunicron-verdict: failed: review refusal",
        )];
        let (verdict, explicit_origin) = parse_verdict_with_origin(&explicit);
        assert_eq!(
            verdict,
            Verdict::Failed {
                summary: "review refusal".to_string()
            }
        );
        assert!(explicit_origin);

        for transcript in [
            vec![assistant_entry("reviewed, all green")],
            vec![assistant_entry("unicron-verdict: banana")],
            vec![assistant_entry("unicron-verdict: ok")],
            vec![idle_entry("run failed: provider down")],
            vec![
                assistant_entry("reviewed\nunicron-verdict: failed: not explicit"),
                idle_entry("run interrupted"),
            ],
            Vec::new(),
        ] {
            let (_, explicit_origin) = parse_verdict_with_origin(&transcript);
            assert!(
                !explicit_origin,
                "unexpected explicit origin: {transcript:?}"
            );
        }
    }

    #[test]
    fn the_terminal_idle_marker_decides_before_the_verdict_line() {
        // An errored run is a failed step whatever the assistant said (D1):
        // the error payload rides the idle marker.
        let transcript = vec![
            assistant_entry("all good\nunicron-verdict: ok"),
            idle_entry("run failed: provider.free-limit: usage limit reached"),
        ];
        assert_eq!(
            parse_verdict(&transcript),
            Verdict::Failed {
                summary: "run errored: provider.free-limit: usage limit reached".to_string()
            }
        );
        // An interrupted run is equally not a completion.
        let transcript = vec![
            assistant_entry("unicron-verdict: ok"),
            idle_entry("run interrupted"),
        ];
        assert_eq!(
            parse_verdict(&transcript),
            Verdict::Failed {
                summary: "run errored: the run was interrupted".to_string()
            }
        );
        // A clean run defers to the verdict line.
        let transcript = vec![
            assistant_entry("unicron-verdict: ok: planner-draft"),
            idle_entry("run succeeded"),
        ];
        assert_eq!(
            parse_verdict(&transcript),
            Verdict::Completed {
                change_id: Some("planner-draft".to_string())
            }
        );
        // No idle marker at all (older builds, scripted stubs): the verdict
        // line alone decides.
        assert_eq!(
            parse_verdict(&[assistant_entry("unicron-verdict: ok")]),
            Verdict::Completed { change_id: None }
        );
    }

    #[test]
    fn the_planners_ok_detail_carries_the_change_id() {
        // Present, absent, and an unusable detail (falls back to no id, so
        // the runner's directory diff decides).
        assert_eq!(
            parse_verdict(&[assistant_entry("unicron-verdict: ok: board-dark-mode")]),
            Verdict::Completed {
                change_id: Some("board-dark-mode".to_string())
            }
        );
        assert_eq!(
            parse_verdict(&[assistant_entry("unicron-verdict: ok")]),
            Verdict::Completed { change_id: None }
        );
        assert_eq!(
            parse_verdict(&[assistant_entry("unicron-verdict: ok: ../escape")]),
            Verdict::Completed { change_id: None }
        );
    }

    #[test]
    fn removed_not_needed_verdict_is_an_unrecognized_failure() {
        for line in [
            "no security surface changed\nunicron-verdict: not-needed: no security surface changed",
            "`unicron-verdict: not-needed: docs already cover this`",
            "unicron-verdict: NOT-NEEDED: skipped by uppercase key",
            "unicron-verdict: not-needed",
        ] {
            assert_eq!(
                parse_verdict(&[assistant_entry(line)]),
                Verdict::Failed {
                    summary: "the verdict line was not recognized".to_string()
                },
                "{line}"
            );
        }
        assert_eq!(
            parse_verdict(&[assistant_entry("unicron-verdict: ok")]),
            Verdict::Completed { change_id: None }
        );
    }

    #[test]
    fn needfulness_answers_parse_with_reason_backticks_and_fallback() {
        assert_eq!(
            parse_needfulness(&[assistant_entry("unicron-needfulness: needed")]),
            Ok(NeedfulnessDecision::Needed)
        );
        assert_eq!(
            parse_needfulness(&[assistant_entry("`unicron-needfulness: needed`")]),
            Ok(NeedfulnessDecision::Needed)
        );
        assert_eq!(
            parse_needfulness(&[assistant_entry(
                "some reasoning\nunicron-needfulness: needed"
            )]),
            Ok(NeedfulnessDecision::Needed)
        );
        assert_eq!(
            parse_needfulness(&[assistant_entry(
                "unicron-needfulness: not-needed: no security surface changed"
            )]),
            Ok(NeedfulnessDecision::NotNeeded {
                reason: "no security surface changed".to_string()
            })
        );
        assert_eq!(
            parse_needfulness(&[assistant_entry(
                "`unicron-needfulness: not-needed: docs already cover this`"
            )]),
            Ok(NeedfulnessDecision::NotNeeded {
                reason: "docs already cover this".to_string()
            })
        );
        assert_eq!(
            parse_needfulness(&[assistant_entry(
                "unicron-needfulness: NOT-NEEDED: skipped by uppercase key"
            )]),
            Ok(NeedfulnessDecision::NotNeeded {
                reason: "skipped by uppercase key".to_string()
            })
        );
        assert_eq!(
            parse_needfulness(&[assistant_entry("unicron-needfulness: not-needed")]),
            Ok(NeedfulnessDecision::NotNeeded {
                reason: "agent reported the ticket is not needed for its role".to_string()
            })
        );
        // Malformed marker lines fail rather than being ignored; an earlier
        // good line does not hide a later malformed one.
        for bad in [
            "unicron-needfulness: maybe",
            "unicron-needfulness: needed: with detail",
            "unicron-needfulness: needed extra",
            "unicron-needfulness: not-needed extra",
            "unicron-needfulness:",
        ] {
            assert!(parse_needfulness(&[assistant_entry(bad)]).is_err(), "{bad}");
        }
        assert!(
            parse_needfulness(&[assistant_entry(
                "unicron-needfulness: needed\nunicron-needfulness: banana"
            )])
            .is_err()
        );
        assert!(
            parse_needfulness(&[assistant_entry("no marker here")])
                .unwrap_err()
                .contains("no unicron-needfulness line")
        );
        assert!(
            parse_needfulness(&[])
                .unwrap_err()
                .contains("no assistant message")
        );
        assert!(
            parse_needfulness(&[
                assistant_entry("unicron-needfulness: needed"),
                idle_entry("run failed: provider down")
            ])
            .unwrap_err()
            .contains("run errored: provider down")
        );
    }

    #[test]
    fn host_tool_missing_verdicts_parse_and_prompts_carry_host_bridge_guidance() {
        assert_eq!(
            parse_verdict(&[assistant_entry(
                "zipping failed\nunicron-verdict: host-tool-missing: zip"
            )]),
            Verdict::HostToolMissing {
                tool: "zip".to_string()
            }
        );
        assert_eq!(
            parse_verdict(&[assistant_entry(
                "`unicron-verdict: host-tool-missing: java`"
            )]),
            Verdict::HostToolMissing {
                tool: "java".to_string()
            }
        );
        assert_eq!(
            parse_verdict(&[assistant_entry(
                "unicron-verdict: HOST-TOOL-MISSING: unzip extra detail"
            )]),
            Verdict::HostToolMissing {
                tool: "unzip".to_string()
            }
        );
        // Path-like tokens parse here; the runner rejects them with the
        // executable-name validation rule instead of escalating.
        for token in ["../zip", "tools/zip", "zip/tool"] {
            assert_eq!(
                parse_verdict(&[assistant_entry(&format!(
                    "unicron-verdict: host-tool-missing: {token}"
                ))]),
                Verdict::HostToolMissing {
                    tool: token.to_string()
                },
                "{token}"
            );
        }
        for bad in [
            "unicron-verdict: host-tool-missing",
            "unicron-verdict: host-tool-missing:   ",
        ] {
            assert_eq!(
                parse_verdict(&[assistant_entry(bad)]),
                Verdict::Failed {
                    summary: "the verdict line was not recognized".to_string()
                },
                "{bad}"
            );
        }

        let ticket = ticket_in(Status::Verifying);
        let prompt = build_prompt(&ticket, ActorRole::Verifier);
        assert!(
            prompt.contains("`unicron-verdict: host-tool-missing: <tool>`"),
            "verdict protocol names the host-tool-missing line: {prompt}"
        );
        assert!(
            prompt.contains("`unicron host-exec <tool> [args...]`"),
            "operating rules name the host-exec bridge: {prompt}"
        );
        assert!(
            prompt.contains("`UNICRON_HOST_TOOL_MISSING: <tool>`"),
            "operating rules name the host missing marker: {prompt}"
        );
        assert!(
            !prompt.contains("after a missing utility, fall back once"),
            "old fallback guidance is gone: {prompt}"
        );
        assert!(
            !prompt.contains("Do not probe speculatively for environment tools"),
            "old speculative-probe rule is gone: {prompt}"
        );
    }

    #[test]
    fn prompts_carry_ticket_context_and_the_protocol_without_a_fixed_baseline() {
        let mut ticket = ticket_in(Status::Verifying);
        ticket
            .openspec
            .as_mut()
            .expect("fixture links a change")
            .supplemental_docs = vec!["notes: cookies only".into()];
        let prompt = build_prompt(&ticket, ActorRole::Verifier);
        assert!(
            prompt.starts_with("## Verdict protocol"),
            "the stable role-invariant prefix leads the task prompt: {prompt}"
        );
        assert!(
            prompt.contains("## Operating rules"),
            "the operating rules belong to the stable leading prefix: {prompt}"
        );
        let rules = prompt.find("## Operating rules").expect("rules block");
        let intro = prompt
            .find("You are acting as the verifier")
            .expect("ticket intro");
        assert!(rules < intro, "the static prefix precedes ticket context");
        assert!(
            !prompt.contains("## Best practices pieces selected for this task"),
            "{prompt}"
        );
        assert!(prompt.contains("## Proposal"), "{prompt}");
        assert!(prompt.contains("notes: cookies only"), "{prompt}");
        assert!(prompt.contains("## Supplemental documentation"), "{prompt}");
        assert!(
            prompt.contains("## Current-state documentation"),
            "{prompt}"
        );
        assert!(prompt.contains("Run the test suites"), "{prompt}");

        // The planner's verdict line carries the drafted change id.
        let prompt = build_prompt(&ticket, ActorRole::Planner);
        assert!(
            prompt.contains(&format!("{VERDICT_PREFIX} ok: <change-id>")),
            "{prompt}"
        );
        // Every other role keeps the bare `ok`.
        let prompt = build_prompt(&ticket, ActorRole::Gatekeeper);
        assert!(
            !prompt.contains("ok: <change-id>"),
            "only the planner names the change id: {prompt}"
        );

        // The gatekeeper at `proposed` leaves the human-approval gate to
        // the system: a passing review ends with `ok` even though approval
        // is pending (found live: the reviewer enforced the approval gate
        // itself and reported `failed`, which the escalation engine counts
        // as a failed review step).
        let proposed = ticket_in(Status::Proposed);
        let prompt = build_prompt(&proposed, ActorRole::Gatekeeper);
        assert!(prompt.contains("not yours to enforce"), "{prompt}");
    }

    #[test]
    fn verifier_prompt_distinguishes_inapplicable_and_unrunnable_suites() {
        for browser_facing in [false, true] {
            let mut ticket = ticket_in(Status::Verifying);
            ticket.dashboard_facing = browser_facing;
            ticket.verification_plan = Some(unicron_core::test_support::passing_verification_plan(
                browser_facing,
            ));
            let prompt = build_prompt(&ticket, ActorRole::Verifier);
            assert!(
                prompt.contains("Every required suite declares an explicit `\"status\"`"),
                "{prompt}"
            );
            assert!(
                prompt.contains("`executed` only when the suite"),
                "{prompt}"
            );
            assert!(
                prompt.contains("`inapplicable` only for a non-browser required suite"),
                "{prompt}"
            );
            assert!(
                prompt.contains("`manual` and `not_run` never satisfy Done"),
                "{prompt}"
            );
            assert!(
                prompt.contains("residual_risk"),
                "residual risk is named for inapplicable suites: {prompt}"
            );
            assert!(prompt.contains("Run every applicable suite"), "{prompt}");
            assert!(
                prompt.contains("when an applicable suite cannot run"),
                "{prompt}"
            );
            assert!(prompt.contains("record `not_run`"), "{prompt}");
            assert!(prompt.contains("never use `/tmp`"), "{prompt}");
            assert!(
                prompt.contains("repository-relative `evidence`"),
                "{prompt}"
            );
            assert!(prompt.contains("failing-tests: <summary>"), "{prompt}");
            assert!(
                prompt.contains("openspec/changes/add-login/test-results.json"),
                "{prompt}"
            );
            assert!(
                prompt.contains("openspec/changes/add-login/intent-proof.json"),
                "{prompt}"
            );
            assert!(
                prompt.contains("openspec/changes/add-login/proofs/IntentProofs.lean"),
                "{prompt}"
            );
            assert!(prompt.contains("exact project-relative paths"), "{prompt}");
            assert!(
                prompt.contains("(UnicronGenerated.claim_<safe>).id = \"<id>\""),
                "{prompt}"
            );
            assert!(prompt.contains("built_code"), "{prompt}");
            assert!(prompt.contains("test_code"), "{prompt}");
            assert!(prompt.contains("by decide"), "{prompt}");
            assert!(prompt.contains("sorry"), "{prompt}");
            assert!(prompt.contains("propext"), "{prompt}");
            assert!(prompt.contains("Classical.choice"), "{prompt}");
            assert_eq!(
                prompt.contains("(this ticket is browser-facing)"),
                browser_facing
            );
            assert_eq!(
                prompt.contains("browser verification must be an executed browser E2E pass"),
                browser_facing
            );
        }
    }

    #[test]
    fn verifier_prompt_includes_recorded_browser_decision_and_exemption() {
        use unicron_core::BrowserVerificationStatus;

        let mut waived = ticket_in(Status::Verifying);
        waived.dashboard_facing = true;
        waived.verification_plan =
            Some(unicron_core::test_support::passing_verification_plan(true));
        waived.record_browser_verification(
            "alice",
            BrowserVerification {
                status: BrowserVerificationStatus::Waived,
                actor: "alice".to_string(),
                recorded_at: chrono::Utc::now(),
                summary: "browser runtime unavailable during verification".to_string(),
                evidence_path: None,
                waiver_reason: Some(
                    "Playwright browsers unavailable in the execution environment".to_string(),
                ),
            },
        );
        let prompt = build_prompt(&waived, ActorRole::Verifier);
        assert!(
            prompt.contains("## Recorded human browser verification"),
            "{prompt}"
        );
        assert!(prompt.contains("- status: waived"), "{prompt}");
        assert!(
            prompt.contains("Playwright browsers unavailable"),
            "{prompt}"
        );
        assert!(
            prompt.contains("valid for the Definition of Done gate: yes"),
            "{prompt}"
        );
        assert!(
            prompt.contains(
                "do NOT report `unicron-verdict: failed` solely because browser E2E could not run"
            ),
            "{prompt}"
        );
        assert!(
            prompt.contains("satisfies browser verification for this browser-facing ticket"),
            "{prompt}"
        );
        let needfulness = build_needfulness_prompt(&waived, ActorRole::Verifier);
        assert!(
            needfulness.contains("## Recorded human browser verification"),
            "{needfulness}"
        );
        assert!(needfulness.contains("- status: waived"), "{needfulness}");

        let mut signed = ticket_in(Status::Verifying);
        signed.dashboard_facing = true;
        signed.verification_plan =
            Some(unicron_core::test_support::passing_verification_plan(true));
        signed.record_browser_verification(
            "alice",
            BrowserVerification {
                status: BrowserVerificationStatus::ManualSmokePassed,
                actor: "alice".to_string(),
                recorded_at: chrono::Utc::now(),
                summary: "clicked through the checkout flow".to_string(),
                evidence_path: Some(
                    "openspec/changes/add-login/evidence/manual-smoke.md".to_string(),
                ),
                waiver_reason: None,
            },
        );
        let prompt = build_prompt(&signed, ActorRole::Verifier);
        assert!(prompt.contains("- status: manual_smoke_passed"), "{prompt}");
        assert!(
            prompt.contains("- evidence_path: openspec/changes/add-login/evidence/manual-smoke.md"),
            "{prompt}"
        );
        assert!(
            prompt.contains(
                "A valid recorded human browser verification decision satisfies the browser-verification gate"
            ),
            "{prompt}"
        );

        // Without a valid human decision, an unavailable applicable browser
        // E2E suite still requires recording `not_run` and reporting failed.
        let mut unwaived = ticket_in(Status::Verifying);
        unwaived.dashboard_facing = true;
        unwaived.verification_plan =
            Some(unicron_core::test_support::passing_verification_plan(true));
        let prompt = build_prompt(&unwaived, ActorRole::Verifier);
        assert!(
            !prompt.contains("## Recorded human browser verification"),
            "{prompt}"
        );
        assert!(
            prompt.contains("when an applicable suite cannot run"),
            "{prompt}"
        );
        assert!(
            prompt.contains("report `unicron-verdict: failed: <summary>` naming the blocker"),
            "{prompt}"
        );
        assert!(
            prompt.contains("has no valid recorded human browser sign-off or waiver"),
            "{prompt}"
        );
        assert!(
            !prompt.contains("do NOT report `unicron-verdict: failed` solely because browser E2E"),
            "{prompt}"
        );
    }

    #[test]
    fn verifier_prompt_guides_intent_proof_manifest_and_lean_shape() {
        let ticket = ticket_in(Status::Verifying);
        let prompt = build_prompt(&ticket, ActorRole::Verifier);
        assert!(prompt.contains("bare Lean identifier"), "{prompt}");
        assert!(prompt.contains("claim_demo_outcome"), "{prompt}");
        assert!(
            prompt.contains("never `UnicronProofs.claim_demo_outcome`"),
            "{prompt}"
        );
        assert!(prompt.contains("set_option maxRecDepth 100000"), "{prompt}");
        assert!(
            prompt.contains(
                "after the imports and before `namespace UnicronProofs`, set \
                 `set_option maxRecDepth 100000`"
            ),
            "{prompt}"
        );
        assert!(
            prompt.contains("can exceed Lean's default recursion depth"),
            "{prompt}"
        );
        assert!(prompt.contains("matching the manifest field"), "{prompt}");
        assert!(
            prompt.contains("Multiple claims may share one `outcome_id`"),
            "{prompt}"
        );
        assert!(
            prompt.contains("claim `id`, `theorem`, and normalized safe claim id remain unique"),
            "{prompt}"
        );

        for role in [
            ActorRole::Planner,
            ActorRole::Implementer,
            ActorRole::Gatekeeper,
        ] {
            let other = build_prompt(&ticket, role);
            assert!(!other.contains("bare Lean identifier"), "{role}: {other}");
            assert!(
                !other.contains("set_option maxRecDepth 100000"),
                "{role}: {other}"
            );
        }
    }

    #[test]
    fn verifier_prompt_states_lean_verification_is_project_agnostic() {
        let ticket = ticket_in(Status::Verifying);
        let prompt = build_prompt(&ticket, ActorRole::Verifier);
        assert!(
            prompt.contains("Lean verification is project-agnostic"),
            "{prompt}"
        );
        assert!(
            prompt.contains("dedicated verifier service supplies Lean"),
            "{prompt}"
        );
        assert!(
            prompt.contains("regardless of its language or toolchain"),
            "{prompt}"
        );
        assert!(prompt.contains("not project dependencies"), "{prompt}");
        assert!(
            prompt.contains(
                "Do not search the project or host toolchain for `lean`, `lake`, \
                 `Unicron.Intent`, or `UnicronGenerated`"
            ),
            "{prompt}"
        );
        assert!(
            prompt.contains("do not try to run Lean yourself"),
            "{prompt}"
        );
        assert!(
            prompt.contains("Unicron runs Lean after your step"),
            "{prompt}"
        );

        for role in [
            ActorRole::Planner,
            ActorRole::Implementer,
            ActorRole::Gatekeeper,
        ] {
            let other = build_prompt(&ticket, role);
            assert!(
                !other.contains("Lean verification is project-agnostic"),
                "{role}: {other}"
            );
            assert!(
                !other.contains("Do not search the project or host toolchain"),
                "{role}: {other}"
            );
        }
    }

    #[test]
    fn verifier_retry_prompt_carries_the_previous_failure() {
        let mut ticket = ticket_in(Status::Verifying);
        unicron_core::record_failure(
            &mut ticket,
            "the definition-of-done gate refused the advance: the Lean intent proof verifies \
             (proof module `openspec/changes/add-login/proofs/IntentProofs.lean` is missing \
             or unreadable)",
            Vec::new(),
            Actor::agent(ActorRole::Verifier, "verifier-session"),
        )
        .expect("failure records on a verifying ticket");

        let prompt = build_prompt(&ticket, ActorRole::Verifier);
        assert!(
            prompt.contains("## Previous verification attempt failed"),
            "{prompt}"
        );
        assert!(
            prompt.contains("proof module `openspec/changes/add-login/proofs/IntentProofs.lean`"),
            "{prompt}"
        );

        // Other roles receive the generic failed-attempt section, not the
        // verifier-specific heading (harden-factory-run-quality D4).
        let implementer = build_prompt(&ticket, ActorRole::Implementer);
        assert!(
            !implementer.contains("## Previous verification attempt failed"),
            "{implementer}"
        );
        assert!(
            implementer.contains("## Previous attempt failed"),
            "{implementer}"
        );
        assert!(
            implementer
                .contains("proof module `openspec/changes/add-login/proofs/IntentProofs.lean`"),
            "{implementer}"
        );
        let gatekeeper = build_prompt(&ticket, ActorRole::Gatekeeper);
        assert!(
            gatekeeper.contains("## Previous attempt failed"),
            "{gatekeeper}"
        );
        assert!(
            gatekeeper
                .contains("proof module `openspec/changes/add-login/proofs/IntentProofs.lean`"),
            "{gatekeeper}"
        );
    }

    #[test]
    fn step_asks_cover_the_pipeline() {
        for change_id in [None, Some("some-change")] {
            for status in Status::ALL {
                if let Some(role) = status.default_role() {
                    let ask = step_ask(status, role, change_id);
                    assert!(!ask.is_empty());
                }
            }
        }
    }

    /// The idea planner's prompt carries the creator's intake as a Details
    /// and context section and names the linked change as the write target
    /// (design D4).
    #[test]
    fn the_planner_prompt_carries_the_intake_and_names_the_write_target() {
        let mut ticket = Ticket::new("Ship login");
        ticket.openspec = Some(OpenSpecLink {
            change_id: "add-login".into(),
            proposal: None,
            supplemental_docs: Vec::new(),
        });
        ticket.intake = Intake::from_parts(
            Some("Add cookie-based login".to_string()),
            vec![
                "sessions expire after 30 days".to_string(),
                "no plaintext passwords".to_string(),
            ],
            vec!["the user stays logged in across restarts".to_string()],
        );

        let prompt = build_prompt(&ticket, ActorRole::Planner);

        assert!(prompt.contains("## Details and context"), "{prompt}");
        assert!(
            prompt.contains("- Goal: Add cookie-based login"),
            "{prompt}"
        );
        assert!(
            prompt.contains(
                "- Constraints:\n  - sessions expire after 30 days\n  - no plaintext passwords"
            ),
            "{prompt}"
        );
        assert!(
            prompt.contains("- Acceptance criteria:\n  - the user stays logged in across restarts"),
            "{prompt}"
        );
        // The details come before the linked change block.
        let details = prompt
            .find("## Details and context")
            .expect("details section");
        let change = prompt
            .find("OpenSpec change: add-login")
            .expect("change line");
        assert!(details < change);
        // The ask names the concrete write target.
        assert!(
            prompt.contains("openspec/changes/add-login/proposal.md"),
            "{prompt}"
        );
        assert!(prompt.contains("tasks.md"), "{prompt}");
        assert!(prompt.contains("design.md"), "{prompt}");
        assert!(prompt.contains("Draft the OpenSpec proposal"), "{prompt}");
    }

    /// A ticket without intake (or with an intake that carries no content)
    /// emits no Details and context section at all.
    #[test]
    fn a_prompt_without_intake_content_has_no_details_and_context_section() {
        let ticket = ticket_in(Status::Verifying);
        let prompt = build_prompt(&ticket, ActorRole::Verifier);
        assert!(!prompt.contains("Details and context"), "{prompt}");

        // An intake object that is present but empty is no content either.
        let mut ticket = Ticket::new("Ship login");
        ticket.intake = Some(unicron_core::Intake {
            goal: None,
            constraints: Vec::new(),
            acceptance: Vec::new(),
            source_excerpt: None,
        });
        let prompt = build_prompt(&ticket, ActorRole::Planner);
        assert!(!prompt.contains("Details and context"), "{prompt}");
    }

    /// Without a linked change the idea ask stays path-independent: the
    /// fallback wording, no write target.
    #[test]
    fn an_idea_without_a_linked_change_asks_for_the_proposal_without_a_path() {
        let mut ticket = Ticket::new("Ship login");
        ticket.intake =
            Intake::from_parts(None, vec!["must ship this quarter".to_string()], Vec::new());

        let prompt = build_prompt(&ticket, ActorRole::Planner);

        // The intake still reaches the planner, goal-less.
        assert!(prompt.contains("## Details and context"), "{prompt}");
        assert!(
            prompt.contains("- Constraints:\n  - must ship this quarter"),
            "{prompt}"
        );
        assert!(!prompt.contains("- Goal:"), "{prompt}");
        assert!(
            prompt.contains(
                "Draft the OpenSpec proposal for this idea in INVEST format and break it down \
                 atomically so the Definition of Ready can be met."
            ),
            "{prompt}"
        );
        let ask = step_ask(ticket.status, ActorRole::Planner, None);
        assert!(!ask.contains("openspec/changes/"), "{ask}");
    }

    #[test]
    fn task_prompt_injects_only_project_memory_guardrails_before_the_ticket_context() {
        let ticket = ticket_in(Status::Verifying);
        let library = section_library();
        let child = library
            .resolve_pieces(
                &["vol-01-code".to_string()],
                &["vol-01-code#1-1-clarity".to_string()],
            )
            .into_iter()
            .next()
            .expect("selected piece");
        let prompt = build_prompt_with_sections(&ticket, ActorRole::Verifier, &[child]);

        assert!(
            prompt.starts_with("## Verdict protocol"),
            "the stable role-invariant prefix leads the task prompt: {prompt}"
        );
        assert!(
            prompt.contains(
                "These guardrails come from this role's deterministic project memory bundle."
            ),
            "{prompt}"
        );
        let protocol = prompt.find("## Verdict protocol").expect("protocol block");
        let rules = prompt.find("## Operating rules").expect("rules block");
        let guardrails = prompt
            .find("## Project memory guardrails")
            .expect("guardrails block");
        let preflight = prompt
            .find("## Canonical environment preflight")
            .expect("preflight block");
        let ticket_intro = prompt
            .find("You are acting as the verifier")
            .expect("ticket intro");
        let step = prompt.find("## Your step").expect("step ask");
        assert!(
            protocol < rules && rules < guardrails && guardrails < preflight,
            "static protocol/rules precede guardrails and preflight"
        );
        assert!(
            preflight < ticket_intro && ticket_intro < step,
            "preflight precedes ticket context and step ask"
        );
        assert!(
            prompt.contains("<!-- piece vol-01-code#1-1-clarity | vol-01-code -->"),
            "{prompt}"
        );
        assert!(prompt.contains("Child body."), "{prompt}");
        assert!(
            !prompt.contains("Chapter body."),
            "unselected parent text must not be loaded: {prompt}"
        );
        assert!(
            prompt.contains("## Best practices compliance report"),
            "{prompt}"
        );
        assert!(
            prompt.contains("at most 8 decisive guardrails"),
            "the prompt bounds the report instead of requesting one line per piece: {prompt}"
        );
        assert!(
            prompt.contains(
                "`unicron-practice: <piece-id> applied — <concrete evidence from this work>`"
            ),
            "{prompt}"
        );
        assert!(
            prompt.contains("`unicron-practice: <piece-id> waived — <reason>`"),
            "{prompt}"
        );
        assert!(
            prompt.contains("kept ids: vol-01-code#1-1-clarity"),
            "compliance report block names the kept piece ids: {prompt}"
        );
        assert!(
            prompt.contains("Do not write one line per kept piece"),
            "{prompt}"
        );
        assert!(!prompt.contains("n/a —"), "{prompt}");
        assert!(!prompt.contains("## Needfulness evaluation"), "{prompt}");
        assert!(!prompt.contains("unicron-verdict: not-needed"), "{prompt}");
    }

    #[test]
    fn task_prompt_preserves_guardrail_body_whitespace_verbatim() {
        let library = SidecarLibrary::from_documents([(
            "src/example.md".to_string(),
            "    code example\n\n  more text".to_string(),
        )]);
        let section = &library.sections()[0];
        let prompt = build_prompt_with_sections(
            &ticket_in(Status::Verifying),
            ActorRole::Verifier,
            &[section],
        );
        assert!(
            prompt.contains("\n    code example\n\n  more text\n"),
            "{prompt}"
        );
    }

    #[test]
    fn task_prompt_always_carries_full_ticket_context_without_duplicates() {
        let mut ticket = ticket_in(Status::Verifying);
        ticket.intake = Intake::from_parts(
            Some("Prove the timer actually fires".to_string()),
            vec!["no wall-clock sleeps".to_string()],
            vec!["test suite passes".to_string()],
        );
        ticket
            .openspec
            .as_mut()
            .expect("fixture links a change")
            .supplemental_docs = vec!["notes: cookies only".into()];
        let library = section_library();
        let child = library
            .resolve_pieces(
                &["vol-01-code".to_string()],
                &["vol-01-code#1-1-clarity".to_string()],
            )
            .into_iter()
            .next()
            .expect("selected piece");

        let prompt = build_prompt_with_sections(&ticket, ActorRole::Verifier, &[child]);
        assert!(
            prompt.contains("You are acting as the verifier for ticket"),
            "{prompt}"
        );
        assert!(
            !prompt.contains("reuse the ticket context already in this session above"),
            "{prompt}"
        );
        assert!(prompt.contains("## Project memory guardrails"), "{prompt}");
        assert!(prompt.contains("Child body."), "{prompt}");
        assert!(prompt.contains("## Your step"), "{prompt}");
        assert!(
            prompt.contains("End your final message with a machine-readable verdict line"),
            "{prompt}"
        );
        assert!(
            prompt.contains("Write the verdict on its own final plain line"),
            "{prompt}"
        );
        assert!(prompt.contains("## Operating rules"), "{prompt}");
        assert!(
            prompt.contains("Lean verification is project-agnostic"),
            "{prompt}"
        );
        for present in [
            "## Details and context",
            "Prove the timer actually fires",
            "## Proposal",
            "notes: cookies only",
            "## Supplemental documentation",
            "## Current-state documentation",
            "current state: auth is ad hoc",
        ] {
            assert!(
                prompt.contains(present),
                "task prompt keeps {present:?}: {prompt}"
            );
        }
    }

    #[test]
    fn ticket_details_include_each_distinct_artifact_once() {
        let mut ticket = ticket_in(Status::Verifying);
        let current = ticket
            .current_state_doc
            .clone()
            .expect("fixture writes current-state doc");
        ticket
            .openspec
            .as_mut()
            .expect("fixture links a change")
            .supplemental_docs = vec![
            format!("  {current}  "),
            "notes: cookies only".into(),
            "  notes: cookies only  ".into(),
        ];

        let full = build_prompt(&ticket, ActorRole::Verifier);
        assert_eq!(
            full.matches("auth is ad hoc").count(),
            1,
            "current-state doc duplicated in supplemental docs appears once: {full}"
        );
        assert_eq!(
            full.matches("notes: cookies only").count(),
            1,
            "exact duplicate supplemental docs collapse: {full}"
        );
        assert!(
            !full.contains("## Current-state documentation"),
            "the duplicate current-state section is not repeated: {full}"
        );
    }

    #[test]
    fn task_prompts_include_operating_rules_and_version_directions() {
        let ticket = ticket_in(Status::Verifying);
        for role in ActorRole::ALL {
            if matches!(role, ActorRole::Human | ActorRole::System) {
                continue;
            }
            let prompt = build_prompt(&ticket, role);
            assert!(prompt.contains("## Operating rules"), "{role}: {prompt}");
            for rule in [
                "Honor exact versions pinned in the proposal or design",
                "researching latest versions",
                "choose one sensible default",
                "enumerating alternatives",
                "Do not re-derive facts already present in the ticket context or environment preflight",
                "Run host toolchain and Unix utilities on the host through the host bridge",
                "PATH shims executing on the host",
                "`unicron host-exec <tool> [args...]`",
                "do not install tools in the container",
                "`UNICRON_HOST_TOOL_MISSING: <tool>`",
                "end with `unicron-verdict: host-tool-missing: <tool>`",
                "instead of falling back or reporting a generic failure",
                "Never request installation for a language name",
                "wasm32-unknown-unknown",
                "preflight-available tool",
                "Avoid redundant reading",
                "rely on the ticket context, change artifacts, and guardrails already in this prompt",
                "do not re-read guardrails already in the prompt",
                "do not open OpenSpec workflow-guide skills or CLI help unless required",
                "prefer `openspec instructions` when CLI guidance is needed",
                "bound long file or shell output",
                "Do not dump large multi-file output into the transcript",
                "When a specific guardrail piece beyond the compact role bundle is needed",
                "consult the project lookup library path named in the prompt only with bounded reads on demand",
                "never read the whole lookup library into the conversation",
                "Avoid duplicate work",
                "do not re-run the same build or test suite within a role",
                "unless inputs changed",
                "Use CodeGraph for symbol lookup in non-trivial indexed codebases",
                "read known paths directly for tiny or new workspaces",
                "when CodeGraph output omits the source",
                "Prefer `cmp`/`sha256sum`/`tee`/`diff`-style byte checks over shell-capture tricks",
                "Batch related shell, build, and test actions into fewer tool calls instead of one command per turn",
                "Never leave harnesses, scripts, or evidence only in `/tmp` or paths outside the repository",
                "keep repeatable tests and evidence inside the repository",
                "save logs under the change's `evidence/` directory",
            ] {
                assert!(
                    prompt.contains(rule),
                    "{role} missing rule {rule:?}: {prompt}"
                );
            }
            if role == ActorRole::Planner {
                for planner_rule in [
                    "record exact pinned versions of direct dependencies",
                    "build/test plugins",
                    "named toolchain commands in `design.md`",
                    "project-provided exact version-resolution rule when no pin is chosen",
                ] {
                    assert!(
                        prompt.contains(planner_rule),
                        "planner prompt missing {planner_rule:?}: {prompt}"
                    );
                }
            } else {
                assert!(
                    prompt.contains(&format!(
                        "As the {role}, use the pinned versions from the design or proposal"
                    )),
                    "{role} prompt directs using pinned versions: {prompt}"
                );
                assert!(
                    prompt.contains(
                        "do not re-research latest versions unless a pin is missing or incompatible"
                    ),
                    "{role} prompt directs not re-researching latest unless missing/incompatible: {prompt}"
                );
            }
        }
    }

    #[test]
    fn every_status_role_task_prompt_drops_needfulness_and_not_needed_verdict() {
        for status in Status::ALL {
            let Some(role) = status.default_role() else {
                continue;
            };
            let mut ticket = unicron_core::test_support::fully_loaded_ticket();
            unicron_core::test_support::walk_to(&mut ticket, status);
            let prompt = build_prompt(&ticket, role);
            assert!(
                prompt.starts_with("## Verdict protocol"),
                "{status}/{role}: static prefix leads: {prompt}"
            );
            assert!(
                !prompt.contains("## Needfulness evaluation"),
                "{status}/{role}: task prompt must not ask needfulness again: {prompt}"
            );
            assert!(
                !prompt.contains("unicron-verdict: not-needed"),
                "{status}/{role}: task verdict protocol drops not-needed: {prompt}"
            );
            assert!(
                prompt.contains("## Operating rules"),
                "{status}/{role}: operating rules present: {prompt}"
            );
            assert!(
                prompt.contains("`unicron-verdict: failed: <summary>`"),
                "{status}/{role}: existing verdict lines remain: {prompt}"
            );
            assert!(
                prompt.contains("## Your step"),
                "{status}/{role}: step ask present: {prompt}"
            );
        }
    }

    #[test]
    fn needfulness_prompt_carries_ticket_context_step_ask_and_protocol() {
        for status in Status::ALL {
            let Some(role) = status.default_role() else {
                continue;
            };
            let mut ticket = unicron_core::test_support::fully_loaded_ticket();
            unicron_core::test_support::walk_to(&mut ticket, status);
            let prompt = build_needfulness_prompt(&ticket, role);
            assert!(
                prompt.contains(&format!("You are acting as the {role} for ticket ")),
                "{status}/{role}: {prompt}"
            );
            assert!(prompt.contains(&ticket.title), "{status}/{role}: {prompt}");
            assert!(
                prompt.contains(&ticket.status.to_string()),
                "{status}/{role}: {prompt}"
            );
            assert!(
                prompt.contains("## Needfulness determination"),
                "{status}/{role}: {prompt}"
            );
            assert!(
                prompt.contains(
                    "Needed means working the role's goal to conclusion adds valuable outcomes"
                ),
                "{status}/{role}: missing definition of needed: {prompt}"
            );
            assert!(
                prompt.contains("time and tokens"),
                "{status}/{role}: missing value-vs-cost framing: {prompt}"
            );
            assert!(
                prompt.contains("Do not perform the role work, call tools, or modify files"),
                "{status}/{role}: missing no-work rule: {prompt}"
            );
            assert!(
                prompt.contains("unicron-needfulness: needed"),
                "{status}/{role}: missing needed line: {prompt}"
            );
            assert!(
                prompt.contains("unicron-needfulness: not-needed: <reason>"),
                "{status}/{role}: missing not-needed line: {prompt}"
            );
            assert!(
                prompt.contains("Answer ONLY"),
                "{status}/{role}: missing only-marker instruction: {prompt}"
            );
            assert!(
                prompt.contains("## Details and context")
                    || prompt.contains("OpenSpec change:")
                    || prompt.contains("## Proposal"),
                "{status}/{role}: missing ticket context: {prompt}"
            );
            assert!(
                !prompt.contains("## Verdict protocol"),
                "{status}/{role}: needfulness prompt is not the task prompt: {prompt}"
            );
        }
    }

    struct TurnScriptedGateway {
        inner: StubSessionGateway,
    }

    impl TurnScriptedGateway {
        fn new(task_reply: Option<&str>) -> Self {
            let inner = StubSessionGateway::new();
            inner.set_transcript(match task_reply {
                Some(reply) => vec![assistant_entry(reply), idle_entry("run succeeded")],
                None => Vec::new(),
            });
            Self { inner }
        }

        fn prompts(&self) -> Vec<(String, String)> {
            self.inner.prompts()
        }

        fn tool_free_prompts(&self) -> Vec<String> {
            self.inner.tool_free_prompts()
        }
    }

    impl SessionGateway for TurnScriptedGateway {
        async fn open(&self, request: SessionRequest) -> Result<SessionHandle, GatewayError> {
            self.inner.open(request).await
        }

        async fn send_prompt_without_tools(
            &self,
            session_id: &str,
            prompt: String,
        ) -> Result<(), GatewayError> {
            self.inner
                .send_prompt_without_tools(session_id, prompt)
                .await
        }

        async fn send_prompt(&self, session_id: &str, prompt: String) -> Result<(), GatewayError> {
            self.inner.send_prompt(session_id, prompt).await
        }

        async fn switch_model(&self, session_id: &str, model: &str) -> Result<(), GatewayError> {
            self.inner.switch_model(session_id, model).await
        }

        async fn transcript(&self, session_id: &str) -> Result<Vec<TranscriptEntry>, GatewayError> {
            self.inner.transcript(session_id).await
        }

        async fn close(&self, session_id: &str) -> Result<(), GatewayError> {
            self.inner.close(session_id).await
        }
    }

    type TurnScriptedRunner = RoleRunner<
        InMemoryWorkQueue,
        TurnScriptedGateway,
        InMemoryTicketRepository,
        CollectorFanout,
    >;

    fn turn_scripted_runner(
        library: SidecarLibrary,
        bundles: Arc<BundleManifest>,
        task_reply: Option<&str>,
    ) -> TurnScriptedRunner {
        let root = tempfile::tempdir().expect("tempdir").keep();
        turn_scripted_runner_with_config_root(library, bundles, task_reply, config(), Some(root))
    }

    fn turn_scripted_runner_with_config_root(
        library: SidecarLibrary,
        bundles: Arc<BundleManifest>,
        task_reply: Option<&str>,
        config: unicron_config::Config,
        factory_root: Option<PathBuf>,
    ) -> TurnScriptedRunner {
        RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            TurnScriptedGateway::new(task_reply),
            CollectorFanout::new(),
            RoleModels::from_config(&config).expect("models resolve"),
            RunnerOptions {
                factory_root,
                library: Some(Arc::new(library)),
                bundles: Some(bundles),
                proof_verifier: Some(fake_verified_proof),
                lifecycle: passing_lifecycle_option(),
                ..RunnerOptions::default()
            },
        )
    }

    #[tokio::test]
    async fn a_role_step_runs_needfulness_checks_then_rebuilds_memory_and_asks_the_task() {
        let root = tempfile::tempdir().expect("tempdir").keep();
        let runner = turn_scripted_runner_with_config_root(
            section_library(),
            section_bundles(),
            Some(
                "task work complete\n\
                 unicron-practice: vol-01-code#1-1-clarity applied — followed compact guardrails\n\
                 unicron-verdict: ok",
            ),
            config(),
            Some(root.clone()),
        );
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);

        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 2, "needfulness prompt then task prompt");
        assert_eq!(prompts[0].0, prompts[1].0, "turns share one session");
        assert_eq!(
            runner.gateway().tool_free_prompts(),
            vec![prompts[0].0.clone()],
            "only the needfulness turn is tool-free; no selection turns exist"
        );
        assert!(
            prompts[0].1.contains("unicron-needfulness:"),
            "{}",
            prompts[0].1
        );
        assert!(
            prompts[0].1.starts_with("You are acting as the verifier"),
            "{}",
            prompts[0].1
        );
        assert!(
            !prompts[1].1.starts_with("You are selecting best practices"),
            "no document/piece selection prompt is delivered: {}",
            prompts[1].1
        );
        assert!(
            prompts[1].1.starts_with("## Verdict protocol"),
            "the static protocol leads the task prompt: {}",
            prompts[1].1
        );
        assert!(
            prompts[1].1.contains("## Operating rules"),
            "{}",
            prompts[1].1
        );
        assert!(
            prompts[1].1.contains("## Project memory guardrails"),
            "{}",
            prompts[1].1
        );
        assert!(prompts[1].1.contains("Child body."), "{}", prompts[1].1);
        assert!(
            !prompts[1].1.contains("Chapter body."),
            "only the deterministic role bundle is read into the task prompt: {}",
            prompts[1].1
        );
        assert!(
            prompts[1].1.contains(".unicron/bestpractices/library.md"),
            "the optional lookup library path reaches the prompt: {}",
            prompts[1].1
        );
        assert!(
            prompts[0]
                .1
                .contains("You are acting as the verifier for ticket"),
            "the needfulness prompt carries the ticket context: {}",
            prompts[0].1
        );
        assert!(prompts[0].1.contains("## Proposal"), "{}", prompts[0].1);
        assert!(
            prompts[0].1.contains("## Current-state documentation"),
            "{}",
            prompts[0].1
        );
        assert!(
            !prompts[1].1.contains("## Proposal"),
            "the follow-up task prompt does not duplicate full ticket context: {}",
            prompts[1].1
        );
        assert!(
            prompts[1]
                .1
                .contains("reuse the ticket context already in this session above"),
            "{}",
            prompts[1].1
        );
        assert!(
            prompts[1].1.contains("## Canonical environment preflight"),
            "{}",
            prompts[1].1
        );
        assert!(
            prompts[1].1.contains("cargo: available"),
            "the preflight summary is consumed: {}",
            prompts[1].1
        );

        let context = context_for(section_library(), section_bundles());
        let fingerprint = context.fingerprint().to_string();
        let audit = outcome.audit.as_ref().expect("audit attached");
        assert_eq!(audit.needed, Some(true));
        assert!(
            audit
                .turn_latency
                .as_ref()
                .is_some_and(|latency| latency.assistant_turns >= 1),
            "task turn latency summary is recorded"
        );
        assert!(audit.memory_rebuilt);
        assert!(!audit.memory_reused);
        assert!(audit.base_memory_rebuilt);
        assert!(!audit.base_memory_reused);
        assert!(audit.role_memory_rebuilt);
        assert!(!audit.role_memory_reused);
        assert!(!audit.selection_ran);
        assert_eq!(audit.selection_skipped_reason, None);
        assert_eq!(audit.selection_model, None);
        assert_eq!(audit.selection_effort, None);
        assert_eq!(audit.memory_version.as_deref(), Some(fingerprint.as_str()));
        assert_eq!(
            audit.bundle_fingerprint.as_deref(),
            Some(fingerprint.as_str())
        );
        assert_eq!(audit.bundle_manifest.as_deref(), Some("bundles.json"));
        assert!(audit.selected_documents.is_empty());
        assert!(audit.requested_pieces.is_empty());
        assert_eq!(audit.kept_pieces.len(), 1);
        assert_eq!(audit.kept_pieces[0].id, "vol-01-code#1-1-clarity");
        assert_eq!(audit.kept_pieces[0].document_id, "vol-01-code");
        assert!(audit.kept_pieces[0].attestation.is_missing());
        let expected_chars =
            section_library().resolve(&["vol-01-code#1-1-clarity".to_string()])[0].char_count();
        assert_eq!(audit.kept_pieces[0].chars, expected_chars);
        assert_eq!(audit.total_chars, expected_chars);
        assert_eq!(audit.compact_attestations.len(), 1);
        assert_eq!(
            audit.compact_attestations[0].piece_id,
            "vol-01-code#1-1-clarity"
        );
        assert_eq!(
            audit.compact_attestations[0].status,
            PracticeAttestationStatus::Applied
        );
        assert_eq!(
            audit.compact_attestations[0].detail.as_deref(),
            Some("followed compact guardrails")
        );
        assert!(!audit.compact_report_missing);
        assert_eq!(
            audit.base_memory_path.as_deref(),
            Some(
                root.join(".unicron/memory/base.md")
                    .display()
                    .to_string()
                    .as_str()
            )
        );
        assert_eq!(
            audit.role_memory_path.as_deref(),
            Some(
                root.join(".unicron/memory/verifier.md")
                    .display()
                    .to_string()
                    .as_str()
            )
        );
        assert_eq!(audit.memory_path, audit.role_memory_path);
        assert!(runner.gateway().inner.model_switches().is_empty());

        let base = read_base_project_memory(&root)
            .unwrap()
            .expect("base memory");
        assert_eq!(base.metadata.scope, "base");
        assert_eq!(base.metadata.pieces, Vec::<MemoryPiece>::new());
        assert_eq!(base.body, "");
        let memory = read_project_memory(&root, "verifier")
            .unwrap()
            .expect("role memory");
        assert_eq!(memory.metadata.scope, "role");
        assert_eq!(memory.metadata.role, "verifier");
        assert_eq!(memory.metadata.pieces.len(), 1);
        assert_eq!(memory.metadata.pieces[0].id, "vol-01-code#1-1-clarity");
        assert!(memory.metadata.base_body_sha256.is_some());
        assert_eq!(memory.metadata.bestpractices_version, fingerprint);
        assert!(memory.body.contains("Child body."));
        assert!(root.join(".unicron/bestpractices/library.md").is_file());
    }

    #[tokio::test]
    async fn role_bundle_with_no_pieces_writes_empty_memory_and_requests_no_attestation() {
        let root = tempfile::tempdir().expect("tempdir").keep();
        let bundles = bundle_with_roles(&[("verifier", &[])]);
        let runner = turn_scripted_runner_with_config_root(
            section_library(),
            bundles,
            Some("unicron-verdict: ok"),
            config(),
            Some(root.clone()),
        );
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 2, "needfulness then task prompt");
        let task = &prompts[1].1;
        assert!(!task.contains("## Project memory guardrails"), "{task}");
        assert!(
            task.contains("reuse the ticket context already in this session above"),
            "{task}"
        );
        assert!(
            !task.contains("## Best practices compliance report"),
            "{task}"
        );

        let audit = outcome.audit.as_ref().expect("audit attached");
        assert!(!audit.selection_ran);
        assert_eq!(audit.selection_skipped_reason, None);
        assert!(audit.memory_rebuilt);
        assert!(audit.base_memory_rebuilt);
        assert_eq!(audit.kept_pieces, Vec::new());
        assert_eq!(audit.total_chars, 0);
        assert!(audit.compact_attestations.is_empty());
        assert!(audit.compact_attestation_warnings.is_empty());
        assert!(
            !audit.compact_report_missing,
            "no kept pieces needs no attestation"
        );
        let base = read_base_project_memory(&root)
            .unwrap()
            .expect("base memory");
        assert_eq!(base.metadata.scope, "base");
        assert!(base.metadata.pieces.is_empty());
        assert_eq!(base.body, "");
        let memory = read_project_memory(&root, "verifier")
            .unwrap()
            .expect("role memory");
        assert_eq!(memory.metadata.scope, "role");
        assert_eq!(memory.metadata.role, "verifier");
        assert!(memory.metadata.pieces.is_empty());
        assert_eq!(memory.body, "");

        let second = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(second.kind, OutcomeKind::Completed);
        let second_audit = second.audit.as_ref().expect("second audit");
        assert!(second_audit.memory_reused);
        assert!(!second_audit.memory_rebuilt);
        assert!(second_audit.base_memory_reused);
        assert!(!second_audit.base_memory_rebuilt);
        assert!(!second_audit.selection_ran);
        assert_eq!(
            second_audit.selection_skipped_reason.as_deref(),
            Some("project memory reused")
        );
        assert_eq!(runner.gateway().prompts().len(), 4);
    }

    #[tokio::test]
    async fn a_silent_task_fails_even_when_needfulness_was_answered() {
        let runner = turn_scripted_runner(section_library(), section_bundles(), None);
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;

        match outcome.kind {
            OutcomeKind::Failed { summary, .. } => {
                assert!(
                    summary.contains("transcript has no assistant message"),
                    "{summary}"
                );
            }
            other => panic!("a silent task cannot complete: {other:?}"),
        }
        let audit = outcome.audit.as_ref().expect("audit attached");
        assert_eq!(audit.needed, Some(true));
        assert_eq!(audit.failure_stage.as_deref(), Some("verdict_protocol"));
        assert_eq!(
            runner.gateway().prompts().len(),
            2,
            "needfulness then task prompt"
        );
    }

    #[tokio::test]
    async fn a_tool_free_prompt_failure_never_delivers_a_task_prompt() {
        let runner = test_runner_with_library(section_library());
        runner
            .gateway()
            .fail_tool_free_prompt(GatewayError::Backend("permission switch failed".into()));
        let outcome = runner
            .run_step(
                &ticket_in(Status::Verifying),
                ActorRole::Verifier,
                Role::Verifier,
                None,
            )
            .await;
        assert!(matches!(outcome.kind, OutcomeKind::Failed { .. }));
        let audit = outcome.audit.as_ref().expect("audit attached");
        assert_eq!(audit.failure_stage.as_deref(), Some("needfulness_prompt"));
        assert!(runner.gateway().prompts().is_empty());
    }

    #[tokio::test]
    async fn without_a_library_the_step_runs_needfulness_then_task_prompt() {
        let runner = test_runner();
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        let audit = outcome.audit.as_ref().expect("step audit attached");
        assert_eq!(audit.task_model.as_deref(), Some("other/verifier-model"));
        assert_eq!(audit.task_effort.as_deref(), Some("default"));
        assert_eq!(audit.needed, Some(true));
        assert_eq!(audit.selection_model, None);
        assert!(!audit.selection_ran);
        assert_eq!(
            audit.selection_skipped_reason.as_deref(),
            Some("no library configured")
        );
        assert!(audit.memory_version.is_none());
        assert!(audit.memory_path.is_none());
        assert!(!audit.memory_reused);
        assert!(!audit.memory_rebuilt);
        assert!(audit.selected_documents.is_empty());
        assert!(audit.kept_pieces.is_empty());
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 2, "needfulness prompt then task prompt");
        assert_eq!(
            runner.gateway().tool_free_prompts(),
            vec![prompts[0].0.clone()],
            "needfulness prompt is tool-free"
        );
        assert!(
            prompts[0].1.contains("unicron-needfulness:"),
            "{}",
            prompts[0].1
        );
        assert!(
            prompts[1].1.starts_with("## Verdict protocol"),
            "the static protocol leads the task prompt: {}",
            prompts[1].1
        );
        assert!(
            prompts[0].1.contains("## Proposal"),
            "needfulness prompt carries full ticket context: {}",
            prompts[0].1
        );
        assert!(
            prompts[0].1.contains("## Current-state documentation"),
            "{}",
            prompts[0].1
        );
        assert!(
            !prompts[1].1.contains("## Proposal"),
            "task prompt omits duplicate context: {}",
            prompts[1].1
        );
        assert!(
            !prompts[1].1.contains("## Project memory guardrails"),
            "no library means no guardrails: {}",
            prompts[1].1
        );
        assert!(
            prompts[1]
                .1
                .contains("reuse the ticket context already in this session above"),
            "task prompt references the earlier needfulness turn: {}",
            prompts[1].1
        );
        assert!(
            prompts[1].1.contains("## Operating rules"),
            "{}",
            prompts[1].1
        );
    }

    #[tokio::test]
    async fn empty_library_makes_no_model_switches_or_selection_turns() {
        let root = tempfile::tempdir().expect("tempdir").keep();
        let runner = runner_with_library_and_bundles_at(
            SidecarLibrary::default(),
            Some(section_bundles()),
            Some(root.clone()),
        );
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("unicron-verdict: ok")]);
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        assert!(runner.gateway().model_switches().is_empty());
        assert_eq!(
            runner.gateway().prompts().len(),
            2,
            "needfulness then task prompt"
        );
        assert_eq!(runner.gateway().tool_free_prompts().len(), 1);
        let audit = outcome.audit.as_ref().expect("empty-library audit");
        assert_eq!(audit.task_model.as_deref(), Some("other/verifier-model"));
        assert_eq!(audit.selection_model, None);
        assert_eq!(audit.selection_effort, None);
        assert!(!audit.selection_ran);
        assert_eq!(
            audit.selection_skipped_reason.as_deref(),
            Some("no library configured")
        );
        assert!(!audit.memory_reused);
        assert!(!audit.memory_rebuilt);
        assert!(!audit.base_memory_reused);
        assert!(!audit.base_memory_rebuilt);
        assert!(!root.join(".unicron/memory").exists());
    }

    #[tokio::test]
    async fn project_memory_reuse_skips_selection_turns_and_model_switches() {
        let root = tempfile::tempdir().expect("tempdir").keep();
        let runner = turn_scripted_runner_with_config_root(
            section_library(),
            section_bundles(),
            Some(
                "unicron-practice: vol-01-code#1-1-clarity applied — followed it\n\
                 unicron-verdict: ok",
            ),
            config(),
            Some(root.clone()),
        );
        let ticket = ticket_in(Status::Verifying);
        let context = context_for(section_library(), section_bundles());
        let expected_fingerprint = context.fingerprint().to_string();

        let first = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(first.kind, OutcomeKind::Completed);
        let first_audit = first.audit.as_ref().expect("first audit");
        assert!(!first_audit.selection_ran);
        assert_eq!(first_audit.selection_skipped_reason, None);
        assert!(first_audit.memory_rebuilt);
        assert!(!first_audit.memory_reused);
        assert!(first_audit.base_memory_rebuilt);
        assert!(!first_audit.base_memory_reused);
        assert!(first_audit.role_memory_rebuilt);
        assert_eq!(
            first_audit.memory_version.as_deref(),
            Some(expected_fingerprint.as_str())
        );
        let expected_role_path = root.join(".unicron/memory/verifier.md");
        let expected_base_path = root.join(".unicron/memory/base.md");
        assert_eq!(
            first_audit.memory_path.as_deref(),
            Some(expected_role_path.display().to_string().as_str())
        );
        assert_eq!(
            first_audit.base_memory_path.as_deref(),
            Some(expected_base_path.display().to_string().as_str())
        );
        assert!(first_audit.selected_documents.is_empty());
        assert!(first_audit.requested_pieces.is_empty());
        assert_eq!(first_audit.kept_pieces.len(), 1);
        assert_eq!(first_audit.kept_pieces[0].id, "vol-01-code#1-1-clarity");
        assert_eq!(first_audit.compact_attestations.len(), 1);
        assert_eq!(runner.gateway().prompts().len(), 2);
        assert!(runner.gateway().inner.model_switches().is_empty());

        let memory = read_project_memory(&root, "verifier")
            .unwrap()
            .expect("memory exists");
        assert_eq!(memory.metadata.bestpractices_version, expected_fingerprint);
        assert_eq!(memory.metadata.role, "verifier");
        assert_eq!(memory.metadata.scope, "role");
        assert!(memory.metadata.documents.is_empty());
        assert_eq!(memory.metadata.pieces.len(), 1);
        assert_eq!(memory.metadata.pieces[0].id, "vol-01-code#1-1-clarity");
        assert!(
            memory
                .body
                .contains("<!-- piece vol-01-code#1-1-clarity | vol-01-code -->")
        );
        assert!(memory.body.contains("Child body."));
        let raw = std::fs::read_to_string(&expected_role_path).expect("memory file");
        assert!(raw.starts_with("<!-- unicron:project-memory "), "{raw}");
        assert!(raw.contains("\"schema\":2"), "{raw}");
        assert!(raw.contains("\"scope\":\"role\""), "{raw}");
        assert!(raw.contains("\"base_body_sha256\""), "{raw}");

        let second = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(second.kind, OutcomeKind::Completed);
        let audit = second.audit.as_ref().expect("second audit");
        assert!(!audit.selection_ran);
        assert!(audit.memory_reused);
        assert!(!audit.memory_rebuilt);
        assert!(audit.base_memory_reused);
        assert!(!audit.base_memory_rebuilt);
        assert!(audit.role_memory_reused);
        assert!(!audit.role_memory_rebuilt);
        assert_eq!(
            audit.selection_skipped_reason.as_deref(),
            Some("project memory reused")
        );
        assert_eq!(
            audit.memory_version.as_deref(),
            Some(expected_fingerprint.as_str())
        );
        assert_eq!(
            audit.memory_path.as_deref(),
            Some(expected_role_path.display().to_string().as_str())
        );
        assert_eq!(
            audit.base_memory_path.as_deref(),
            Some(expected_base_path.display().to_string().as_str())
        );
        assert!(audit.selected_documents.is_empty());
        assert!(audit.requested_pieces.is_empty());
        assert_eq!(audit.kept_pieces, first_audit.kept_pieces);
        assert_eq!(audit.total_chars, first_audit.total_chars);
        assert_eq!(audit.selection_model, None);
        assert_eq!(audit.selection_effort, None);
        assert_eq!(audit.needed, Some(true));
        assert_eq!(audit.compact_attestations.len(), 1);
        assert_eq!(
            audit.compact_attestations[0].piece_id,
            "vol-01-code#1-1-clarity"
        );
        assert_eq!(
            audit.compact_attestations[0].detail.as_deref(),
            Some("followed it")
        );

        let prompts = runner.gateway().prompts();
        assert_eq!(
            prompts.len(),
            4,
            "second run delivers needfulness and task prompts only: {prompts:?}"
        );
        assert!(
            prompts[2].1.contains("unicron-needfulness:"),
            "{}",
            prompts[2].1
        );
        let task_prompt = &prompts[3].1;
        assert!(
            task_prompt.contains("## Project memory guardrails"),
            "{task_prompt}"
        );
        assert!(
            task_prompt.contains("Child body."),
            "reused memory body becomes guardrails: {task_prompt}"
        );
        assert!(
            task_prompt.contains("vol-01-code#1-1-clarity"),
            "kept piece ids come from the deterministic bundle: {task_prompt}"
        );
        assert!(
            task_prompt.contains(".unicron/bestpractices/library.md"),
            "{task_prompt}"
        );
        assert!(
            prompts[2]
                .1
                .contains("You are acting as the verifier for ticket"),
            "reused memory still delivers full ticket context in the needfulness turn: {}",
            prompts[2].1
        );
        assert!(
            task_prompt.contains("reuse the ticket context already in this session above"),
            "the task prompt references the earlier needfulness context instead of repeating it: {task_prompt}"
        );
        assert!(
            !task_prompt.contains("You are acting as the verifier for ticket"),
            "the follow-up task prompt omits duplicate context: {task_prompt}"
        );
        for (_, prompt) in &prompts {
            assert!(
                !prompt.starts_with("You are selecting best practices"),
                "no selection prompt is delivered: {prompt}"
            );
        }
        assert!(runner.gateway().inner.model_switches().is_empty());
    }

    fn seed_memory_for_role(root: &Path, role: &str, metadata: &ProjectMemoryMetadata, body: &str) {
        assert_eq!(metadata.role, role);
        let path = write_project_memory(root, metadata, body).expect("seed memory");
        assert!(path.starts_with(root.join(".unicron/memory")));
    }

    fn basic_memory_metadata(role: &str, version: &str) -> ProjectMemoryMetadata {
        ProjectMemoryMetadata {
            schema: PROJECT_MEMORY_SCHEMA,
            scope: "role".to_string(),
            role: role.to_string(),
            bestpractices_version: version.to_string(),
            documents: Vec::new(),
            pieces: vec![MemoryPiece {
                id: "vol-01-code#1-1-clarity".to_string(),
                document_id: "vol-01-code".to_string(),
                chars: 10,
            }],
            body_sha256: String::new(),
            base_body_sha256: Some("test-base-digest".to_string()),
        }
    }

    fn old_memory_metadata() -> ProjectMemoryMetadata {
        ProjectMemoryMetadata {
            schema: PROJECT_MEMORY_SCHEMA,
            scope: "role".to_string(),
            role: "verifier".to_string(),
            bestpractices_version: "stale-version".to_string(),
            documents: Vec::new(),
            pieces: vec![MemoryPiece {
                id: "old".to_string(),
                document_id: "old".to_string(),
                chars: 17,
            }],
            body_sha256: String::new(),
            base_body_sha256: Some("old-base-digest".to_string()),
        }
    }

    #[tokio::test]
    async fn stale_corrupt_mismatched_or_incomplete_memory_is_rebuilt() {
        type MemorySeedCase<'a> = (&'a str, Box<dyn Fn(&Path) + 'a>);
        let fingerprint = context_for(section_library(), section_bundles())
            .fingerprint()
            .to_string();
        let body = "---\n<!-- piece vol-01-code#1-1-clarity | vol-01-code -->\nChild body.\n";
        let cases: Vec<MemorySeedCase<'_>> = vec![
            (
                "stale fingerprint",
                Box::new({
                    move |root| {
                        let metadata = basic_memory_metadata("verifier", "stale-version");
                        seed_memory_for_role(root, "verifier", &metadata, body);
                    }
                }),
            ),
            (
                "corrupt header",
                Box::new(|root| {
                    let dir = root.join(".unicron/memory");
                    std::fs::create_dir_all(&dir).unwrap();
                    std::fs::write(dir.join("verifier.md"), "not a header\nbody\n").unwrap();
                }),
            ),
            (
                "role mismatch",
                Box::new(|root| {
                    let metadata = basic_memory_metadata("implementer", &fingerprint);
                    let dir = root.join(".unicron/memory");
                    std::fs::create_dir_all(&dir).unwrap();
                    let contents = format!(
                        "<!-- unicron:project-memory {} -->\n{body}",
                        serde_json::to_string(&metadata).unwrap()
                    );
                    std::fs::write(dir.join("verifier.md"), contents).unwrap();
                }),
            ),
            (
                "schema mismatch",
                Box::new(|root| {
                    let mut metadata = basic_memory_metadata("verifier", &fingerprint);
                    metadata.schema = PROJECT_MEMORY_SCHEMA + 1;
                    let dir = root.join(".unicron/memory");
                    std::fs::create_dir_all(&dir).unwrap();
                    let contents = format!(
                        "<!-- unicron:project-memory {} -->\n{body}",
                        serde_json::to_string(&metadata).unwrap()
                    );
                    std::fs::write(dir.join("verifier.md"), contents).unwrap();
                }),
            ),
            (
                "incomplete markers",
                Box::new({
                    let fingerprint = fingerprint.clone();
                    move |root| {
                        let metadata = basic_memory_metadata("verifier", &fingerprint);
                        seed_memory_for_role(root, "verifier", &metadata, "---\nno marker\n");
                    }
                }),
            ),
            (
                "truncated body digest mismatch",
                Box::new({
                    let fingerprint = fingerprint.clone();
                    move |root| {
                        let metadata = basic_memory_metadata("verifier", &fingerprint);
                        let dir = root.join(".unicron/memory");
                        std::fs::create_dir_all(&dir).unwrap();
                        let truncated =
                            "---\n<!-- piece vol-01-code#1-1-clarity | vol-01-code -->\n";
                        let contents = format!(
                            "<!-- unicron:project-memory {} -->\n{truncated}",
                            serde_json::to_string(&metadata).unwrap()
                        );
                        std::fs::write(dir.join("verifier.md"), contents).unwrap();
                    }
                }),
            ),
        ];
        for (label, seed) in cases {
            let root = tempfile::tempdir().expect("tempdir").keep();
            seed(&root);
            let runner = turn_scripted_runner_with_config_root(
                section_library(),
                section_bundles(),
                Some("unicron-verdict: ok"),
                config(),
                Some(root.clone()),
            );
            let outcome = runner
                .run_step(
                    &ticket_in(Status::Verifying),
                    ActorRole::Verifier,
                    Role::Verifier,
                    None,
                )
                .await;
            assert_eq!(outcome.kind, OutcomeKind::Completed, "{label}");
            let audit = outcome.audit.as_ref().expect("audit");
            assert!(audit.memory_rebuilt, "{label}");
            assert!(!audit.memory_reused, "{label}");
            assert!(audit.base_memory_rebuilt, "{label}");
            assert!(!audit.selection_ran, "{label}");
            let prompts = runner.gateway().prompts();
            assert_eq!(
                prompts.len(),
                2,
                "{label}: deterministic rebuild runs needfulness then task only"
            );
            assert!(
                !prompts[1].1.starts_with("You are selecting best practices"),
                "{label}: no selection prompt"
            );
            let memory = read_project_memory(&root, "verifier")
                .expect("rebuilt memory valid")
                .expect("memory exists");
            assert_eq!(
                memory.metadata.bestpractices_version, fingerprint,
                "{label}"
            );
            assert_eq!(memory.metadata.role, "verifier", "{label}");
            assert_eq!(memory.metadata.scope, "role", "{label}");
            assert!(memory.metadata.base_body_sha256.is_some(), "{label}");
            assert_eq!(
                memory.metadata.pieces[0].id, "vol-01-code#1-1-clarity",
                "{label}"
            );
            assert!(memory.body.contains("Child body."), "{label}");
        }
    }

    #[tokio::test]
    async fn memory_rebuild_missing_file_writes_atomically_to_project_root() {
        let root = tempfile::tempdir().expect("tempdir").keep();
        let runner = turn_scripted_runner_with_config_root(
            section_library(),
            section_bundles(),
            Some("unicron-verdict: ok"),
            config(),
            Some(root.clone()),
        );
        let outcome = runner
            .run_step(
                &ticket_in(Status::Verifying),
                ActorRole::Verifier,
                Role::Verifier,
                None,
            )
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        assert!(root.join(".unicron/memory/base.md").is_file());
        assert!(root.join(".unicron/memory/verifier.md").is_file());
        let memory = read_project_memory(&root, "verifier").unwrap().unwrap();
        assert_eq!(memory.metadata.role, "verifier");
        assert_eq!(memory.metadata.scope, "role");
        assert_eq!(memory.metadata.pieces[0].id, "vol-01-code#1-1-clarity");
        assert!(memory.metadata.base_body_sha256.is_some());
        let base = read_base_project_memory(&root).unwrap().unwrap();
        assert_eq!(base.metadata.scope, "base");
        assert!(base.metadata.pieces.is_empty());
        let entries: Vec<_> = std::fs::read_dir(root.join(".unicron/memory"))
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            entries.len(),
            2,
            "only base and role memory files, no temporary files left behind: {entries:?}"
        );
        assert!(entries.iter().all(|name| !name.starts_with(".tmp-")));
    }

    #[tokio::test]
    async fn project_memory_rootless_fails_without_writing() {
        let runner =
            runner_with_library_and_bundles_at(section_library(), Some(section_bundles()), None);
        let outcome = runner
            .run_step(
                &ticket_in(Status::Verifying),
                ActorRole::Verifier,
                Role::Verifier,
                None,
            )
            .await;
        match outcome.kind {
            OutcomeKind::Failed { summary, .. } => {
                assert!(summary.contains("no project root"), "{summary}");
            }
            other => panic!("expected project_memory_root failure, got {other:?}"),
        }
        let audit = outcome.audit.as_ref().expect("audit attached");
        assert_eq!(audit.failure_stage.as_deref(), Some("project_memory_root"));
        assert_eq!(audit.needed, Some(true));
        assert!(!audit.selection_ran);
        let prompts = runner.gateway().prompts();
        assert_eq!(
            prompts.len(),
            1,
            "only the needfulness prompt is delivered: {prompts:?}"
        );
        assert!(
            prompts[0].1.contains("unicron-needfulness:"),
            "{}",
            prompts[0].1
        );
        assert!(!Path::new(".unicron/memory/verifier.md").exists());
    }

    #[tokio::test]
    async fn project_memory_write_failure_fails_without_task_prompt_and_preserves_previous_memory()
    {
        let root = tempfile::tempdir().expect("tempdir").keep();
        let old_metadata = old_memory_metadata();
        let old_body = "---\n<!-- piece old | old -->\nold memory body.\n";
        seed_memory_for_role(&root, "verifier", &old_metadata, old_body);
        // Make the memory path a tracked file so write_project_memory refuses.
        let git_status = std::process::Command::new("git")
            .current_dir(&root)
            .args(["init", "--quiet"])
            .status()
            .expect("git init");
        assert!(git_status.success());
        let tracked_status = std::process::Command::new("git")
            .current_dir(&root)
            .args(["add", "-f", ".unicron/memory/verifier.md"])
            .status()
            .expect("git add");
        assert!(tracked_status.success());
        let runner = runner_with_library_and_bundles_at(
            section_library(),
            Some(section_bundles()),
            Some(root.clone()),
        );
        let outcome = runner
            .run_step(
                &ticket_in(Status::Verifying),
                ActorRole::Verifier,
                Role::Verifier,
                None,
            )
            .await;
        match outcome.kind {
            OutcomeKind::Failed { summary, .. } => {
                assert!(summary.contains("failed to write"), "{summary}");
            }
            other => panic!("expected project_memory_write failure, got {other:?}"),
        }
        let audit = outcome.audit.as_ref().expect("audit attached");
        assert_eq!(audit.failure_stage.as_deref(), Some("project_memory_write"));
        assert_eq!(audit.needed, Some(true));
        assert!(audit.memory_version.is_none());
        assert!(!audit.memory_rebuilt);
        assert!(!audit.base_memory_rebuilt);
        assert!(!audit.selection_ran);
        assert_eq!(audit.selection_model, None);
        assert!(!root.join(".unicron/memory/base.md").exists());
        let prompts = runner.gateway().prompts();
        assert_eq!(
            prompts.len(),
            1,
            "only the needfulness prompt precedes the write failure: {prompts:?}"
        );
        assert!(
            prompts[0].1.contains("unicron-needfulness:"),
            "{}",
            prompts[0].1
        );
        let raw = std::fs::read_to_string(root.join(".unicron/memory/verifier.md"))
            .expect("previous memory still readable");
        assert!(raw.contains("old memory body."), "{raw}");
        assert!(raw.contains("stale-version"), "{raw}");
    }

    #[tokio::test]
    async fn early_infrastructure_failures_leave_needfulness_unrecorded() {
        let runner = test_runner();
        runner
            .gateway()
            .fail_open(GatewayError::Backend("opencode is down".into()));
        let ticket = ticket_in(Status::Verifying);
        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert!(matches!(outcome.kind, OutcomeKind::Failed { .. }));
        let audit = outcome.audit.as_ref().expect("step audit attached");
        assert_eq!(audit.failure_stage.as_deref(), Some("session_open"));
        assert_eq!(audit.outcome, StepOutcome::Failed);
        assert!(audit.needed.is_none());
        assert!(audit.needfulness_reason.is_none());
    }

    #[test]
    fn compact_practice_attestations_and_qa_lines_parse_from_the_final_message() {
        let kept = vec!["a#document".to_string(), "b#document".to_string()];
        let transcript = vec![
            assistant_entry("unicron-practice: a#document applied — earlier message ignored"),
            assistant_entry(
                "unicron-practice: a#document applied — followed it\n\
                 unicron-practice: b#document waived — docs-only surface\n\
                 unicron-practice: a#document applied — duplicate\n\
                 unicron-practice: bogus#id applied — unknown\n\
                 unicron-practice: broken line\n\
                 unicron-qa: pass — guardrails satisfied\n\
                 unicron-verdict: ok",
            ),
        ];
        let parsed = parse_practice_attestations(&transcript, &kept);
        assert_eq!(
            parsed.compact_attestations,
            vec![
                CompactAttestation {
                    piece_id: "a#document".to_string(),
                    status: PracticeAttestationStatus::Applied,
                    detail: Some("followed it".to_string()),
                },
                CompactAttestation {
                    piece_id: "b#document".to_string(),
                    status: PracticeAttestationStatus::Waived,
                    detail: Some("docs-only surface".to_string()),
                },
            ]
        );
        assert_eq!(
            parsed
                .attestations
                .get("a#document")
                .and_then(|attestation| attestation.evidence.as_deref()),
            Some("followed it")
        );
        assert_eq!(parsed.unknown_piece_ids, vec!["bogus#id".to_string()]);
        assert_eq!(parsed.warnings.len(), 3);
        assert_eq!(parsed.warnings[0].kind, AttestationWarningKind::DuplicateId);
        assert_eq!(parsed.warnings[1].kind, AttestationWarningKind::UnknownId);
        assert_eq!(parsed.warnings[2].kind, AttestationWarningKind::Malformed);
        assert!(!parsed.report_missing);
        assert_eq!(
            parsed.qa,
            Some(QaAdherence::passed(Some(
                "guardrails satisfied".to_string()
            )))
        );
        assert_eq!(
            parse_qa_adherence(&transcript),
            Some(QaAdherence::passed(Some(
                "guardrails satisfied".to_string()
            )))
        );

        // Lines beyond the eight-line cap are rejected as warnings and never
        // accepted as attestations.
        let kept_nine: Vec<String> = (0..9).map(|index| format!("p{index}")).collect();
        let lines: Vec<String> = (0..9)
            .map(|index| format!("unicron-practice: p{index} applied — evidence {index}"))
            .collect();
        let over_limit =
            parse_practice_attestations(&[assistant_entry(&lines.join("\n"))], &kept_nine);
        assert_eq!(over_limit.compact_attestations.len(), 8);
        assert_eq!(over_limit.warnings.len(), 1);
        assert_eq!(
            over_limit.warnings[0].kind,
            AttestationWarningKind::OverLimit
        );
        assert_eq!(over_limit.warnings[0].piece_id.as_deref(), Some("p8"));
        assert!(!over_limit.report_missing);

        // Kept pieces with no compact report are flagged once; no kept pieces
        // never flag a missing report or emit warnings.
        let missing = parse_practice_attestations(&[assistant_entry("unicron-verdict: ok")], &kept);
        assert!(missing.report_missing);
        assert!(missing.compact_attestations.is_empty());
        assert!(missing.warnings.is_empty());
        let no_pieces = parse_practice_attestations(&[assistant_entry("unicron-verdict: ok")], &[]);
        assert!(!no_pieces.report_missing);
        assert!(no_pieces.warnings.is_empty());

        // A failing QA line records the reason; malformed or retired n/a
        // attestation syntax is not accepted.
        let parsed = parse_practice_attestations(
            &[assistant_entry(
                "unicron-qa: fail — violated guardrail 2\nunicron-verdict: ok",
            )],
            &kept,
        );
        assert!(parsed.compact_attestations.is_empty());
        assert_eq!(parsed.qa, Some(QaAdherence::failed("violated guardrail 2")));
        assert!(parse_practice_attestation_line("unicron-practice: id").is_none());
        assert!(parse_practice_attestation_line("unicron-practice: id rejected — no").is_none());
        assert!(
            parse_practice_attestation_line("unicron-practice: a#document applied").is_none(),
            "applied attestations require evidence"
        );
        assert!(
            parse_practice_attestation_line("unicron-practice: a#document n/a — reason").is_none(),
            "retired n/a syntax is malformed"
        );
        assert!(
            parse_practice_attestation_line("unicron-practice: a#document waived —").is_none(),
            "waived attestations require a reason"
        );
        assert!(parse_qa_adherence(&[assistant_entry("unicron-verdict: ok")]).is_none());
    }

    #[test]
    fn verifier_prompt_requires_compact_attestation_and_qa_without_other_roles() {
        let ticket = ticket_in(Status::Verifying);
        let library = two_document_library();
        let sections: Vec<&SidecarSection> = library
            .sections()
            .iter()
            .filter(|piece| piece.id == "vol-01-code#1-scope" || piece.id == "vol-02-deps#1-scope")
            .collect();
        let prompt = build_prompt_with_sections(&ticket, ActorRole::Verifier, &sections);
        assert!(prompt.contains("vol-01-code#1-scope"), "{prompt}");
        assert!(prompt.contains("vol-02-deps#1-scope"), "{prompt}");
        assert!(
            prompt.contains("## Best practices compliance report"),
            "{prompt}"
        );
        assert!(prompt.contains("at most 8 decisive guardrails"), "{prompt}");
        assert!(
            prompt.contains(
                "`unicron-practice: <piece-id> applied — <concrete evidence from this work>`"
            ),
            "{prompt}"
        );
        assert!(
            prompt.contains("`unicron-practice: <piece-id> waived — <reason>`"),
            "{prompt}"
        );
        assert!(
            prompt.contains("Do not write one line per kept piece"),
            "{prompt}"
        );
        assert!(!prompt.contains("n/a —"), "{prompt}");
        assert!(prompt.contains("unicron-qa: pass — <summary>"), "{prompt}");
        assert!(prompt.contains("unicron-qa: fail — <reason>"), "{prompt}");

        for role in [
            ActorRole::Planner,
            ActorRole::Implementer,
            ActorRole::Gatekeeper,
        ] {
            let other = build_prompt_with_sections(&ticket, role, &sections);
            assert!(
                other.contains("## Best practices compliance report"),
                "{role} prompt requires compact attestation: {other}"
            );
            assert!(
                other.contains("unicron-practice: <piece-id> applied"),
                "{role} prompt names the compact attestation format: {other}"
            );
            assert!(
                !other.contains("unicron-qa:"),
                "{role} prompt must not ask for the verifier QA line: {other}"
            );
        }

        // No kept pieces means no attestation section; non-verifiers never
        // receive the QA instruction.
        let empty = build_prompt(&ticket, ActorRole::Planner);
        assert!(
            !empty.contains("## Best practices compliance report"),
            "{empty}"
        );
        assert!(!empty.contains("unicron-qa:"), "{empty}");
    }

    #[tokio::test]
    async fn step_audit_records_deterministic_memory_metadata_and_compact_attestations() {
        let root = tempfile::tempdir().expect("tempdir").keep();
        let runner = turn_scripted_runner_with_config_root(
            three_document_library(),
            three_document_bundles(),
            Some(
                "unicron-practice: a#document applied — applied the guidance\n\
                 unicron-practice: b#document waived — docs-only surface\n\
                 unicron-practice: bogus#id applied — should be ignored\n\
                 unicron-practice: a#document applied — duplicate\n\
                 unicron-practice: broken line\n\
                 unicron-qa: pass — guardrails honored\n\
                 unicron-verdict: ok",
            ),
            config(),
            Some(root.clone()),
        );
        let ticket = ticket_in(Status::Verifying);
        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        let expected_fingerprint = context_for(three_document_library(), three_document_bundles())
            .fingerprint()
            .to_string();
        let audit = outcome.audit.as_ref().expect("audit attached");
        assert_eq!(audit.role, ActorRole::Verifier);
        assert_eq!(audit.outcome, StepOutcome::Completed);
        assert_eq!(audit.needed, Some(true));
        assert!(audit.needfulness_reason.is_none());
        assert_eq!(audit.task_model.as_deref(), Some("other/verifier-model"));
        assert_eq!(audit.task_effort.as_deref(), Some("default"));
        assert_eq!(audit.selection_model, None);
        assert_eq!(audit.selection_effort, None);
        assert!(!audit.selection_ran);
        assert_eq!(audit.selection_skipped_reason, None);
        assert!(audit.memory_rebuilt);
        assert!(!audit.memory_reused);
        assert!(audit.base_memory_rebuilt);
        assert!(!audit.base_memory_reused);
        assert!(audit.role_memory_rebuilt);
        assert!(!audit.role_memory_reused);
        assert_eq!(
            audit.memory_version.as_deref(),
            Some(expected_fingerprint.as_str())
        );
        assert_eq!(
            audit.bundle_fingerprint.as_deref(),
            Some(expected_fingerprint.as_str())
        );
        assert_eq!(audit.bundle_manifest.as_deref(), Some("bundles.json"));
        let expected_path = root.join(".unicron/memory/verifier.md");
        let expected_base_path = root.join(".unicron/memory/base.md");
        assert_eq!(
            audit.memory_path.as_deref(),
            Some(expected_path.display().to_string().as_str())
        );
        assert_eq!(
            audit.role_memory_path.as_deref(),
            Some(expected_path.display().to_string().as_str())
        );
        assert_eq!(
            audit.base_memory_path.as_deref(),
            Some(expected_base_path.display().to_string().as_str())
        );
        assert!(audit.selected_documents.is_empty());
        assert!(audit.requested_pieces.is_empty());
        assert_eq!(audit.total_chars, 16);
        assert_eq!(audit.kept_pieces.len(), 3);
        let kept = &audit.kept_pieces[0];
        assert_eq!(kept.id, "a#document");
        assert_eq!(kept.document_id, "a");
        assert_eq!(kept.chars, 4);
        assert!(
            audit
                .kept_pieces
                .iter()
                .all(|piece| piece.attestation.is_missing()),
            "new compact records do not populate legacy per-piece attestation flags"
        );
        assert_eq!(
            audit.compact_attestations,
            vec![
                CompactAttestation {
                    piece_id: "a#document".to_string(),
                    status: PracticeAttestationStatus::Applied,
                    detail: Some("applied the guidance".to_string()),
                },
                CompactAttestation {
                    piece_id: "b#document".to_string(),
                    status: PracticeAttestationStatus::Waived,
                    detail: Some("docs-only surface".to_string()),
                },
            ]
        );
        let warning_kinds: Vec<AttestationWarningKind> = audit
            .compact_attestation_warnings
            .iter()
            .map(|warning| warning.kind)
            .collect();
        assert_eq!(
            warning_kinds,
            vec![
                AttestationWarningKind::UnknownId,
                AttestationWarningKind::DuplicateId,
                AttestationWarningKind::Malformed,
            ]
        );
        assert_eq!(
            audit.compact_attestation_warnings[0].piece_id.as_deref(),
            Some("bogus#id")
        );
        assert!(!audit.compact_report_missing);
        assert!(!audit.has_missing_attestations());
        assert!(audit.omitted_pieces.is_empty());
        assert_eq!(
            audit.qa_adherence,
            Some(QaAdherence::passed(Some("guardrails honored".to_string())))
        );
        assert_eq!(audit.failure_stage, None);

        let json = serde_json::to_string(audit).unwrap();
        assert!(!json.contains("\"attestation\""), "{json}");
        assert!(!json.contains("\"selection_model\""), "{json}");
        assert!(json.contains("\"compact_attestations\""), "{json}");
        assert!(json.contains("\"compact_attestation_warnings\""), "{json}");
        assert!(json.contains("\"bundle_fingerprint\""), "{json}");
        assert!(json.contains("\"base_memory_path\""), "{json}");
        assert!(json.contains("\"role_memory_rebuilt\":true"), "{json}");

        // Legacy audit records with selection/budget/per-piece fields still
        // decode safely alongside the new compact fields.
        let legacy: BestPracticesAudit = serde_json::from_str(
            r#"{
                "role": "verifier",
                "outcome": "completed",
                "selection_model": "provider/old-selection",
                "selection_ran": true,
                "budget_chars": 4000,
                "kept_pieces": [{"id": "doc#piece", "document_id": "doc", "chars": 7}],
                "omitted_pieces": [{"id": "doc#other", "reason": "over_budget"}],
                "qa_adherence": "missing"
            }"#,
        )
        .unwrap();
        assert_eq!(
            legacy.selection_model.as_deref(),
            Some("provider/old-selection")
        );
        assert_eq!(legacy.omitted_pieces[0].reason, OmissionReason::Unknown);
        assert!(legacy.has_missing_attestations());
        assert!(legacy.compact_attestations.is_empty());
        assert!(!legacy.compact_report_missing);

        let base = read_base_project_memory(&root).unwrap().unwrap();
        assert_eq!(base.metadata.scope, "base");
        assert!(base.metadata.pieces.is_empty());
        let memory = read_project_memory(&root, "verifier").unwrap().unwrap();
        assert_eq!(memory.metadata.scope, "role");
        assert_eq!(memory.metadata.pieces.len(), 3);
        assert_eq!(memory.metadata.bestpractices_version, expected_fingerprint);
        assert!(memory.body.contains("AAAA"));
        assert!(memory.body.contains("BBBBBBBBBB"));
        assert!(memory.body.contains("QQ"));
    }

    #[tokio::test]
    async fn missing_compact_report_and_duplicate_subsumed_omissions_are_recorded_without_failing()
    {
        let runner = turn_scripted_runner(
            two_document_library(),
            two_document_bundles(),
            Some("unicron-verdict: ok"),
        );
        let ticket = ticket_in(Status::Verifying);
        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(
            outcome.kind,
            OutcomeKind::Completed,
            "a missing compact report never changes a valid verdict"
        );
        let audit = outcome.audit.as_ref().expect("audit attached");
        assert!(audit.selected_documents.is_empty());
        assert_eq!(audit.kept_pieces.len(), 2);
        assert_eq!(audit.kept_pieces[0].id, "vol-01-code#1-scope");
        assert_eq!(audit.kept_pieces[1].id, "vol-02-deps#1-scope");
        assert!(
            audit
                .kept_pieces
                .iter()
                .all(|piece| piece.attestation.is_missing()),
            "new records omit per-piece missing attestation flags"
        );
        assert!(audit.compact_attestations.is_empty());
        assert!(audit.compact_attestation_warnings.is_empty());
        assert!(audit.compact_report_missing);
        assert!(!audit.has_missing_attestations());
        let subsumed = audit
            .omitted_pieces
            .iter()
            .find(|piece| piece.id == "vol-01-code#1-1-clarity")
            .expect("subsumed descendant omitted");
        assert_eq!(subsumed.reason, OmissionReason::DuplicateSubsumed);
        assert_eq!(subsumed.document_id.as_deref(), Some("vol-01-code"));
        assert_eq!(audit.qa_adherence, Some(QaAdherence::Missing));

        let json = serde_json::to_string(audit).unwrap();
        assert!(!json.contains("\"attestation\""), "{json}");
        assert!(json.contains("\"compact_report_missing\":true"), "{json}");
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 2);
        assert!(
            !prompts[1].1.starts_with("You are selecting best practices"),
            "{}",
            prompts[1].1
        );
    }

    #[tokio::test]
    async fn verifier_qa_failure_is_recorded_without_changing_the_verdict() {
        let runner = turn_scripted_runner(
            section_library(),
            section_bundles(),
            Some(
                "unicron-practice: vol-01-code#1-1-clarity applied — followed it\n\
                 unicron-qa: fail — guardrails ignored\n\
                 unicron-verdict: ok",
            ),
        );
        let ticket = ticket_in(Status::Verifying);
        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        let audit = outcome.audit.as_ref().expect("audit attached");
        assert_eq!(
            audit.qa_adherence,
            Some(QaAdherence::failed("guardrails ignored"))
        );
        assert_eq!(audit.compact_attestations.len(), 1);
        assert!(!audit.compact_report_missing);
    }

    #[tokio::test]
    async fn apply_step_outcome_records_the_best_practices_audit_event() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Implementing);
        runner.repo().save(&mut ticket).await.unwrap();
        let mut audit = BestPracticesAudit::new(ActorRole::Implementer);
        audit.task_model = Some("test/model".to_string());
        audit.task_effort = Some("default".to_string());
        audit.kept_pieces = vec![KeptPieceAudit::new("a#document", "a", 4)];
        let outcome = RoleOutcome::completed("impl-session").with_audit(audit.clone());
        runner
            .apply_step_outcome(&mut ticket, ActorRole::Implementer, &outcome)
            .await;
        let event = ticket
            .events
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                EventKind::BestPracticesAudit { audit } => Some((event, audit)),
                _ => None,
            })
            .expect("bestpractices audit event recorded on the ticket");
        assert_eq!(event.1, &audit);
        assert_eq!(event.0.actor.name, "impl-session");
        assert_eq!(event.0.kind.name(), "best_practices_audit");
    }

    #[tokio::test]
    async fn conflict_replay_preserves_agent_action_and_best_practices_audit_events() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Implementing);
        runner.repo().save(&mut ticket).await.unwrap();
        let mut fresh = ticket.clone();
        let before = ticket.events.len();
        let mut audit = BestPracticesAudit::new(ActorRole::Implementer);
        audit.task_model = Some("test/model".to_string());
        let outcome = RoleOutcome::completed("implementer-session").with_audit(audit);
        runner
            .apply_step_outcome(&mut ticket, ActorRole::Implementer, &outcome)
            .await;
        let pending = ticket.events[before..].to_vec();
        escalate(
            &mut fresh,
            Escalation::new(EscalationCase::FailingTests, "human blocked the ticket"),
            Actor::human("carol"),
        )
        .unwrap();
        runner.repo().save(&mut fresh).await.unwrap();
        let fresh_start = fresh.events.len();
        let trigger = WorkTrigger::for_status(ticket.id, Status::Implementing);

        let result = runner
            .persist(
                &mut ticket,
                &trigger,
                &pending,
                Step::Outcome {
                    role: ActorRole::Implementer,
                    outcome: &outcome,
                    step_start_status: Status::Implementing,
                },
                false,
                None,
            )
            .await
            .unwrap();
        let Persisted::Applied { delegated, events } = result else {
            panic!("observed audit should be saved onto the moved ticket");
        };
        assert!(!delegated);
        assert_eq!(ticket.status, Status::Blocked);
        assert_eq!(events, ticket.events[fresh_start..]);
        assert_eq!(
            events.len(),
            2,
            "agent action + bestpractices audit preserved"
        );
        assert!(matches!(events[0].kind, EventKind::AgentAction { .. }));
        assert!(matches!(
            events[1].kind,
            EventKind::BestPracticesAudit { .. }
        ));
    }

    #[derive(Default)]
    struct MockFinalizer {
        log: Arc<Mutex<Vec<String>>>,
        snapshot_error: Option<String>,
        finalize_error: Option<String>,
        snapshot_pending: bool,
    }

    impl MockFinalizer {
        fn new(log: Arc<Mutex<Vec<String>>>) -> Self {
            Self {
                log,
                ..Self::default()
            }
        }
    }

    impl TranscriptFinalizer for MockFinalizer {
        fn snapshot<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                self.log
                    .lock()
                    .unwrap()
                    .push(format!("snapshot:{session_id}"));
                if self.snapshot_pending {
                    let _ = std::future::pending::<Result<(), String>>().await;
                }
                match &self.snapshot_error {
                    Some(error) => Err(error.clone()),
                    None => Ok(()),
                }
            })
        }

        fn finalize_ticket<'a>(
            &'a self,
            ticket_id: TicketId,
        ) -> BoxFuture<'a, Result<u32, String>> {
            Box::pin(async move {
                self.log
                    .lock()
                    .unwrap()
                    .push(format!("finalize:{ticket_id}"));
                match &self.finalize_error {
                    Some(error) => Err(error.clone()),
                    None => Ok(1),
                }
            })
        }
    }

    struct LoggingRepo {
        inner: InMemoryTicketRepository,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl TicketRepository for LoggingRepo {
        async fn save(&self, ticket: &mut Ticket) -> Result<(), StorageError> {
            self.log.lock().unwrap().push("save".to_string());
            self.inner.save(ticket).await
        }

        async fn get(&self, id: TicketId) -> Result<Option<Ticket>, StorageError> {
            self.inner.get(id).await
        }

        async fn list(&self) -> Result<Vec<Ticket>, StorageError> {
            self.inner.list().await
        }
    }

    fn drafting_runner_with_lifecycle(
        root: &Path,
        drafts: Vec<(String, Vec<(&'static str, &'static str)>)>,
        lifecycle: Arc<dyn ProjectLifecycle>,
    ) -> RoleRunner<InMemoryWorkQueue, DraftingGateway, InMemoryTicketRepository, CollectorFanout>
    {
        RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            DraftingGateway {
                inner: StubSessionGateway::new(),
                root: root.to_path_buf(),
                drafts,
            },
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                factory_root: Some(root.to_path_buf()),
                proof_verifier: Some(fake_verified_proof),
                lifecycle: Some(lifecycle),
                ..RunnerOptions::default()
            },
        )
    }

    struct ArchivingLifecycle {
        calls: Arc<Mutex<usize>>,
        fail_first: bool,
    }

    impl ProjectLifecycle for ArchivingLifecycle {
        fn finalize_done<'a>(
            &'a self,
            _ticket: &'a Ticket,
            root: &'a Path,
        ) -> BoxFuture<'a, Result<LifecycleReport, String>> {
            Box::pin(async move {
                let mut calls = self.calls.lock().unwrap();
                *calls += 1;
                let active = root.join("openspec/changes/add-login");
                let archive = root.join("openspec/changes/archive/2026-12-23-add-login");
                if active.exists() {
                    std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
                    std::fs::rename(active, archive).unwrap();
                }
                let mut report = unicron_core::test_support::passing_lifecycle("add-login");
                if self.fail_first && *calls == 1 {
                    report.completed = false;
                    report.error = Some("guidance failed".into());
                }
                Ok(report)
            })
        }
    }

    fn write_archivable_results(root: &Path) {
        let change = root.join("openspec/changes/add-login");
        std::fs::create_dir_all(change.join("evidence")).unwrap();
        std::fs::write(change.join("test-results.json"), honest_results_pass()).unwrap();
        std::fs::write(change.join("evidence/unit.log"), "unit").unwrap();
        std::fs::write(change.join("evidence/integration.log"), "integration").unwrap();
    }

    fn assert_archived_suite_refs(ticket: &Ticket, root: &Path) {
        let results = ticket.test_results.as_ref().unwrap();
        for suite in [
            results.unit.as_ref().unwrap(),
            results.integration.as_ref().unwrap(),
        ] {
            let output = suite.output_ref.as_ref().unwrap();
            assert!(output.starts_with("openspec/changes/archive/2026-12-23-add-login/"));
            assert!(root.join(output).is_file());
            assert!(suite.evidence.contains(output));
        }
    }

    #[tokio::test]
    async fn archive_failure_checkpoint_rebases_evidence_and_retry_finishes() {
        let dir = tempfile::tempdir().unwrap();
        write_archivable_results(dir.path());
        let calls = Arc::new(Mutex::new(0));
        let runner = drafting_runner_with_lifecycle(
            dir.path(),
            Vec::new(),
            Arc::new(ArchivingLifecycle {
                calls: calls.clone(),
                fail_first: true,
            }),
        );
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("suites ran\nunicron-verdict: ok")]);
        let mut ticket = ticket_in(Status::PrivacyComplianceEngineer);
        ticket.attach_test_results(
            unicron_core::read_test_results(dir.path(), "add-login").expect("fixture results"),
        );
        ticket.attach_intent_proof(unicron_core::test_support::passing_intent_proof(
            "add-login",
        ));
        let id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                id,
                Status::PrivacyComplianceEngineer,
            ))
            .await
            .unwrap();
        runner.run_once().await.unwrap();

        let failed = runner.repo().get(id).await.unwrap().unwrap();
        assert_eq!(failed.status, Status::PrivacyComplianceEngineer);
        assert_eq!(
            failed.lifecycle.as_ref().unwrap().error.as_deref(),
            Some("guidance failed")
        );
        assert_archived_suite_refs(&failed, dir.path());
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                id,
                Status::PrivacyComplianceEngineer,
            ))
            .await
            .unwrap();
        runner.run_once().await.unwrap();
        let done = runner.repo().get(id).await.unwrap().unwrap();
        assert_eq!(done.status, Status::Done);
        assert!(done.lifecycle.as_ref().unwrap().completed);
        assert_eq!(*calls.lock().unwrap(), 2);
        assert_archived_suite_refs(&done, dir.path());
    }

    struct ArchiveConflictRepo {
        inner: InMemoryTicketRepository,
        remaining: Mutex<u32>,
    }

    impl TicketRepository for ArchiveConflictRepo {
        async fn save(&self, ticket: &mut Ticket) -> Result<(), StorageError> {
            let conflict = {
                let mut remaining = self.remaining.lock().unwrap();
                if ticket.lifecycle.is_some() && *remaining > 0 {
                    *remaining -= 1;
                    true
                } else {
                    false
                }
            };
            if conflict {
                return Err(StorageError::Conflict(
                    "archive checkpoint contention".into(),
                ));
            }
            self.inner.save(ticket).await
        }
        async fn get(&self, id: TicketId) -> Result<Option<Ticket>, StorageError> {
            self.inner.get(id).await
        }
        async fn list(&self) -> Result<Vec<Ticket>, StorageError> {
            self.inner.list().await
        }
    }

    #[tokio::test]
    async fn archive_checkpoint_survives_save_conflicts_without_replaying_lifecycle() {
        for fail_first in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            write_archivable_results(dir.path());
            let calls = Arc::new(Mutex::new(0));
            let repo = ArchiveConflictRepo {
                inner: InMemoryTicketRepository::new(),
                remaining: Mutex::new(STEP_REAPPLIES + 2),
            };
            let runner = RoleRunner::new(
                InMemoryWorkQueue::new(),
                repo,
                StubSessionGateway::new(),
                CollectorFanout::new(),
                RoleModels::from_config(&config()).unwrap(),
                RunnerOptions {
                    factory_root: Some(dir.path().to_path_buf()),
                    proof_verifier: Some(fake_verified_proof),
                    lifecycle: Some(Arc::new(ArchivingLifecycle {
                        calls: calls.clone(),
                        fail_first,
                    })),
                    poll_interval: Duration::from_millis(10),
                    ..RunnerOptions::default()
                },
            );
            runner
                .gateway()
                .set_transcript(vec![assistant_entry("suites ran\nunicron-verdict: ok")]);
            let mut ticket = ticket_in(Status::PrivacyComplianceEngineer);
            ticket.attach_test_results(
                unicron_core::read_test_results(dir.path(), "add-login").expect("fixture results"),
            );
            ticket.attach_intent_proof(unicron_core::test_support::passing_intent_proof(
                "add-login",
            ));
            let id = ticket.id;
            runner.repo().save(&mut ticket).await.unwrap();
            runner
                .queue()
                .publish(WorkTrigger::for_status(
                    id,
                    Status::PrivacyComplianceEngineer,
                ))
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(3), runner.run_once())
                .await
                .unwrap()
                .unwrap();
            let saved = runner.repo().get(id).await.unwrap().unwrap();
            assert_eq!(
                saved.status,
                if fail_first {
                    Status::PrivacyComplianceEngineer
                } else {
                    Status::Done
                }
            );
            assert_eq!(saved.lifecycle.as_ref().unwrap().completed, !fail_first);
            assert_eq!(*calls.lock().unwrap(), 1);
            assert_archived_suite_refs(&saved, dir.path());
        }
    }

    #[tokio::test]
    async fn lifecycle_runs_only_after_other_dod_inputs_pass() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls = Arc::new(Mutex::new(0usize));
        let lifecycle = Arc::new(RecordingLifecycle {
            calls: calls.clone(),
            outcome: LifecycleOutcome::Completed,
        });
        // No DoD test-results inputs: the inputs other than lifecycle are
        // incomplete, so the lifecycle port must not be invoked.
        let runner = drafting_runner_with_lifecycle(dir.path(), Vec::new(), lifecycle);
        runner.gateway().set_transcript(vec![assistant_entry(
            "verification incomplete\nunicron-verdict: ok",
        )]);
        let mut ticket = ticket_in(Status::PrivacyComplianceEngineer);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::PrivacyComplianceEngineer,
            ))
            .await
            .unwrap();
        runner.run_once().await.unwrap();
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::PrivacyComplianceEngineer);
        assert_eq!(*calls.lock().unwrap(), 0);
        assert!(saved.lifecycle.is_none());
        assert!(
            runner.gateway().inner.requests().is_empty(),
            "prerequisites failing before the final-status step open no privacy session"
        );
        assert!(
            runner.gateway().inner.prompts().is_empty(),
            "prerequisites failing before the final-status step deliver no privacy prompt"
        );
        assert_eq!(saved.consecutive_failures, 1);
    }

    #[tokio::test]
    async fn failed_lifecycle_refuses_done_and_records_failed_step_and_report() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls = Arc::new(Mutex::new(0usize));
        let lifecycle = Arc::new(RecordingLifecycle {
            calls: calls.clone(),
            outcome: LifecycleOutcome::Error("openspec archive exited 1".to_string()),
        });
        seed_passing_test_results(dir.path());
        let runner = drafting_runner_with_lifecycle(dir.path(), Vec::new(), lifecycle);
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("final check\nunicron-verdict: ok")]);
        let mut ticket = final_status_ticket();
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::PrivacyComplianceEngineer,
            ))
            .await
            .unwrap();
        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(*calls.lock().unwrap(), 1);
        assert_eq!(
            saved.status,
            Status::PrivacyComplianceEngineer,
            "failed lifecycle refuses Done"
        );
        let report = saved
            .lifecycle
            .as_ref()
            .expect("lifecycle failure recorded");
        assert!(!report.completed);
        assert_eq!(report.error.as_deref(), Some("openspec archive exited 1"));
        let refusal = saved
            .latest_gate_result(GateKind::DefinitionOfDone)
            .expect("DoD refusal recorded");
        assert!(!refusal.approved);
        assert!(
            refusal
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("project lifecycle")),
            "{:?}",
            refusal.unmet_criteria
        );
        assert_eq!(saved.consecutive_failures, 1);
        assert!(saved.failure_history.iter().any(|failure| {
            failure.summary.contains("definition-of-done gate refused")
                && failure.summary.contains("openspec archive exited 1")
        }));
    }

    #[tokio::test]
    async fn returned_failed_lifecycle_report_refuses_done() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls = Arc::new(Mutex::new(0usize));
        let lifecycle = Arc::new(RecordingLifecycle {
            calls: calls.clone(),
            outcome: LifecycleOutcome::FailedReport("archive directory missing".to_string()),
        });
        seed_passing_test_results(dir.path());
        let runner = drafting_runner_with_lifecycle(dir.path(), Vec::new(), lifecycle);
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("final check\nunicron-verdict: ok")]);
        let mut ticket = final_status_ticket();
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::PrivacyComplianceEngineer,
            ))
            .await
            .unwrap();
        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(*calls.lock().unwrap(), 1);
        assert_eq!(saved.status, Status::PrivacyComplianceEngineer);
        let report = saved.lifecycle.as_ref().expect("failed report recorded");
        assert!(!report.completed);
        assert_eq!(report.error.as_deref(), Some("archive directory missing"));
    }

    #[tokio::test]
    async fn completed_lifecycle_report_reaches_done_and_is_recorded() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls = Arc::new(Mutex::new(0usize));
        let lifecycle = Arc::new(RecordingLifecycle {
            calls: calls.clone(),
            outcome: LifecycleOutcome::Completed,
        });
        seed_passing_test_results(dir.path());
        let runner = drafting_runner_with_lifecycle(dir.path(), Vec::new(), lifecycle);
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("final check\nunicron-verdict: ok")]);
        let mut ticket = final_status_ticket();
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::PrivacyComplianceEngineer,
            ))
            .await
            .unwrap();
        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(*calls.lock().unwrap(), 1);
        assert_eq!(saved.status, Status::Done);
        let report = saved
            .lifecycle
            .as_ref()
            .expect("completed lifecycle recorded");
        assert!(report.completed);
        assert_eq!(report.change_id, "add-login");
        assert!(report.archived);
        assert!(report.committed);
    }

    #[tokio::test]
    async fn persisting_done_wakes_next_ordered_ticket_via_completion_hook() {
        struct RecordingDoneWake {
            seen: Arc<Mutex<Vec<(TicketId, Status)>>>,
        }
        impl DoneWake for RecordingDoneWake {
            fn wake_next<'a>(&'a self, ticket: &'a Ticket) -> BoxFuture<'a, Result<(), String>> {
                self.seen.lock().unwrap().push((ticket.id, ticket.status));
                Box::pin(async { Ok(()) })
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let calls = Arc::new(Mutex::new(0usize));
        let lifecycle = Arc::new(RecordingLifecycle {
            calls: calls.clone(),
            outcome: LifecycleOutcome::Completed,
        });
        let seen = Arc::new(Mutex::new(Vec::new()));
        seed_passing_test_results(dir.path());
        let root = dir.path().to_path_buf();
        let runner = RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            DraftingGateway {
                inner: StubSessionGateway::new(),
                root: root.clone(),
                drafts: Vec::new(),
            },
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                factory_root: Some(root),
                proof_verifier: Some(fake_verified_proof),
                lifecycle: Some(lifecycle),
                done_wake: Some(Arc::new(RecordingDoneWake { seen: seen.clone() })),
                ..RunnerOptions::default()
            },
        );
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("final check\nunicron-verdict: ok")]);
        let mut ticket = final_status_ticket();
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::PrivacyComplianceEngineer,
            ))
            .await
            .unwrap();
        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Done);
        let seen = seen.lock().unwrap();
        assert_eq!(
            seen.as_slice(),
            &[(ticket_id, Status::Done)],
            "the completion hook runs once after the Done save"
        );
    }

    #[tokio::test]
    async fn already_completed_lifecycle_is_not_replayed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls = Arc::new(Mutex::new(0usize));
        let lifecycle = Arc::new(RecordingLifecycle {
            calls: calls.clone(),
            outcome: LifecycleOutcome::Completed,
        });
        seed_passing_test_results(dir.path());
        let runner = drafting_runner_with_lifecycle(dir.path(), Vec::new(), lifecycle);
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("final check\nunicron-verdict: ok")]);
        let mut ticket = final_status_ticket();
        ticket.record_lifecycle(unicron_core::test_support::passing_lifecycle("add-login"));
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::PrivacyComplianceEngineer,
            ))
            .await
            .unwrap();
        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(*calls.lock().unwrap(), 0, "completed lifecycle is reused");
        assert_eq!(saved.status, Status::Done);
    }

    #[tokio::test]
    async fn final_status_retry_refreshes_repaired_verifier_inputs() {
        let dir = tempfile::tempdir().expect("tempdir");
        seed_passing_test_results(dir.path());
        std::fs::write(dir.path().join("verify-here.marker"), "repaired").unwrap();
        let runner = drafting_runner_with_proof_hook(dir.path(), Vec::new(), marker_verified_proof);
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("final check\nunicron-verdict: ok")]);
        let mut ticket = ticket_in(Status::PrivacyComplianceEngineer);
        ticket.attach_intent_proof(IntentProofResult::failed(
            "add-login",
            "stale proof failure",
        ));
        assert!(ticket.test_results.is_none());
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::PrivacyComplianceEngineer,
            ))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        let results = saved
            .test_results
            .as_ref()
            .expect("final-status handoff refreshed results from disk");
        assert!(results.unit.as_ref().expect("unit").passed);
        assert!(results.integration.as_ref().expect("integration").passed);
        assert_eq!(results.unit.as_ref().unwrap().summary, "42 passed");
        assert!(
            saved
                .intent_proof
                .as_ref()
                .is_some_and(|proof| proof.verified),
            "repaired proof is re-verified at final handoff"
        );
        assert!(
            saved
                .lifecycle
                .as_ref()
                .is_some_and(|report| report.completed),
            "lifecycle sees refreshed inputs and completes"
        );
        assert_eq!(saved.status, Status::Done);
        assert_eq!(saved.consecutive_failures, 0);
    }

    #[tokio::test]
    async fn final_handoff_missing_or_malformed_results_clears_stale_results_and_refuses_done() {
        for malformed in [false, true] {
            let dir = tempfile::tempdir().expect("tempdir");
            let calls = Arc::new(Mutex::new(0usize));
            let lifecycle = Arc::new(RecordingLifecycle {
                calls: calls.clone(),
                outcome: LifecycleOutcome::Completed,
            });
            if malformed {
                let change = dir.path().join("openspec/changes/add-login");
                std::fs::create_dir_all(&change).unwrap();
                std::fs::write(change.join("test-results.json"), "{not json").unwrap();
            }
            let runner = drafting_runner_with_lifecycle(dir.path(), Vec::new(), lifecycle);
            runner
                .gateway()
                .set_transcript(vec![assistant_entry("final check\nunicron-verdict: ok")]);
            let mut ticket = final_status_ticket();
            assert!(ticket.test_results.is_some());
            let ticket_id = ticket.id;
            runner.repo().save(&mut ticket).await.unwrap();
            runner
                .queue()
                .publish(WorkTrigger::for_status(
                    ticket_id,
                    Status::PrivacyComplianceEngineer,
                ))
                .await
                .unwrap();

            runner.run_once().await.unwrap();

            let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
            assert!(
                saved.test_results.is_none(),
                "stale attached results cleared (malformed={malformed})"
            );
            assert_eq!(
                *calls.lock().unwrap(),
                0,
                "lifecycle must not run when refreshed DoD inputs fail"
            );
            assert_eq!(saved.status, Status::PrivacyComplianceEngineer);
            assert_eq!(saved.consecutive_failures, 1);
            let refused = saved
                .latest_gate_result(GateKind::DefinitionOfDone)
                .expect("DoD refusal recorded");
            assert!(!refused.approved);
            assert!(
                refused
                    .unmet_criteria
                    .iter()
                    .any(|criterion| criterion.contains("test results")),
                "{:?}",
                refused.unmet_criteria
            );
            assert!(
                saved
                    .failure_history
                    .iter()
                    .any(|failure| failure.summary.contains("definition-of-done gate refused")),
                "{:?}",
                saved.failure_history
            );
        }
    }

    #[tokio::test]
    async fn non_verifier_steps_never_run_the_project_lifecycle() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls = Arc::new(Mutex::new(0usize));
        let lifecycle = Arc::new(RecordingLifecycle {
            calls: calls.clone(),
            outcome: LifecycleOutcome::Completed,
        });
        let runner = RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                factory_root: Some(dir.path().to_path_buf()),
                proof_verifier: Some(fake_verified_proof),
                lifecycle: Some(lifecycle),
                ..RunnerOptions::default()
            },
        );
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("done\nunicron-verdict: ok")]);
        let mut ticket = ticket_in(Status::Implementing);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();
        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::FrontendEngineer);
        assert_eq!(*calls.lock().unwrap(), 0);
        assert!(saved.lifecycle.is_none());
    }

    #[test]
    fn step_asks_cover_verification_plan_statuses_and_lifecycle_ownership() {
        let proposed = step_ask(Status::Proposed, ActorRole::Gatekeeper, Some("add-login"));
        assert!(proposed.contains("verification-plan.json"), "{proposed}");
        assert!(
            proposed.contains("environment-preflight.json"),
            "{proposed}"
        );
        assert!(proposed.contains("failed naming the blocker"), "{proposed}");
        assert!(proposed.contains("wasm32-unknown-unknown"), "{proposed}");
        assert!(
            proposed.contains("\"unit\""),
            "exact schema in gatekeeper ask: {proposed}"
        );
        assert!(
            proposed.contains("\"test_paths\""),
            "snake_case test_paths: {proposed}"
        );
        assert!(
            proposed.contains("\"evidence\""),
            "string evidence: {proposed}"
        );
        assert!(
            proposed.contains("\"environment\":\"<plain-string"),
            "string environment: {proposed}"
        );
        assert!(
            proposed.contains("testPaths/capabilityEvidence"),
            "alias warning: {proposed}"
        );
        assert!(
            proposed.contains("omit e2e") && proposed.contains("not applicable"),
            "optional e2e guidance: {proposed}"
        );

        let idea = step_ask(Status::Idea, ActorRole::Planner, Some("add-login"));
        assert!(
            idea.contains("openspec/changes/add-login/verification-plan.json"),
            "{idea}"
        );
        assert!(idea.contains("runnable"), "{idea}");
        assert!(idea.contains("repository-relative test paths"), "{idea}");
        assert!(
            idea.contains("\"integration\""),
            "exact schema in planner ask: {idea}"
        );
        assert!(idea.contains("\"environment\":\"<plain-string"), "{idea}");
        let no_change = step_ask(Status::Idea, ActorRole::Planner, None);
        assert!(no_change.contains("verification-plan.json"), "{no_change}");
        assert!(!no_change.contains("openspec/changes/"), "{no_change}");
        assert!(no_change.contains("\"test_paths\""), "{no_change}");

        let ready = step_ask(Status::Ready, ActorRole::Implementer, Some("add-login"));
        assert!(ready.contains("verification plan"), "{ready}");
        assert!(ready.contains("canonical environment preflight"), "{ready}");
        assert!(
            ready.contains("repeatable unit, integration, and host harness tests"),
            "{ready}"
        );
        assert!(
            ready.contains("You own core/backend/domain logic"),
            "{ready}"
        );
        let implementing = step_ask(
            Status::Implementing,
            ActorRole::Implementer,
            Some("add-login"),
        );
        assert!(
            implementing.contains("repeatable unit and integration"),
            "{implementing}"
        );
        assert!(implementing.contains("never use /tmp"), "{implementing}");
        assert!(
            implementing.contains("minimal boundary stubs needed by core tests are allowed"),
            "{implementing}"
        );
        let verifying = step_ask(Status::Verifying, ActorRole::Verifier, Some("add-login"));
        assert!(verifying.contains("honest suite statuses"), "{verifying}");
        assert!(
            verifying.contains("do not archive or commit yourself"),
            "{verifying}"
        );
    }

    #[test]
    fn specialist_step_asks_name_concrete_deliverables_in_the_change_or_repository() {
        let expected = [
            (
                Status::UxResearcher,
                ActorRole::UxResearcher,
                "ux-research.md",
                "provenance",
            ),
            (
                Status::ProductDesigner,
                ActorRole::ProductDesigner,
                "product-design.md",
                "accessibility",
            ),
            (
                Status::FrontendEngineer,
                ActorRole::FrontendEngineer,
                "evidence/frontend.md",
                "browser E2E tests",
            ),
            (
                Status::DataEngineer,
                ActorRole::DataEngineer,
                "evidence/data.md",
                "dataset contracts",
            ),
            (
                Status::AiMlEngineer,
                ActorRole::AiMlEngineer,
                "evidence/ai-ml.md",
                "evaluations",
            ),
            (
                Status::PlatformEngineer,
                ActorRole::PlatformEngineer,
                "evidence/platform.md",
                "golden paths",
            ),
            (
                Status::SecurityEngineer,
                ActorRole::SecurityEngineer,
                "security.md",
                "threat model",
            ),
            (
                Status::TechnicalWriter,
                ActorRole::TechnicalWriter,
                "docs.md",
                "runbooks",
            ),
            (
                Status::DevopsReleaseEngineer,
                ActorRole::DevopsReleaseEngineer,
                "release.md",
                "reversal and rollback plan",
            ),
            (
                Status::SiteReliabilityEngineer,
                ActorRole::SiteReliabilityEngineer,
                "reliability.md",
                "telemetry",
            ),
            (
                Status::SupportEngineer,
                ActorRole::SupportEngineer,
                "support.md",
                "defect reports",
            ),
            (
                Status::PrivacyComplianceEngineer,
                ActorRole::PrivacyComplianceEngineer,
                "privacy-compliance.md",
                "obligation register",
            ),
        ];
        for (status, role, artifact, deliverable) in expected {
            assert_eq!(status.default_role(), Some(role));
            let linked = step_ask(status, role, Some("add-login"));
            assert!(
                linked.contains("openspec/changes/add-login/"),
                "{status}: linked ask names the change directory: {linked}"
            );
            assert!(
                linked.contains(artifact),
                "{status}: linked ask names {artifact}: {linked}"
            );
            assert!(
                linked.contains(deliverable),
                "{status}: linked ask names {deliverable}: {linked}"
            );
            assert!(linked.contains("never use `/tmp`"), "{linked}");
            let unlinked = step_ask(status, role, None);
            assert!(
                unlinked.contains("repository docs/evidence"),
                "{status}: unlinked ask names repository docs/evidence: {unlinked}"
            );
            assert!(unlinked.contains(artifact), "{status}: {unlinked}");
            assert!(unlinked.contains("never use `/tmp`"), "{unlinked}");
            assert!(!unlinked.contains("openspec/changes/"), "{unlinked}");
            for ask in [&linked, &unlinked] {
                assert!(
                    ask.contains("actual risk and blast radius"),
                    "{status}: proportionality guidance missing: {ask}"
                );
                assert!(
                    ask.contains("avoid duplicating"),
                    "{status}: non-duplication guidance missing: {ask}"
                );
                assert!(
                    ask.contains("paths that will move on archive"),
                    "{status}: stable-reference guidance missing: {ask}"
                );
                assert!(
                    !ask.contains("unicron-verdict: not-needed"),
                    "{status}: task ask must not advertise a not-needed verdict: {ask}"
                );
            }
            if status == Status::TechnicalWriter {
                for ask in [&linked, &unlinked] {
                    assert!(
                        ask.contains("openspec/specs/<capability>/spec.md"),
                        "technical writer must link stable main specs: {ask}"
                    );
                    assert!(
                        ask.contains("remove TBD placeholders and volatile git metadata"),
                        "technical writer must avoid TBD/volatile docs: {ask}"
                    );
                    assert!(
                        ask.contains("`openspec/config.yaml` context current"),
                        "technical writer must maintain project context: {ask}"
                    );
                }
            }
            if is_post_verification_status(status) {
                for ask in [&linked, &unlinked] {
                    assert!(
                        ask.contains(POST_VERIFICATION_RESTRICTION),
                        "{status}: post-verification restriction missing: {ask}"
                    );
                    assert!(
                        ask.contains(
                            "records, specifications, plans, documentation, and evidence only"
                        ),
                        "{status}: post-verification artifact-only framing missing: {ask}"
                    );
                    assert!(
                        ask.contains(
                            "never modify application implementation, tests, runtime configuration, or verification artifacts"
                        ),
                        "{status}: post-verification code/test/config ban missing: {ask}"
                    );
                }
            } else {
                assert!(
                    !linked.contains(POST_VERIFICATION_RESTRICTION),
                    "{status}: earlier-role ask must remain unchanged: {linked}"
                );
            }
        }
    }

    #[test]
    fn post_verification_step_asks_name_concrete_artifacts_and_forbid_code_changes() {
        let expected = [
            (
                Status::DevopsReleaseEngineer,
                "release.md",
                [
                    "release record",
                    "pipeline",
                    "environment promotion",
                    "reversal and rollback plan",
                ]
                .as_slice(),
            ),
            (
                Status::SiteReliabilityEngineer,
                "reliability.md",
                [
                    "SLOs",
                    "error-budget policy",
                    "runbooks",
                    "telemetry",
                    "readiness",
                ]
                .as_slice(),
            ),
            (
                Status::SupportEngineer,
                "support.md",
                [
                    "triage notes",
                    "reproduction steps",
                    "defect reports",
                    "knowledge-base",
                ]
                .as_slice(),
            ),
            (
                Status::PrivacyComplianceEngineer,
                "privacy-compliance.md",
                [
                    "obligation register",
                    "data-classification",
                    "consent-flow requirements and specifications",
                    "audit evidence",
                ]
                .as_slice(),
            ),
        ];
        for (status, artifact, required) in expected {
            let role = status.default_role().expect("post-verification role");
            let ask = step_ask(status, role, Some("add-login"));
            assert_eq!(status.default_role(), Some(role));
            assert!(
                ask.contains(&format!("openspec/changes/add-login/{artifact}")),
                "{status}: missing concrete change-dir artifact: {ask}"
            );
            for phrase in required {
                assert!(
                    ask.contains(phrase),
                    "{status}: missing deliverable `{phrase}`: {ask}"
                );
            }
            assert!(
                ask.contains(
                    "never modify application implementation, tests, runtime configuration, or verification artifacts"
                ),
                "{status}: missing post-verification restriction: {ask}"
            );
            assert!(
                ask.contains("test-results.json")
                    && ask.contains("intent-proof.json")
                    && ask.contains("verification-plan.json")
                    && ask.contains("proofs/")
                    && ask.contains("evidence/built_code.rs")
                    && ask.contains("evidence/test_code.rs"),
                "{status}: protected verification artifacts not named: {ask}"
            );
            assert!(
                ask.contains("after verification"),
                "{status}: restriction must apply after verification: {ask}"
            );
        }
        let privacy = step_ask(
            Status::PrivacyComplianceEngineer,
            ActorRole::PrivacyComplianceEngineer,
            Some("add-login"),
        );
        assert!(
            privacy.contains("do not implement consent-handling code"),
            "{privacy}"
        );
        let devops = step_ask(
            Status::DevopsReleaseEngineer,
            ActorRole::DevopsReleaseEngineer,
            Some("add-login"),
        );
        assert!(
            !devops.contains("implement the deployment and release pipeline"),
            "{devops}"
        );
    }

    #[test]
    fn is_post_verification_status_matches_only_the_four_post_verifying_statuses() {
        for status in [
            Status::DevopsReleaseEngineer,
            Status::SiteReliabilityEngineer,
            Status::SupportEngineer,
            Status::PrivacyComplianceEngineer,
        ] {
            assert!(is_post_verification_status(status), "{status}");
        }
        for status in [
            Status::Idea,
            Status::Verifying,
            Status::TechnicalWriter,
            Status::SecurityEngineer,
            Status::Implementing,
            Status::Done,
        ] {
            assert!(!is_post_verification_status(status), "{status}");
        }
    }

    #[test]
    fn post_verification_allowed_path_rules_cover_docs_change_artifacts_and_protected_files() {
        assert!(post_verification_change_allowed("README.md", None));
        assert!(post_verification_change_allowed("docs/runbook.md", None));
        assert!(post_verification_change_allowed(
            "docs/runbook.md",
            Some("add-login")
        ));
        assert!(!post_verification_change_allowed("src/lib.rs", None));
        assert!(!post_verification_change_allowed("Cargo.toml", None));
        assert!(!post_verification_change_allowed("tests/flow.rs", None));
        assert!(!post_verification_change_allowed("config/app.yaml", None));
        assert!(!post_verification_change_allowed(
            "src/lib.rs",
            Some("add-login")
        ));
        assert!(post_verification_change_allowed(
            "openspec/changes/add-login/release.md",
            Some("add-login")
        ));
        assert!(post_verification_change_allowed(
            "openspec/changes/add-login/evidence/unit.log",
            Some("add-login")
        ));
        assert!(post_verification_change_allowed(
            "openspec/changes/archive/2026-12-27-add-login/release.md",
            Some("add-login")
        ));
        assert!(post_verification_change_allowed(
            "openspec/changes/archive/2026-12-27-add-login/evidence/unit.log",
            Some("add-login")
        ));
        for protected in [
            "openspec/changes/add-login/test-results.json",
            "openspec/changes/add-login/intent-proof.json",
            "openspec/changes/add-login/verification-plan.json",
            "openspec/changes/add-login/proofs/IntentProofs.lean",
            "openspec/changes/add-login/proofs/README.md",
            "openspec/changes/add-login/evidence/built_code.rs",
            "openspec/changes/add-login/evidence/test_code.rs",
            "openspec/changes/archive/2026-12-27-add-login/test-results.json",
            "openspec/changes/archive/2026-12-27-add-login/intent-proof.json",
            "openspec/changes/archive/2026-12-27-add-login/verification-plan.json",
            "openspec/changes/archive/2026-12-27-add-login/proofs/IntentProofs.lean",
            "openspec/changes/archive/2026-12-27-add-login/evidence/built_code.rs",
            "openspec/changes/archive/2026-12-27-add-login/evidence/test_code.rs",
        ] {
            assert!(
                !post_verification_change_allowed(protected, Some("add-login")),
                "{protected}"
            );
        }
        // A dated archive of another change is still outside the linked
        // change's allowance for non-markdown artifacts.
        assert!(!post_verification_change_allowed(
            "openspec/changes/archive/2026-12-27-other-change/evidence/unit.log",
            Some("add-login")
        ));
        // Other changes' non-markdown artifacts are outside the linked change
        // allowance.
        assert!(!post_verification_change_allowed(
            "openspec/changes/other-change/test-results.json",
            Some("add-login")
        ));
        assert!(!post_verification_change_allowed(
            "openspec/changes/other-change/evidence/unit.log",
            Some("add-login")
        ));
        // Without a linked change id only markdown changes are allowed, even
        // under a change directory.
        assert!(post_verification_change_allowed(
            "openspec/changes/add-login/release.md",
            None
        ));
        assert!(!post_verification_change_allowed(
            "openspec/changes/add-login/evidence/unit.log",
            None
        ));
    }

    #[test]
    fn post_verification_snapshot_hashes_regular_files_and_skips_excluded_or_missing_roots() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::write(root.join("docs/readme.md"), "# docs").unwrap();
        for excluded in [
            ".git",
            ".codegraph",
            ".unicron",
            "target",
            "node_modules",
            ".venv",
            "__pycache__",
            "dist",
            "coverage",
            ".next",
            ".turbo",
        ] {
            let path = root.join(excluded);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("ignored.txt"), "ignored").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("src/main.rs"), root.join("link.rs")).unwrap();

        let first = snapshot_project_files(root).expect("snapshot");
        assert!(first.contains_key("src/main.rs"), "{first:?}");
        assert!(first.contains_key("docs/readme.md"), "{first:?}");
        assert!(
            first.keys().all(|path| {
                !path.starts_with(".git/")
                    && !path.starts_with("target/")
                    && !path.starts_with("node_modules/")
                    && !path.starts_with(".codegraph/")
                    && !path.starts_with(".unicron/")
                    && !path.starts_with("dist/")
                    && !path.starts_with("coverage/")
            }),
            "{first:?}"
        );
        assert!(!first.contains_key("link.rs"), "{first:?}");
        assert_eq!(first["src/main.rs"].len(), 64, "{first:?}");

        std::fs::write(root.join("src/main.rs"), "fn main() { changed }").unwrap();
        let second = snapshot_project_files(root).expect("snapshot");
        assert_ne!(first["src/main.rs"], second["src/main.rs"]);

        assert!(snapshot_project_files(&root.join("missing")).is_none());
        let file_root = root.join("src/main.rs");
        assert!(snapshot_project_files(&file_root).is_none());
    }

    #[test]
    fn post_verification_violations_flag_protected_source_test_and_config_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let write = |relative: &str, content: &str| {
            let path = root.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, content).unwrap();
        };
        write("docs/old.md", "old docs");
        write("openspec/changes/add-login/intent-proof.json", "{}");
        write("openspec/changes/add-login/release.md", "old release");
        write("openspec/changes/add-login/test-results.json", "{}");
        write("openspec/changes/add-login/evidence/built_code.rs", "old");
        write("openspec/changes/add-login/evidence/unit.log", "old log");
        write("src/main.rs", "old main");
        write("src/removed.rs", "removed");
        write("tests/unit.rs", "old test");
        write("Cargo.toml", "[package]");
        let before = snapshot_project_files(root).expect("before snapshot");

        // Allowed: markdown docs, linked-change markdown and non-protected
        // evidence logs.
        write("docs/note.md", "new docs");
        write("openspec/changes/add-login/release.md", "new release");
        write("openspec/changes/add-login/evidence/unit.log", "new log");
        write("openspec/changes/other-change/release.md", "other docs");

        // Violations: protected verification artifacts, source/test/config
        // files, and non-markdown artifacts outside the linked change.
        std::fs::remove_file(root.join("openspec/changes/add-login/intent-proof.json")).unwrap();
        write(
            "openspec/changes/add-login/test-results.json",
            "{\"changed\":true}",
        );
        write("openspec/changes/add-login/evidence/built_code.rs", "new");
        write("openspec/changes/add-login/evidence/test_code.rs", "new");
        write(
            "openspec/changes/add-login/proofs/IntentProofs.lean",
            "theorem",
        );
        write("openspec/changes/other-change/test-results.json", "{}");
        write("src/main.rs", "changed main");
        std::fs::remove_file(root.join("src/removed.rs")).unwrap();
        write("src/new.rs", "new source");
        write("tests/unit.rs", "changed test");
        write("Cargo.toml", "[workspace]");
        let after = snapshot_project_files(root).expect("after snapshot");

        let violations = post_verification_violations(&before, &after, Some("add-login"));
        let mut expected = vec![
            "added: openspec/changes/add-login/evidence/test_code.rs".to_string(),
            "added: openspec/changes/add-login/proofs/IntentProofs.lean".to_string(),
            "added: openspec/changes/other-change/test-results.json".to_string(),
            "added: src/new.rs".to_string(),
            "modified: Cargo.toml".to_string(),
            "modified: openspec/changes/add-login/evidence/built_code.rs".to_string(),
            "modified: openspec/changes/add-login/test-results.json".to_string(),
            "modified: src/main.rs".to_string(),
            "modified: tests/unit.rs".to_string(),
            "removed: openspec/changes/add-login/intent-proof.json".to_string(),
            "removed: src/removed.rs".to_string(),
        ];
        expected.sort();
        assert_eq!(violations, expected, "{violations:?}");
        assert!(
            violations.windows(2).all(|pair| pair[0] <= pair[1]),
            "violations are deterministically sorted: {violations:?}"
        );

        // Without a linked change id, the linked change's non-markdown
        // evidence log is also disallowed.
        let mut unlinked_expected = expected;
        unlinked_expected
            .push("modified: openspec/changes/add-login/evidence/unit.log".to_string());
        unlinked_expected.sort();
        let unlinked = post_verification_violations(&before, &after, None);
        assert_eq!(unlinked, unlinked_expected, "{unlinked:?}");
    }

    #[tokio::test]
    async fn post_verification_protected_file_change_fails_the_step_without_advance() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runner = writing_runner(
            dir.path(),
            vec![(
                "src/protected.rs".to_string(),
                "pub fn changed() {}".to_string(),
            )],
        );
        runner.gateway().set_transcript(vec![assistant_entry(
            "release prepared\nunicron-verdict: ok",
        )]);
        let mut ticket = ticket_in(Status::DevopsReleaseEngineer);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::DevopsReleaseEngineer,
            ))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::DevopsReleaseEngineer);
        assert_eq!(saved.consecutive_failures, 1);
        let failure = saved
            .failure_history
            .iter()
            .find(|failure| failure.summary.contains("post-verification"))
            .expect("post-verification failure recorded");
        assert!(
            failure.summary.contains("post-verification")
                && failure
                    .summary
                    .contains("reverification is required before handoff")
                && failure.summary.contains("src/protected.rs"),
            "{}",
            failure.summary
        );
        assert!(
            failure
                .evidence
                .contains(&"added: src/protected.rs".to_string()),
            "{:?}",
            failure.evidence
        );
        let audit = saved
            .events
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                EventKind::BestPracticesAudit { audit } => Some(audit),
                _ => None,
            })
            .expect("audit recorded");
        assert_eq!(audit.outcome, StepOutcome::Failed);
        assert_eq!(
            audit.failure_stage.as_deref(),
            Some("post_verification_change")
        );
        assert!(
            runner.queue().receive().await.unwrap().is_none(),
            "failed post-verification step delegates nothing"
        );
    }

    #[tokio::test]
    async fn post_verification_allowed_markdown_and_change_artifacts_advance_normally() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runner = writing_runner(
            dir.path(),
            vec![
                (
                    "openspec/changes/add-login/release.md".to_string(),
                    "release record".to_string(),
                ),
                ("docs/note.md".to_string(), "documentation note".to_string()),
            ],
        );
        runner.gateway().set_transcript(vec![assistant_entry(
            "release documented\nunicron-verdict: ok",
        )]);
        let mut ticket = ticket_in(Status::DevopsReleaseEngineer);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::DevopsReleaseEngineer,
            ))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::SiteReliabilityEngineer);
        assert_eq!(saved.consecutive_failures, 0);
        let activity: Vec<_> = saved.agent_activity().collect();
        assert!(matches!(
            &activity[0].kind,
            EventKind::AgentAction {
                action,
                outcome: ActionOutcome::Succeeded,
            } if action == "engineer release"
        ));
        let audit = saved
            .events
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                EventKind::BestPracticesAudit { audit } => Some(audit),
                _ => None,
            })
            .expect("audit recorded");
        assert_eq!(audit.outcome, StepOutcome::Completed);
        assert_eq!(audit.failure_stage, None);
    }

    #[test]
    fn cloned_runner_options_share_project_step_locks() {
        let options = RunnerOptions::default();
        let cloned = options.clone();
        assert!(
            Arc::ptr_eq(&options.step_locks, &cloned.step_locks),
            "cloned options must share the same Arc<ProjectStepLocks>"
        );
    }

    #[tokio::test]
    async fn ticket_locks_allow_different_tickets_concurrently_and_serialize_same_ticket() {
        let locks = Arc::new(ProjectStepLocks::new());
        let id_a = Ticket::new("ticket a").id;
        let id_b = Ticket::new("ticket b").id;
        assert_ne!(id_a, id_b);
        let guard_a = locks.lock_ticket(id_a).await;
        let guard_b = tokio::time::timeout(Duration::from_millis(200), locks.lock_ticket(id_b))
            .await
            .expect("a different ticket acquires its ticket lock without waiting");

        let waiting_locks = Arc::clone(&locks);
        let waiting_same = tokio::spawn(async move { waiting_locks.lock_ticket(id_a).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !waiting_same.is_finished(),
            "a duplicate acquisition for the held ticket waits"
        );
        drop(guard_a);
        let _guard_a_again = tokio::time::timeout(Duration::from_secs(2), waiting_same)
            .await
            .expect("same-ticket waiter acquires after release")
            .expect("waiter task");
        drop(guard_b);
    }

    #[tokio::test]
    async fn duplicate_triggers_for_same_ticket_serialize_and_second_skips_stale() {
        let dir = tempfile::tempdir().expect("tempdir");
        let gateway = BlockingDraftingGateway::new(
            dir.path(),
            vec![("planner-draft".to_string(), draft_files())],
        );
        gateway.set_transcript(vec![assistant_entry(
            "drafted the proposal\nunicron-verdict: ok: planner-draft",
        )]);
        let runner = Arc::new(RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            gateway,
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                factory_root: Some(dir.path().to_path_buf()),
                proof_verifier: Some(fake_verified_proof),
                lifecycle: passing_lifecycle_option(),
                ..RunnerOptions::default()
            },
        ));
        let mut ticket = Ticket::new("a raw idea");
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        for _ in 0..2 {
            runner
                .queue()
                .publish(WorkTrigger::for_status(ticket_id, Status::Idea))
                .await
                .unwrap();
        }

        let first_runner = Arc::clone(&runner);
        let first = tokio::spawn(async move { first_runner.run_once().await });
        tokio::time::timeout(Duration::from_secs(3), runner.gateway().wait_started())
            .await
            .expect("first trigger reaches its blocked step");

        let second_runner = Arc::clone(&runner);
        let mut second = tokio::spawn(async move { second_runner.run_once().await });
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut second)
                .await
                .is_err(),
            "duplicate trigger must wait for the per-ticket lock"
        );
        assert_eq!(
            runner.gateway().requests().len(),
            1,
            "waiting duplicate must not open a second planner session"
        );
        assert!(
            !first.is_finished(),
            "first trigger remains blocked mid-step"
        );

        runner.gateway().release();
        let first_result = tokio::time::timeout(Duration::from_secs(3), first)
            .await
            .expect("first trigger finishes after release")
            .expect("first task");
        assert!(first_result.expect("first run_once succeeds"));

        let second_result = tokio::time::timeout(Duration::from_secs(3), second)
            .await
            .expect("second trigger finishes after first releases the ticket lock")
            .expect("second task");
        assert!(second_result.expect("second run_once succeeds"));

        assert_eq!(
            runner.gateway().requests().len(),
            1,
            "stale duplicate opens no second session"
        );
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::UxResearcher);
        assert_eq!(
            saved.agent_activity().count(),
            1,
            "only the first planner step ran for the ticket"
        );
    }

    #[test]
    fn project_step_locks_are_exclusive_and_reusable_after_release() {
        let dir = tempfile::tempdir().expect("tempdir");
        let locks = ProjectStepLocks::new();
        let first = locks
            .try_lock_project(dir.path())
            .expect("fresh project lock is free");
        assert!(
            locks.try_lock_project(dir.path()).is_none(),
            "second acquisition must be refused while held"
        );
        drop(first);
        assert!(
            locks.try_lock_project(dir.path()).is_some(),
            "lock becomes available after the in-flight step finishes"
        );
    }

    #[tokio::test]
    async fn busy_project_step_lock_queues_trigger_until_lock_is_free() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runner = test_runner_with_factory_root(Some(dir.path().to_path_buf()));
        let held = runner
            .step_locks
            .try_lock_project(dir.path())
            .expect("test acquires project lock");
        let mut ticket = ticket_in(Status::DevopsReleaseEngineer);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::DevopsReleaseEngineer,
            ))
            .await
            .unwrap();

        let processing = runner.run_once();
        tokio::pin!(processing);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut processing)
                .await
                .is_err(),
            "busy project lock must make the trigger wait instead of dropping it"
        );
        assert!(
            runner.gateway().requests().is_empty(),
            "waiting trigger must not open a session before the lock frees"
        );
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::DevopsReleaseEngineer);
        assert_eq!(saved.consecutive_failures, 0);
        assert!(
            !saved
                .events
                .iter()
                .any(|event| matches!(event.kind, EventKind::AgentAction { .. })),
            "queued trigger leaves the ticket untouched while waiting"
        );

        drop(held);
        runner.gateway().set_transcript(vec![assistant_entry(
            "release prepared\nunicron-verdict: ok",
        )]);
        let processed = tokio::time::timeout(Duration::from_secs(3), &mut processing)
            .await
            .expect("queued trigger resumes after the lock is free")
            .expect("run_once succeeds");
        assert!(processed);
        assert_eq!(
            runner.gateway().requests().len(),
            1,
            "queued trigger opens one session after the lock is free"
        );
    }

    #[tokio::test]
    async fn artifact_roles_share_the_project_lock_while_mutating_roles_wait() {
        let dir = tempfile::tempdir().expect("tempdir");
        let locks = Arc::new(ProjectStepLocks::new());
        let shared_a = locks.lock_project_shared(dir.path()).await;
        let shared_b = tokio::time::timeout(
            Duration::from_millis(200),
            locks.lock_project_shared(dir.path()),
        )
        .await
        .expect("second artifact reader acquires without waiting");
        assert!(
            locks.try_lock_project(dir.path()).is_none(),
            "an exclusive write is not available while shared readers hold the project"
        );
        let write_locks = Arc::clone(&locks);
        let root = dir.path().to_path_buf();
        let waiting_writer =
            tokio::spawn(async move { write_locks.lock_project_exclusive(&root).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !waiting_writer.is_finished(),
            "mutating writer waits for shared readers"
        );
        drop(shared_a);
        drop(shared_b);
        let _exclusive = tokio::time::timeout(Duration::from_secs(2), waiting_writer)
            .await
            .expect("writer acquires after readers drain")
            .expect("writer task");
        assert!(locks.try_lock_project(dir.path()).is_none());
    }

    #[tokio::test]
    async fn artifact_roles_share_project_lock_for_different_changes_but_serialize_same_change() {
        let dir = tempfile::tempdir().expect("tempdir");
        let locks = Arc::new(ProjectStepLocks::new());
        let first = locks.lock_artifact_step(dir.path(), "change-a").await;

        let same_change = locks.lock_artifact_step(dir.path(), "change-a");
        tokio::pin!(same_change);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut same_change)
                .await
                .is_err(),
            "same-change artifact steps must wait instead of overlapping"
        );
        let different_change = tokio::time::timeout(
            Duration::from_millis(250),
            locks.lock_artifact_step(dir.path(), "change-b"),
        )
        .await
        .expect("different-change artifact steps share the project lane concurrently");

        drop(first);
        let same = tokio::time::timeout(Duration::from_secs(2), same_change)
            .await
            .expect("same-change step proceeds once the first guard releases");
        drop(same);
        drop(different_change);

        let canonical = std::fs::canonicalize(dir.path()).expect("canonical tempdir");
        let cross_alias_scope = locks.lock_change_exclusive(&canonical, "change-a").await;
        let same_scope_via_alias = locks.lock_change_exclusive(dir.path(), "change-a");
        tokio::pin!(same_scope_via_alias);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut same_scope_via_alias)
                .await
                .is_err(),
            "canonical and alias paths share the same per-change lock"
        );
        drop(cross_alias_scope);
        tokio::time::timeout(Duration::from_secs(1), same_scope_via_alias)
            .await
            .expect("per-change lock reacquires after release");
    }

    #[tokio::test]
    async fn artifact_roles_share_project_lock_end_to_end_but_same_change_steps_serialize() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::sync::mpsc;

        struct BlockingArtifactGateway {
            inner: StubSessionGateway,
            roles: Mutex<HashMap<String, ActorRole>>,
            active: AtomicUsize,
            max_active: AtomicUsize,
            entered_tx: mpsc::UnboundedSender<()>,
            released_rx: watch::Receiver<bool>,
        }

        impl SessionGateway for BlockingArtifactGateway {
            async fn open(&self, request: SessionRequest) -> Result<SessionHandle, GatewayError> {
                let handle = self.inner.open(request.clone()).await?;
                self.roles
                    .lock()
                    .unwrap()
                    .insert(handle.session_id.clone(), request.role);
                Ok(handle)
            }

            async fn send_prompt_without_tools(
                &self,
                session_id: &str,
                prompt: String,
            ) -> Result<(), GatewayError> {
                let role = self.roles.lock().unwrap().get(session_id).copied();
                if role.is_some_and(role_uses_shared_project_lock) {
                    let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                    self.max_active.fetch_max(active, Ordering::SeqCst);
                    let _ = self.entered_tx.send(());
                    let mut released = self.released_rx.clone();
                    while !*released.borrow_and_update() {
                        if released.changed().await.is_err() {
                            break;
                        }
                    }
                    self.active.fetch_sub(1, Ordering::SeqCst);
                }
                self.inner
                    .send_prompt_without_tools(session_id, prompt)
                    .await
            }

            async fn send_prompt(
                &self,
                session_id: &str,
                prompt: String,
            ) -> Result<(), GatewayError> {
                self.inner.send_prompt(session_id, prompt).await
            }

            async fn switch_model(
                &self,
                session_id: &str,
                model: &str,
            ) -> Result<(), GatewayError> {
                self.inner.switch_model(session_id, model).await
            }

            async fn transcript(
                &self,
                session_id: &str,
            ) -> Result<Vec<TranscriptEntry>, GatewayError> {
                self.inner.transcript(session_id).await
            }

            async fn close(&self, session_id: &str) -> Result<(), GatewayError> {
                self.inner.close(session_id).await
            }
        }

        async fn exercise(same_change: bool) -> (usize, Vec<ActorRole>) {
            let dir = tempfile::tempdir().expect("tempdir");
            let (entered_tx, mut entered_rx) = mpsc::unbounded_channel();
            let (released_tx, released_rx) = watch::channel(false);
            let gateway = BlockingArtifactGateway {
                inner: StubSessionGateway::new(),
                roles: Mutex::new(HashMap::new()),
                active: AtomicUsize::new(0),
                max_active: AtomicUsize::new(0),
                entered_tx,
                released_rx,
            };
            let runner = Arc::new(RoleRunner::new(
                InMemoryWorkQueue::new(),
                InMemoryTicketRepository::new(),
                gateway,
                CollectorFanout::new(),
                RoleModels::from_config(&config()).expect("models resolve"),
                RunnerOptions {
                    factory_root: Some(dir.path().to_path_buf()),
                    proof_verifier: Some(fake_verified_proof),
                    lifecycle: passing_lifecycle_option(),
                    ..RunnerOptions::default()
                },
            ));
            let root = dir.path().to_string_lossy().into_owned();

            let mut planner = Ticket::new("planner ticket");
            planner.project = Some(root.clone());
            planner.openspec = Some(OpenSpecLink {
                change_id: "shared-change".to_string(),
                proposal: None,
                supplemental_docs: Vec::new(),
            });
            let planner_id = planner.id;
            runner.repo().save(&mut planner).await.unwrap();

            let mut gatekeeper = ticket_in(Status::Proposed);
            gatekeeper.project = Some(root);
            gatekeeper.openspec = Some(OpenSpecLink {
                change_id: if same_change {
                    "shared-change"
                } else {
                    "other-change"
                }
                .to_string(),
                proposal: Some("INVEST: add login".to_string()),
                supplemental_docs: Vec::new(),
            });
            let gatekeeper_id = gatekeeper.id;
            runner.repo().save(&mut gatekeeper).await.unwrap();

            runner
                .queue()
                .publish(WorkTrigger::for_status(planner_id, Status::Idea))
                .await
                .unwrap();
            let first_runner = Arc::clone(&runner);
            let first = tokio::spawn(async move { first_runner.run_once().await });

            tokio::time::timeout(Duration::from_secs(2), entered_rx.recv())
                .await
                .expect("first artifact step enters its session")
                .expect("entry signal");

            runner
                .queue()
                .publish(WorkTrigger::for_status(gatekeeper_id, Status::Proposed))
                .await
                .unwrap();
            let second_runner = Arc::clone(&runner);
            let second = tokio::spawn(async move { second_runner.run_once().await });

            if same_change {
                assert!(
                    tokio::time::timeout(Duration::from_millis(150), entered_rx.recv())
                        .await
                        .is_err(),
                    "second same-change artifact step must not start while the first holds the lock"
                );
            } else {
                tokio::time::timeout(Duration::from_secs(2), entered_rx.recv())
                    .await
                    .expect("different-change artifact step enters concurrently")
                    .expect("entry signal");
            }

            released_tx.send(true).expect("release sessions");
            first.await.unwrap().expect("first trigger");
            second.await.unwrap().expect("second trigger");

            if !same_change {
                assert!(
                    tokio::time::timeout(Duration::from_secs(1), entered_rx.recv())
                        .await
                        .is_err(),
                    "only the two artifact steps were expected"
                );
            }

            let max_active = runner.gateway().max_active.load(Ordering::SeqCst);
            let order = runner
                .gateway()
                .roles
                .lock()
                .unwrap()
                .values()
                .copied()
                .collect();
            (max_active, order)
        }

        let (same_max, _) = exercise(true).await;
        assert_eq!(
            same_max, 1,
            "planner and gatekeeper for the same change must never overlap"
        );

        let (different_max, _) = exercise(false).await;
        assert_eq!(
            different_max, 2,
            "planner and gatekeeper for different changes share the project lane"
        );
    }

    #[tokio::test]
    async fn waiting_mutating_trigger_is_skipped_when_ticket_moved() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runner = test_runner_with_factory_root(Some(dir.path().to_path_buf()));
        let held = runner.step_locks.lock_project_shared(dir.path()).await;
        let mut ticket = ticket_in(Status::DevopsReleaseEngineer);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::DevopsReleaseEngineer,
            ))
            .await
            .unwrap();

        let processing = runner.run_once();
        tokio::pin!(processing);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut processing)
                .await
                .is_err()
        );
        let mut moved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        moved.status = Status::SupportEngineer;
        runner.repo().save(&mut moved).await.unwrap();
        drop(held);
        tokio::time::timeout(Duration::from_secs(3), &mut processing)
            .await
            .expect("waiting trigger completes")
            .expect("run_once");
        assert!(
            runner.gateway().requests().is_empty(),
            "stale waiting trigger must not open a session"
        );
    }

    #[test]
    fn step_actions_cover_all_agent_roles() {
        let expected = [
            (ActorRole::Planner, "draft proposal"),
            (ActorRole::Implementer, "implement change"),
            (ActorRole::Verifier, "verify implementation"),
            (ActorRole::Gatekeeper, "review readiness"),
            (ActorRole::UxResearcher, "research users"),
            (ActorRole::ProductDesigner, "design product experience"),
            (ActorRole::FrontendEngineer, "implement frontend"),
            (ActorRole::DataEngineer, "engineer data"),
            (ActorRole::AiMlEngineer, "engineer AI/ML"),
            (ActorRole::PlatformEngineer, "engineer platform"),
            (ActorRole::SecurityEngineer, "engineer security"),
            (ActorRole::TechnicalWriter, "write technical docs"),
            (ActorRole::DevopsReleaseEngineer, "engineer release"),
            (ActorRole::SiteReliabilityEngineer, "engineer reliability"),
            (ActorRole::SupportEngineer, "support engineering"),
            (
                ActorRole::PrivacyComplianceEngineer,
                "engineer privacy compliance",
            ),
            (ActorRole::Human, "manual step"),
            (ActorRole::System, "manual step"),
        ];
        for (role, action) in expected {
            assert_eq!(step_action(role), action, "{role}");
        }
        for role in ActorRole::ALL {
            assert!(!step_action(role).is_empty(), "{role}");
        }
    }

    #[tokio::test]
    async fn not_needed_skip_advances_without_counting_a_failure() {
        let runner =
            test_runner_with_factory_root(Some(tempfile::tempdir().expect("tempdir").keep()));
        let mut ticket = ticket_in(Status::SecurityEngineer);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .gateway()
            .set_needfulness_reply("unicron-needfulness: not-needed: no security surface changed");
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::SecurityEngineer))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(
            saved.status,
            Status::TechnicalWriter,
            "the skipped specialist hands off to the next board status"
        );
        assert_eq!(saved.consecutive_failures, 0);
        assert!(saved.failure_history.is_empty());
        let activity: Vec<_> = saved.agent_activity().collect();
        assert_eq!(
            activity.len(),
            1,
            "only the skipped role action is recorded"
        );
        assert_eq!(activity[0].actor.role, ActorRole::SecurityEngineer);
        assert!(matches!(
            &activity[0].kind,
            EventKind::AgentAction {
                action,
                outcome: ActionOutcome::Skipped,
            } if action == "engineer security"
        ));
        let audit = saved
            .events
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                EventKind::BestPracticesAudit { audit } => Some(audit),
                _ => None,
            })
            .expect("bestpractices audit recorded");
        assert_eq!(audit.role, ActorRole::SecurityEngineer);
        assert_eq!(audit.outcome, StepOutcome::Skipped);
        assert_eq!(audit.needed, Some(false));
        assert_eq!(
            audit.needfulness_reason.as_deref(),
            Some("no security surface changed")
        );
        let delegated = runner
            .queue()
            .receive()
            .await
            .unwrap()
            .expect("next role trigger");
        assert_eq!(delegated.status, Status::TechnicalWriter);
        assert_eq!(delegated.role, Some(ActorRole::TechnicalWriter));
        assert!(runner.queue().receive().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn not_needed_skip_at_idea_is_refused_by_the_proposal_gate() {
        let runner = test_runner();
        let mut ticket = Ticket::new("raw idea");
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_needfulness_reply(
            "unicron-needfulness: not-needed: not worth drafting a proposal",
        );
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Idea))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(
            saved.status,
            Status::Idea,
            "the proposal gate refuses the skip"
        );
        let refused = saved
            .latest_gate_result(GateKind::Proposal)
            .expect("proposal gate evaluated");
        assert!(!refused.approved);
        assert_eq!(saved.consecutive_failures, 0);
        assert!(saved.failure_history.is_empty());
        let activity: Vec<_> = saved.agent_activity().collect();
        assert_eq!(activity.len(), 1);
        assert!(matches!(
            &activity[0].kind,
            EventKind::AgentAction {
                action,
                outcome: ActionOutcome::Skipped,
            } if action == "draft proposal"
        ));
        let audit = saved
            .events
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                EventKind::BestPracticesAudit { audit } => Some(audit),
                _ => None,
            })
            .expect("audit recorded");
        assert_eq!(audit.outcome, StepOutcome::Skipped);
        assert_eq!(audit.needed, Some(false));
        assert_eq!(
            audit.needfulness_reason.as_deref(),
            Some("not worth drafting a proposal")
        );
        assert!(runner.queue().receive().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn specialist_completion_advances_to_the_next_column_and_triggers_next_role() {
        let runner =
            test_runner_with_factory_root(Some(tempfile::tempdir().expect("tempdir").keep()));
        let mut ticket = ticket_in(Status::FrontendEngineer);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::FrontendEngineer))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::DataEngineer);
        let activity: Vec<_> = saved.agent_activity().collect();
        assert_eq!(activity.len(), 1);
        assert!(matches!(
            &activity[0].kind,
            EventKind::AgentAction {
                action,
                outcome: ActionOutcome::Succeeded,
            } if action == "implement frontend"
        ));
        let audit = saved
            .events
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                EventKind::BestPracticesAudit { audit } => Some(audit),
                _ => None,
            })
            .expect("audit recorded");
        assert_eq!(audit.outcome, StepOutcome::Completed);
        assert_eq!(audit.needed, Some(true));
        assert!(audit.needfulness_reason.is_none());
        let delegated = runner
            .queue()
            .receive()
            .await
            .unwrap()
            .expect("next role trigger");
        assert_eq!(delegated.status, Status::DataEngineer);
        assert_eq!(delegated.role, Some(ActorRole::DataEngineer));
    }

    #[tokio::test]
    async fn not_needed_skip_at_final_status_runs_lifecycle_and_reaches_done() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls = Arc::new(Mutex::new(0usize));
        let lifecycle = Arc::new(RecordingLifecycle {
            calls: calls.clone(),
            outcome: LifecycleOutcome::Completed,
        });
        seed_passing_test_results(dir.path());
        let runner = drafting_runner_with_lifecycle(dir.path(), Vec::new(), lifecycle);
        runner.gateway().inner.set_needfulness_reply(
            "unicron-needfulness: not-needed: no privacy obligation changed",
        );
        let mut ticket = final_status_ticket();
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::PrivacyComplianceEngineer,
            ))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Done);
        assert_eq!(
            *calls.lock().unwrap(),
            1,
            "lifecycle ran on the skipped final step"
        );
        let report = saved.lifecycle.as_ref().expect("lifecycle recorded");
        assert!(report.completed);
        assert_eq!(saved.consecutive_failures, 0);
        let activity: Vec<_> = saved.agent_activity().collect();
        assert_eq!(activity.len(), 1);
        assert!(matches!(
            &activity[0].kind,
            EventKind::AgentAction {
                action,
                outcome: ActionOutcome::Skipped,
            } if action == "engineer privacy compliance"
        ));
        let audit = saved
            .events
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                EventKind::BestPracticesAudit { audit } => Some(audit),
                _ => None,
            })
            .expect("audit recorded");
        assert_eq!(audit.outcome, StepOutcome::Skipped);
        assert_eq!(audit.needed, Some(false));
        assert_eq!(
            audit.needfulness_reason.as_deref(),
            Some("no privacy obligation changed")
        );
    }

    #[tokio::test]
    async fn repaired_proof_retry_skips_privacy_session_then_completes_to_done() {
        let dir = tempfile::tempdir().expect("tempdir");
        seed_passing_test_results(dir.path());
        let runner = drafting_runner_with_proof_hook(dir.path(), Vec::new(), marker_verified_proof);
        let mut ticket = ticket_in(Status::PrivacyComplianceEngineer);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::PrivacyComplianceEngineer,
            ))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let failed = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(failed.status, Status::PrivacyComplianceEngineer);
        assert_eq!(failed.consecutive_failures, 1);
        assert!(
            failed
                .intent_proof
                .as_ref()
                .is_some_and(|proof| !proof.verified),
            "the missing proof marker fails intent proof verification"
        );
        assert!(
            runner.gateway().inner.requests().is_empty(),
            "the failed precheck opens no privacy session"
        );
        assert!(
            runner.gateway().inner.prompts().is_empty(),
            "the failed precheck delivers no privacy prompt"
        );
        let refused = failed
            .latest_gate_result(GateKind::DefinitionOfDone)
            .expect("DoD refusal recorded");
        assert!(
            refused
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("Lean intent proof verifies")),
            "{:?}",
            refused.unmet_criteria
        );

        // Repair the proof input on disk; the retry re-verifies the proof,
        // opens the privacy session, runs lifecycle and reaches Done.
        std::fs::write(dir.path().join("verify-here.marker"), "repaired").unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::PrivacyComplianceEngineer,
            ))
            .await
            .unwrap();
        runner.run_once().await.unwrap();

        let done = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(done.status, Status::Done);
        assert_eq!(
            runner.gateway().inner.requests().len(),
            1,
            "only the repaired retry opens a privacy session"
        );
        assert!(
            done.intent_proof
                .as_ref()
                .is_some_and(|proof| proof.verified),
            "the repaired proof is re-verified"
        );
        assert!(
            done.lifecycle
                .as_ref()
                .is_some_and(|report| report.completed),
            "lifecycle completes on the repaired retry"
        );
    }

    #[tokio::test]
    async fn skipped_final_step_with_unmet_dod_is_refused_and_counts_a_failure() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::PrivacyComplianceEngineer);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_needfulness_reply(
            "unicron-needfulness: not-needed: no privacy obligation changed",
        );
        runner
            .queue()
            .publish(WorkTrigger::for_status(
                ticket_id,
                Status::PrivacyComplianceEngineer,
            ))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::PrivacyComplianceEngineer);
        assert_eq!(saved.consecutive_failures, 1);
        let refused = saved
            .latest_gate_result(GateKind::DefinitionOfDone)
            .expect("DoD refusal recorded");
        assert!(!refused.approved);
        assert!(
            saved
                .failure_history
                .iter()
                .any(|failure| failure.summary.contains("definition-of-done gate refused"))
        );
        assert!(
            runner.gateway().requests().is_empty(),
            "no privacy session opens when DoD prerequisites fail"
        );
        assert!(
            runner.gateway().prompts().is_empty(),
            "no privacy prompt is delivered when DoD prerequisites fail"
        );
        let activity: Vec<_> = saved.agent_activity().collect();
        assert_eq!(
            activity.len(),
            1,
            "failed final step without a skipped action"
        );
        assert!(matches!(
            activity[0].kind,
            EventKind::AgentAction {
                outcome: ActionOutcome::Failed,
                ..
            }
        ));
        assert!(
            !activity.iter().any(|entry| matches!(
                entry.kind,
                EventKind::AgentAction {
                    outcome: ActionOutcome::Skipped,
                    ..
                }
            )),
            "no skipped privacy action is recorded when prerequisites fail: {activity:?}"
        );
    }

    #[tokio::test]
    async fn lifecycle_finalizer_runs_only_at_final_status() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls = Arc::new(Mutex::new(0usize));
        let lifecycle = Arc::new(RecordingLifecycle {
            calls: calls.clone(),
            outcome: LifecycleOutcome::Completed,
        });
        let runner = drafting_runner_with_lifecycle(
            dir.path(),
            vec![(
                "add-login".to_string(),
                vec![("test-results.json", honest_results_pass())],
            )],
            lifecycle,
        );
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("suites ran\nunicron-verdict: ok")]);
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::DevopsReleaseEngineer);
        assert_eq!(
            *calls.lock().unwrap(),
            0,
            "earlier status never runs lifecycle"
        );
        assert!(saved.lifecycle.is_none());
        assert!(
            saved
                .test_results
                .as_ref()
                .is_some_and(|results| results.unit.as_ref().is_some_and(|suite| suite.passed))
        );
        assert!(
            saved
                .intent_proof
                .as_ref()
                .is_some_and(|proof| proof.verified)
        );
    }

    type FinalizerRunner<G = StubSessionGateway> =
        RoleRunner<InMemoryWorkQueue, G, LoggingRepo, CollectorFanout>;

    fn finalizer_runner(
        gateway: StubSessionGateway,
        log: Arc<Mutex<Vec<String>>>,
        finalizer: Arc<dyn TranscriptFinalizer>,
        extra: impl FnOnce(&mut RunnerOptions),
    ) -> FinalizerRunner {
        let mut options = RunnerOptions {
            proof_verifier: Some(fake_verified_proof),
            finalizer: Some(finalizer),
            lifecycle: passing_lifecycle_option(),
            ..RunnerOptions::default()
        };
        extra(&mut options);
        RoleRunner::new(
            InMemoryWorkQueue::new(),
            LoggingRepo {
                inner: InMemoryTicketRepository::new(),
                log,
            },
            gateway,
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            options,
        )
    }

    #[tokio::test]
    async fn role_step_snapshots_before_persisting_and_nonterminal_does_not_finalize() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let finalizer = Arc::new(MockFinalizer::new(log.clone()));
        let runner = finalizer_runner(StubSessionGateway::new(), log.clone(), finalizer, |_| {});
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        log.lock().unwrap().clear();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::DevopsReleaseEngineer);
        let entries = log.lock().unwrap().clone();
        let snapshot = entries
            .iter()
            .position(|entry| entry.starts_with("snapshot:"))
            .expect("session snapshot called");
        let save = entries
            .iter()
            .position(|entry| entry == "save")
            .expect("outcome save called");
        assert!(
            snapshot < save,
            "snapshot runs before the step outcome is applied/saved: {entries:?}"
        );
        assert!(
            entries.iter().all(|entry| !entry.starts_with("finalize:")),
            "a non-terminal ticket does not finalize: {entries:?}"
        );
    }

    #[tokio::test]
    async fn pre_save_snapshot_is_bounded_and_does_not_block_persistence() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut finalizer_impl = MockFinalizer::new(log.clone());
        finalizer_impl.snapshot_pending = true;
        let finalizer = Arc::new(finalizer_impl);
        let runner = finalizer_runner(
            StubSessionGateway::new(),
            log.clone(),
            finalizer,
            |options| {
                options.pre_save_snapshot_timeout = Duration::from_millis(20);
            },
        );
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        log.lock().unwrap().clear();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(4), runner.run_once())
            .await
            .expect("bounded snapshot does not block outcome persistence")
            .unwrap();

        let entries = log.lock().unwrap().clone();
        assert!(
            entries.iter().any(|entry| entry.starts_with("snapshot:")),
            "snapshot was attempted: {entries:?}"
        );
        assert!(
            entries.iter().any(|entry| entry == "save"),
            "outcome was still saved after snapshot timeout: {entries:?}"
        );
    }

    #[tokio::test]
    async fn reaching_blocked_finalizes_sessions_after_the_successful_save() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let finalizer = Arc::new(MockFinalizer::new(log.clone()));
        let runner = finalizer_runner(StubSessionGateway::new(), log.clone(), finalizer, |_| {});
        let mut ticket = ticket_in(Status::Verifying);
        ticket.attach_test_results(TestResults {
            unit: Some(SuiteResult {
                passed: true,
                summary: "12 passed".into(),
                output_ref: Some("openspec/changes/demo-change/evidence/unit.log".into()),
                status: unicron_core::SuiteStatus::Executed,
                evidence: vec!["tests/unit.rs".into()],
                residual_risk: None,
                browser_engine: None,
                browser_runner_evidence: None,
            }),
            integration: Some(SuiteResult {
                passed: false,
                summary: "2 failed".into(),
                output_ref: Some("openspec/changes/demo-change/evidence/integration.log".into()),
                status: unicron_core::SuiteStatus::Executed,
                evidence: vec!["tests/integration.rs".into()],
                residual_risk: None,
                browser_engine: None,
                browser_runner_evidence: None,
            }),
            e2e: None,
            host_e2e: None,
            residual_risk: None,
        });
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        log.lock().unwrap().clear();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Blocked);
        let entries = log.lock().unwrap().clone();
        let snapshot = entries
            .iter()
            .position(|entry| entry.starts_with("snapshot:"))
            .expect("session snapshot called");
        let save = entries
            .iter()
            .position(|entry| entry == "save")
            .expect("outcome save called");
        let finalize = entries
            .iter()
            .position(|entry| entry == &format!("finalize:{ticket_id}"))
            .expect("terminal ticket finalized");
        assert!(
            snapshot < save && save < finalize,
            "snapshot before save, finalize after successful save: {entries:?}"
        );
    }

    #[tokio::test]
    async fn reaching_done_finalizes_sessions_after_the_successful_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let log = Arc::new(Mutex::new(Vec::new()));
        let finalizer = Arc::new(MockFinalizer::new(log.clone()));
        let runner: RoleRunner<InMemoryWorkQueue, DraftingGateway, LoggingRepo, CollectorFanout> =
            RoleRunner::new(
                InMemoryWorkQueue::new(),
                LoggingRepo {
                    inner: InMemoryTicketRepository::new(),
                    log: log.clone(),
                },
                DraftingGateway {
                    inner: StubSessionGateway::new(),
                    root: root.clone(),
                    drafts: vec![(
                        "add-login".to_string(),
                        vec![("test-results.json", honest_results_pass())],
                    )],
                },
                CollectorFanout::new(),
                RoleModels::from_config(&config()).expect("models resolve"),
                RunnerOptions {
                    factory_root: Some(root),
                    proof_verifier: Some(fake_verified_proof),
                    finalizer: Some(finalizer),
                    lifecycle: passing_lifecycle_option(),
                    ..RunnerOptions::default()
                },
            );
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("suites ran\nunicron-verdict: ok")]);
        let mut ticket = ticket_in(Status::Verifying);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        log.lock().unwrap().clear();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Verifying))
            .await
            .unwrap();

        // Verifier -> devops release -> SRE -> support -> privacy compliance
        // -> done: the full chain now runs before the terminal finalization.
        runner.run_until_idle(10).await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Done);
        let entries = log.lock().unwrap().clone();
        let snapshot = entries
            .iter()
            .position(|entry| entry.starts_with("snapshot:"))
            .expect("session snapshot called");
        let save = entries
            .iter()
            .position(|entry| entry == "save")
            .expect("outcome save called");
        let finalize = entries
            .iter()
            .position(|entry| entry == &format!("finalize:{ticket_id}"))
            .expect("terminal ticket finalized");
        assert!(
            snapshot < save && save < finalize,
            "snapshot before save, finalize after successful save: {entries:?}"
        );
    }

    struct MutableLibraryProvider {
        context: Mutex<Result<Option<SidecarContext>, String>>,
    }

    impl MutableLibraryProvider {
        fn new(context: Result<Option<SidecarContext>, String>) -> Self {
            Self {
                context: Mutex::new(context),
            }
        }

        fn set(&self, context: Result<Option<SidecarContext>, String>) {
            *self.context.lock().unwrap() = context;
        }
    }

    impl BestPracticesProvider for MutableLibraryProvider {
        fn current(&self) -> Result<Option<SidecarContext>, String> {
            self.context.lock().unwrap().clone()
        }
    }

    fn provider_runner(
        provider: Arc<dyn BestPracticesProvider>,
        root: PathBuf,
        config: unicron_config::Config,
    ) -> TestRunner {
        RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config).expect("models resolve"),
            RunnerOptions {
                factory_root: Some(root),
                bestpractices_provider: Some(provider),
                proof_verifier: Some(fake_verified_proof),
                lifecycle: passing_lifecycle_option(),
                ..RunnerOptions::default()
            },
        )
    }

    #[test]
    fn runner_options_debug_hides_provider_internals_with_placeholder() {
        let provider = Arc::new(MutableLibraryProvider::new(Ok(Some(context_for(
            section_library(),
            section_bundles(),
        )))));
        let options = RunnerOptions {
            bestpractices_provider: Some(provider),
            ..RunnerOptions::default()
        };
        let debug = format!("{options:?}");
        assert!(
            debug.contains("bestpractices_provider: Some(\"BestPracticesProvider\")"),
            "{debug}"
        );
        assert!(RunnerOptions::default().bestpractices_provider.is_none());
    }

    #[tokio::test]
    async fn provider_library_rebuilds_memory_when_fingerprint_changes_and_reuses_unchanged() {
        let root = tempfile::tempdir().expect("tempdir").keep();
        let section_context = context_for(section_library(), section_bundles());
        let provider = Arc::new(MutableLibraryProvider::new(Ok(Some(
            section_context.clone(),
        ))));
        let runner = provider_runner(provider.clone(), root.clone(), config());
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("task done\nunicron-verdict: ok")]);
        let ticket = ticket_in(Status::Verifying);

        let first = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(first.kind, OutcomeKind::Completed);
        let first_audit = first.audit.as_ref().expect("first audit");
        assert!(first_audit.memory_rebuilt, "first run rebuilds memory");
        assert!(!first_audit.memory_reused);
        assert!(first_audit.base_memory_rebuilt);
        assert!(!first_audit.selection_ran);
        assert_eq!(first_audit.selection_model, None);
        assert_eq!(
            first_audit.memory_version.as_deref(),
            Some(section_context.fingerprint())
        );
        assert_eq!(runner.gateway().prompts().len(), 2);
        let memory = read_project_memory(&root, "verifier").unwrap().unwrap();
        assert_eq!(
            memory.metadata.bestpractices_version,
            section_context.fingerprint()
        );
        assert_eq!(memory.metadata.pieces[0].id, "vol-01-code#1-1-clarity");

        // Same provider library/fingerprint: the memory files are reused and
        // no selection turns are delivered.
        let second = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(second.kind, OutcomeKind::Completed);
        let second_audit = second.audit.as_ref().expect("second audit");
        assert!(second_audit.memory_reused);
        assert!(!second_audit.memory_rebuilt);
        assert!(second_audit.base_memory_reused);
        assert!(!second_audit.base_memory_rebuilt);
        assert!(!second_audit.selection_ran);
        assert_eq!(
            second_audit.selection_skipped_reason.as_deref(),
            Some("project memory reused")
        );
        assert_eq!(runner.gateway().prompts().len(), 4);

        // Provider now resolves a different library and manifest with a
        // different fingerprint: memory is rebuilt for the new version.
        let two_context = context_for(two_document_library(), two_document_bundles());
        provider.set(Ok(Some(two_context.clone())));
        let third = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(third.kind, OutcomeKind::Completed);
        let third_audit = third.audit.as_ref().expect("third audit");
        assert!(third_audit.memory_rebuilt);
        assert!(!third_audit.memory_reused);
        assert!(third_audit.base_memory_rebuilt);
        assert!(!third_audit.selection_ran);
        assert_eq!(
            third_audit.memory_version.as_deref(),
            Some(two_context.fingerprint().to_string().as_str())
        );
        let subsumed = third_audit
            .omitted_pieces
            .iter()
            .find(|piece| piece.id == "vol-01-code#1-1-clarity")
            .expect("subsumed descendant omitted");
        assert_eq!(subsumed.reason, OmissionReason::DuplicateSubsumed);
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 6);
        for (_, prompt) in prompts {
            assert!(
                !prompt.starts_with("You are selecting best practices"),
                "no selection prompt is delivered: {prompt}"
            );
        }
        let rebuilt = read_project_memory(&root, "verifier").unwrap().unwrap();
        assert_eq!(
            rebuilt.metadata.bestpractices_version,
            two_context.fingerprint()
        );
        assert_eq!(
            rebuilt.metadata.pieces,
            vec![
                MemoryPiece {
                    id: "vol-01-code#1-scope".to_string(),
                    document_id: "vol-01-code".to_string(),
                    chars: rebuilt.metadata.pieces[0].chars,
                },
                MemoryPiece {
                    id: "vol-02-deps#1-scope".to_string(),
                    document_id: "vol-02-deps".to_string(),
                    chars: rebuilt.metadata.pieces[1].chars,
                },
            ]
        );
    }

    #[tokio::test]
    async fn provider_error_fails_with_bestpractices_refresh_stage_and_no_later_prompt() {
        let root = tempfile::tempdir().expect("tempdir").keep();
        let metadata = basic_memory_metadata("verifier", &section_library().fingerprint());
        let old_body = "---\n<!-- piece vol-01-code#1-1-clarity | vol-01-code -->\nChild body.\n";
        seed_memory_for_role(&root, "verifier", &metadata, old_body);
        let raw_before = std::fs::read_to_string(root.join(".unicron/memory/verifier.md")).unwrap();

        let provider = Arc::new(MutableLibraryProvider::new(Err(
            "refresh failed: remote unreachable".to_string(),
        )));
        let runner = provider_runner(provider.clone(), root.clone(), config());
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        match outcome.kind {
            OutcomeKind::Failed { summary, .. } => {
                assert!(
                    summary.contains("failed to refresh the bestpractices library"),
                    "{summary}"
                );
                assert!(
                    summary.contains("refresh failed: remote unreachable"),
                    "{summary}"
                );
            }
            other => panic!("expected a bestpractices_refresh failure, got {other:?}"),
        }
        let audit = outcome.audit.as_ref().expect("failure audit");
        assert_eq!(
            audit.failure_stage.as_deref(),
            Some("bestpractices_refresh")
        );
        assert_eq!(audit.needed, Some(true));
        assert_eq!(audit.outcome, StepOutcome::Failed);
        assert!(!audit.memory_reused);
        assert!(!audit.memory_rebuilt);
        assert!(!audit.base_memory_rebuilt);
        let prompts = runner.gateway().prompts();
        assert_eq!(
            prompts.len(),
            1,
            "only the needfulness prompt precedes the provider failure: {prompts:?}"
        );
        assert!(
            prompts[0].1.contains(NEEDFULNESS_PREFIX),
            "{}",
            prompts[0].1
        );
        let raw_after = std::fs::read_to_string(root.join(".unicron/memory/verifier.md")).unwrap();
        assert_eq!(
            raw_before, raw_after,
            "previous memory must remain untouched"
        );

        // Provider returning None or an empty library behaves like no library:
        // no memory read/rebuild/selection and no memory file change.
        provider.set(Ok(None));
        let none_outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(none_outcome.kind, OutcomeKind::Completed);
        let none_audit = none_outcome.audit.as_ref().expect("None audit");
        assert!(!none_audit.memory_reused);
        assert!(!none_audit.memory_rebuilt);
        assert!(!none_audit.selection_ran);
        assert_eq!(
            none_audit.selection_skipped_reason.as_deref(),
            Some("no library configured")
        );
        assert_eq!(runner.gateway().prompts().len(), 3);

        let empty_context = context_for(
            SidecarLibrary::default(),
            bundle_with_roles(&[("verifier", &[])]),
        );
        provider.set(Ok(Some(empty_context)));
        let empty_outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(empty_outcome.kind, OutcomeKind::Completed);
        let empty_audit = empty_outcome.audit.as_ref().expect("empty audit");
        assert!(!empty_audit.memory_reused);
        assert!(!empty_audit.memory_rebuilt);
        assert!(!empty_audit.selection_ran);
        assert_eq!(
            empty_audit.selection_skipped_reason.as_deref(),
            Some("no library configured")
        );
        assert_eq!(
            runner.gateway().prompts().len(),
            5,
            "each no-library run delivers needfulness and task prompts only"
        );
        let raw_final = std::fs::read_to_string(root.join(".unicron/memory/verifier.md")).unwrap();
        assert_eq!(raw_before, raw_final);
    }

    #[tokio::test]
    async fn not_needed_skips_all_memory_model_and_task_work() {
        let root = tempfile::tempdir().expect("tempdir").keep();
        std::fs::write(root.join("sentinel.txt"), "unchanged").unwrap();
        // A provider error proves the provider is never consulted for a
        // not-needed skip.
        let provider = Arc::new(MutableLibraryProvider::new(Err(
            "provider must not run".to_string()
        )));
        let runner = provider_runner(provider, root.clone(), config());
        runner
            .gateway()
            .set_needfulness_reply("unicron-needfulness: not-needed: docs already cover this role");
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("must not run\nunicron-verdict: ok")]);
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(
            outcome.kind,
            OutcomeKind::Skipped {
                reason: "docs already cover this role".to_string()
            }
        );
        let audit = outcome.audit.as_ref().expect("skip audit");
        assert_eq!(audit.outcome, StepOutcome::Skipped);
        assert_eq!(audit.needed, Some(false));
        assert_eq!(
            audit.needfulness_reason.as_deref(),
            Some("docs already cover this role")
        );
        assert_eq!(audit.failure_stage, None);
        assert!(!audit.memory_reused);
        assert!(!audit.memory_rebuilt);
        assert!(audit.memory_version.is_none());
        assert!(audit.memory_path.is_none());
        assert!(!audit.selection_ran);
        assert_eq!(audit.selection_model, None);
        assert_eq!(audit.selection_effort, None);
        assert!(audit.kept_pieces.is_empty());

        let prompts = runner.gateway().prompts();
        assert_eq!(
            prompts.len(),
            1,
            "only the needfulness prompt is delivered: {prompts:?}"
        );
        assert!(
            prompts[0].1.contains(NEEDFULNESS_PREFIX),
            "{}",
            prompts[0].1
        );
        assert_eq!(runner.gateway().tool_free_prompts().len(), 1);
        assert!(runner.gateway().model_switches().is_empty());
        assert!(!root.join(".unicron").exists(), "no memory written");
        assert_eq!(
            std::fs::read_to_string(root.join("sentinel.txt")).unwrap(),
            "unchanged"
        );
        let mut entries: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(
            entries,
            vec!["sentinel.txt".to_string()],
            "no files modified"
        );
    }

    struct NeedfulnessTranscriptGateway {
        transcript: Vec<TranscriptEntry>,
        prompts: Mutex<Vec<String>>,
        tool_free: Mutex<Vec<String>>,
    }

    impl NeedfulnessTranscriptGateway {
        fn new(transcript: Vec<TranscriptEntry>) -> Self {
            Self {
                transcript,
                prompts: Mutex::new(Vec::new()),
                tool_free: Mutex::new(Vec::new()),
            }
        }

        fn prompt_count(&self) -> usize {
            self.prompts.lock().unwrap().len()
        }

        fn tool_free_count(&self) -> usize {
            self.tool_free.lock().unwrap().len()
        }
    }

    impl SessionGateway for NeedfulnessTranscriptGateway {
        async fn open(&self, request: SessionRequest) -> Result<SessionHandle, GatewayError> {
            Ok(SessionHandle {
                session_id: "needfulness-fault-session".to_string(),
                ticket_id: request.ticket_id,
                role: request.role,
                model: request.model,
                opened_at: unicron_core::time::now(),
            })
        }

        async fn send_prompt(&self, _session_id: &str, prompt: String) -> Result<(), GatewayError> {
            self.prompts.lock().unwrap().push(prompt);
            Ok(())
        }

        async fn send_prompt_without_tools(
            &self,
            _session_id: &str,
            prompt: String,
        ) -> Result<(), GatewayError> {
            self.tool_free.lock().unwrap().push(prompt.clone());
            self.prompts.lock().unwrap().push(prompt);
            Ok(())
        }

        async fn switch_model(&self, _session_id: &str, _model: &str) -> Result<(), GatewayError> {
            Ok(())
        }

        async fn transcript(
            &self,
            _session_id: &str,
        ) -> Result<Vec<TranscriptEntry>, GatewayError> {
            Ok(self.transcript.clone())
        }

        async fn close(&self, _session_id: &str) -> Result<(), GatewayError> {
            Ok(())
        }
    }

    fn user_transcript_entry(content: &str) -> TranscriptEntry {
        TranscriptEntry {
            speaker: "user".to_string(),
            content: content.to_string(),
            at: unicron_core::time::now(),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        }
    }

    #[tokio::test]
    async fn needfulness_protocol_failures_fail_without_later_prompts() {
        let cases: Vec<(&str, Vec<TranscriptEntry>, &str, &str)> = vec![
            (
                "no assistant message",
                vec![idle_entry("run succeeded")],
                "needfulness_protocol",
                "no assistant message",
            ),
            (
                "errored run",
                vec![
                    assistant_entry("unicron-needfulness: needed"),
                    idle_entry("run failed: provider down"),
                ],
                "needfulness_protocol",
                "run errored: provider down",
            ),
            (
                "missing marker",
                vec![assistant_entry("some prose without a marker")],
                "needfulness_protocol",
                "no unicron-needfulness line",
            ),
            (
                "malformed marker",
                vec![assistant_entry("unicron-needfulness: maybe")],
                "needfulness_protocol",
                "was not recognized",
            ),
            (
                "missing prompt in transcript",
                vec![
                    user_transcript_entry("some other prompt"),
                    assistant_entry("unicron-needfulness: needed"),
                ],
                "needfulness_prompt_missing",
                "no needfulness prompt message",
            ),
        ];
        for (label, transcript, expected_stage, expected_summary) in cases {
            let runner = RoleRunner::new(
                InMemoryWorkQueue::new(),
                InMemoryTicketRepository::new(),
                NeedfulnessTranscriptGateway::new(transcript),
                CollectorFanout::new(),
                RoleModels::from_config(&config()).expect("models resolve"),
                RunnerOptions {
                    proof_verifier: Some(fake_verified_proof),
                    lifecycle: passing_lifecycle_option(),
                    ..RunnerOptions::default()
                },
            );
            let outcome = runner
                .run_step(
                    &ticket_in(Status::Verifying),
                    ActorRole::Verifier,
                    Role::Verifier,
                    None,
                )
                .await;
            match outcome.kind {
                OutcomeKind::Failed { summary, .. } => {
                    assert!(
                        summary.contains(expected_summary),
                        "{label}: summary {summary:?} missing {expected_summary:?}"
                    );
                }
                other => panic!("{label}: expected failed step, got {other:?}"),
            }
            let audit = outcome.audit.as_ref().expect("audit attached");
            assert_eq!(
                audit.failure_stage.as_deref(),
                Some(expected_stage),
                "{label}"
            );
            assert_eq!(audit.outcome, StepOutcome::Failed, "{label}");
            assert_eq!(audit.needed, None, "{label}");
            assert_eq!(
                runner.gateway().prompt_count(),
                1,
                "{label}: only the needfulness prompt is delivered"
            );
            assert_eq!(
                runner.gateway().tool_free_count(),
                1,
                "{label}: the needfulness prompt is tool-free"
            );
        }
    }

    fn latest_step_audit(ticket: &Ticket) -> &BestPracticesAudit {
        ticket
            .events
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                EventKind::BestPracticesAudit { audit } => Some(audit),
                _ => None,
            })
            .expect("bestpractices audit event recorded")
    }

    #[tokio::test]
    async fn invalid_or_oversized_bundles_fail_with_bestpractices_bundle_and_preserve_memory() {
        let old_metadata = old_memory_metadata();
        let old_body = "---\n<!-- piece old | old -->\nold memory body.\n";

        // Missing bundle manifest.
        let root = tempfile::tempdir().expect("tempdir").keep();
        seed_memory_for_role(&root, "verifier", &old_metadata, old_body);
        let runner =
            runner_with_library_and_bundles_at(section_library(), None, Some(root.clone()));
        let outcome = runner
            .run_step(
                &ticket_in(Status::Verifying),
                ActorRole::Verifier,
                Role::Verifier,
                None,
            )
            .await;
        match outcome.kind {
            OutcomeKind::Failed { summary, .. } => {
                assert!(summary.contains("no sidecar bundle manifest"), "{summary}");
            }
            other => panic!("expected bestpractices_bundle failure, got {other:?}"),
        }
        let audit = outcome.audit.as_ref().expect("audit attached");
        assert_eq!(audit.failure_stage.as_deref(), Some("bestpractices_bundle"));
        assert_eq!(audit.needed, Some(true));
        assert!(!audit.selection_ran);
        assert_eq!(
            audit.memory_version.as_deref(),
            Some(section_library().fingerprint().as_str())
        );
        assert!(audit.kept_pieces.is_empty());
        assert_eq!(runner.gateway().prompts().len(), 1);
        let raw = std::fs::read_to_string(root.join(".unicron/memory/verifier.md")).unwrap();
        assert!(raw.contains("old memory body."), "{raw}");
        assert!(raw.contains("stale-version"), "{raw}");
        assert!(!root.join(".unicron/memory/base.md").exists());

        // Unknown piece id.
        let root = tempfile::tempdir().expect("tempdir").keep();
        seed_memory_for_role(&root, "verifier", &old_metadata, old_body);
        let invalid_bundle = bundle_with_roles(&[("verifier", &["missing#piece"])]);
        let runner = runner_with_library_and_bundles_at(
            section_library(),
            Some(invalid_bundle),
            Some(root.clone()),
        );
        let outcome = runner
            .run_step(
                &ticket_in(Status::Verifying),
                ActorRole::Verifier,
                Role::Verifier,
                None,
            )
            .await;
        match outcome.kind {
            OutcomeKind::Failed { summary, .. } => {
                assert!(summary.contains("unknown piece id"), "{summary}");
            }
            other => panic!("expected bestpractices_bundle failure, got {other:?}"),
        }
        let audit = outcome.audit.as_ref().expect("audit attached");
        assert_eq!(audit.failure_stage.as_deref(), Some("bestpractices_bundle"));
        assert_eq!(
            audit.memory_version.as_deref(),
            Some(section_library().fingerprint().as_str())
        );
        assert_eq!(audit.bundle_manifest.as_deref(), Some("bundles.json"));
        assert!(audit.kept_pieces.is_empty());
        assert_eq!(runner.gateway().prompts().len(), 1);
        let raw = std::fs::read_to_string(root.join(".unicron/memory/verifier.md")).unwrap();
        assert!(raw.contains("old memory body."), "{raw}");

        // Oversized role bundle (> 10,000 characters).
        let huge_library = SidecarLibrary::from_documents([(
            "src/huge.md".to_string(),
            format!("# 1. Huge\n\n{}\n", "x".repeat(10_001)),
        )]);
        let huge_bundle = bundle_with_roles(&[("verifier", &["huge#1-huge"])]);
        let huge_fingerprint = huge_library.fingerprint();
        let root = tempfile::tempdir().expect("tempdir").keep();
        let runner =
            runner_with_library_and_bundles_at(huge_library, Some(huge_bundle), Some(root.clone()));
        let outcome = runner
            .run_step(
                &ticket_in(Status::Verifying),
                ActorRole::Verifier,
                Role::Verifier,
                None,
            )
            .await;
        match outcome.kind {
            OutcomeKind::Failed { summary, .. } => {
                assert!(summary.contains("characters; maximum"), "{summary}");
            }
            other => panic!("expected bestpractices_bundle failure, got {other:?}"),
        }
        let audit = outcome.audit.as_ref().expect("audit attached");
        assert_eq!(audit.failure_stage.as_deref(), Some("bestpractices_bundle"));
        assert_eq!(
            audit.memory_version.as_deref(),
            Some(huge_fingerprint.as_str())
        );
        assert_eq!(audit.bundle_manifest.as_deref(), Some("bundles.json"));
        assert_eq!(audit.kept_pieces.len(), 1);
        assert_eq!(audit.kept_pieces[0].id, "huge#1-huge");
        assert!(audit.total_chars > 10_000);
        assert_eq!(runner.gateway().prompts().len(), 1);
        assert!(!root.join(".unicron/memory").exists());
    }

    #[tokio::test]
    async fn provider_bundle_manifest_error_records_bestpractices_bundle_stage() {
        let root = tempfile::tempdir().expect("tempdir").keep();
        let provider = Arc::new(MutableLibraryProvider::new(Err(
            "bestpractices bundle manifest `bundles.json` is missing".to_string(),
        )));
        let runner = provider_runner(provider, root.clone(), config());
        let ticket = ticket_in(Status::Verifying);
        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        match outcome.kind {
            OutcomeKind::Failed { summary, .. } => {
                assert!(
                    summary.contains("bestpractices bundle manifest validation failed"),
                    "{summary}"
                );
                assert!(summary.contains("bundles.json"), "{summary}");
            }
            other => panic!("expected bestpractices_bundle failure, got {other:?}"),
        }
        let audit = outcome.audit.as_ref().expect("failure audit");
        assert_eq!(audit.failure_stage.as_deref(), Some("bestpractices_bundle"));
        assert_eq!(audit.needed, Some(true));
        assert_eq!(audit.outcome, StepOutcome::Failed);
        assert!(!audit.memory_reused);
        assert!(!audit.memory_rebuilt);
        assert!(!audit.base_memory_rebuilt);
        let prompts = runner.gateway().prompts();
        assert_eq!(
            prompts.len(),
            1,
            "only the needfulness prompt precedes the bundle failure: {prompts:?}"
        );
        assert!(
            prompts[0].1.contains(NEEDFULNESS_PREFIX),
            "{}",
            prompts[0].1
        );
        assert!(!root.join(".unicron/memory").exists());
    }

    #[tokio::test]
    async fn host_tool_preflight_available_resolves_without_blocking_or_install() {
        let request = unicron_core::HostToolInstallRequest {
            tool: "zip".to_string(),
            package_manager: "apt".to_string(),
            packages: vec!["zip".to_string()],
            install_command: "sudo apt-get install -y zip".to_string(),
            requires_approval: true,
            sudo_required: true,
            reason: Some("packaging needs zip".to_string()),
        };
        let (runner, requested) =
            host_tool_runner(Ok(HostToolInstallOutcome::ApprovalRequired(request)));
        let mut ticket = ticket_in(Status::Implementing);
        ticket.attach_environment_preflight(preflight_with_tool("zip", true));
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "packaging failed\nunicron-verdict: host-tool-missing: zip",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Implementing);
        assert_eq!(saved.consecutive_failures, 0);
        assert!(saved.failure_history.is_empty());
        assert!(saved.blocked.is_none());
        assert!(
            requested.lock().unwrap().is_empty(),
            "already-available tools are never sent to the install provisioner"
        );
        let audit = latest_step_audit(&saved);
        assert_eq!(audit.failure_stage, None);
        let retried = runner
            .queue()
            .receive()
            .await
            .unwrap()
            .expect("same-status retry trigger");
        assert_eq!(retried.ticket_id, ticket_id);
        assert_eq!(retried.status, Status::Implementing);
        assert_eq!(retried.role, Some(ActorRole::Implementer));
        assert!(runner.queue().receive().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn host_tool_target_triple_request_fails_validation_without_escalation() {
        let (runner, requested) = host_tool_runner(Err("must not be called".into()));
        let mut ticket = ticket_in(Status::Implementing);
        ticket.attach_environment_preflight(preflight_with_tool("zip", false));
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "target unavailable\nunicron-verdict: host-tool-missing: wasm32-unknown-unknown",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Implementing);
        assert_eq!(saved.consecutive_failures, 1);
        assert!(saved.blocked.is_none());
        assert!(requested.lock().unwrap().is_empty());
        let failure = &saved.failure_history[0];
        assert!(
            failure.summary.contains("executable-name rule"),
            "{failure:?}"
        );
        assert!(failure.summary.contains("target"), "{failure:?}");
        assert_eq!(
            latest_step_audit(&saved).failure_stage.as_deref(),
            Some("host_tool_validation")
        );
        assert!(runner.queue().receive().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn host_tool_request_without_preflight_missing_evidence_is_rejected_without_escalation() {
        let (runner, requested) = host_tool_runner(Err("must not be called".into()));
        let ticket = ticket_in(Status::Implementing);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket.clone()).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "packaging failed\nunicron-verdict: host-tool-missing: zip",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Implementing);
        assert_eq!(saved.consecutive_failures, 1);
        assert!(saved.blocked.is_none());
        assert!(
            requested.lock().unwrap().is_empty(),
            "groundless missing-tool claims never invoke the install provisioner"
        );
        let failure = &saved.failure_history[0];
        assert!(failure.summary.contains("preflight rule"), "{failure:?}");
        assert_eq!(
            latest_step_audit(&saved).failure_stage.as_deref(),
            Some("host_tool_validation")
        );
        assert!(runner.queue().receive().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn host_tool_absent_from_preflight_uses_read_only_probe_for_install_approval() {
        let request = host_tool_plan("zip", "sudo apt-get install -y zip");
        let (runner, requested) = host_tool_runner_with_probe(
            Ok(HostToolInstallOutcome::ApprovalRequired(request.clone())),
            Ok(false),
        );
        let ticket = ticket_in(Status::Implementing);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket.clone()).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "packaging failed\nunicron-verdict: host-tool-missing: zip",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Blocked);
        let blocked = saved.blocked.as_ref().expect("blocked");
        assert_eq!(blocked.case, EscalationCase::HostToolInstallation);
        assert_eq!(blocked.host_tool, Some(request));
        assert_eq!(*requested.lock().unwrap(), vec!["zip".to_string()]);
    }

    #[tokio::test]
    async fn host_tool_probe_available_resolves_without_install_or_failure() {
        let (runner, requested) =
            host_tool_runner_with_probe(Err("must not be called".into()), Ok(true));
        let ticket = ticket_in(Status::Implementing);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket.clone()).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "packaging failed\nunicron-verdict: host-tool-missing: zip",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Implementing);
        assert_eq!(saved.consecutive_failures, 0);
        assert!(saved.failure_history.is_empty());
        assert!(saved.blocked.is_none());
        assert!(requested.lock().unwrap().is_empty());
        let audit = latest_step_audit(&saved);
        assert_eq!(audit.failure_stage, None);
        let retried = runner
            .queue()
            .receive()
            .await
            .unwrap()
            .expect("same-status retry trigger");
        assert_eq!(retried.ticket_id, ticket_id);
        assert_eq!(retried.status, Status::Implementing);
        assert_eq!(retried.role, Some(ActorRole::Implementer));
    }

    #[test]
    fn environment_preflight_summary_is_consumed_and_missing_or_malformed_falls_back() {
        let ticket = ticket_in(Status::Verifying);
        let prompt = build_prompt(&ticket, ActorRole::Verifier);
        assert!(
            prompt.contains("## Canonical environment preflight"),
            "{prompt}"
        );
        assert!(
            prompt.contains("Consume this recorded environment evidence"),
            "{prompt}"
        );
        assert!(
            prompt.contains("environment preflight schema 1"),
            "{prompt}"
        );
        assert!(
            prompt.contains("environment: execution environment probed: rust toolchain runnable"),
            "{prompt}"
        );
        assert!(
            prompt.contains("cargo: available path=/usr/bin/cargo"),
            "{prompt}"
        );
        assert!(prompt.contains("probe=`cargo --version`"), "{prompt}");
        let planner_prompt = build_prompt(&ticket, ActorRole::Planner);
        assert!(
            !planner_prompt.contains("## Canonical environment preflight"),
            "{planner_prompt}"
        );

        // Unavailable required executable summary and gatekeeper blocker
        // agreement with the canonical preflight.
        let mut blocked = ticket_in(Status::Proposed);
        blocked.attach_environment_preflight(preflight_with_tool("zip", false));
        let gatekeeper = build_prompt(&blocked, ActorRole::Gatekeeper);
        assert!(gatekeeper.contains("zip: unavailable"), "{gatekeeper}");
        assert!(
            gatekeeper.contains("missing required executables: zip"),
            "{gatekeeper}"
        );
        assert!(
            gatekeeper.contains("end with failed naming the blocker instead of passing silently"),
            "{gatekeeper}"
        );
        assert!(
            gatekeeper
                .contains("Consume the preflight instead of repeating broad environment discovery"),
            "{gatekeeper}"
        );

        // Missing attached preflight falls back to explicit no-summary
        // guidance; a valid disk artifact is consumed when the ticket carries
        // none, and malformed/missing disk artifacts fall back again.
        let mut no_preflight = ticket_in(Status::Verifying);
        no_preflight.environment_preflight = None;
        let fallback = build_prompt(&no_preflight, ActorRole::Verifier);
        assert!(
            fallback.contains("## Canonical environment preflight"),
            "{fallback}"
        );
        assert!(
            fallback.contains("No canonical environment-preflight.json summary is attached yet"),
            "{fallback}"
        );
        assert!(!fallback.contains("cargo: available"), "{fallback}");

        let root = tempfile::tempdir().expect("tempdir");
        let change_dir = root.path().join("openspec/changes/add-login");
        std::fs::create_dir_all(&change_dir).unwrap();
        assert!(preflight_for_ticket(&no_preflight, Some(root.path())).is_none());
        let raw = r#"{"schema":1,"environment":"disk probed env","tools":[{"name":"cargo","available":true,"path":"/usr/bin/cargo","version":"1.97","probe_command":"cargo --version","exit_code":0}],"missing_required":[]}"#;
        std::fs::write(change_dir.join("environment-preflight.json"), raw).unwrap();
        assert!(preflight_for_ticket(&no_preflight, Some(root.path())).is_some());
        let disk_summary =
            preflight_summary_for_prompt(&no_preflight, Some(root.path())).expect("summary");
        assert!(disk_summary.contains("disk probed env"), "{disk_summary}");
        let disk_prompt = build_task_prompt(
            &no_preflight,
            ActorRole::Verifier,
            "",
            &[],
            Some(disk_summary.as_str()),
            None,
        );
        assert!(disk_prompt.contains("disk probed env"), "{disk_prompt}");
        std::fs::write(change_dir.join("environment-preflight.json"), "not json").unwrap();
        assert!(preflight_for_ticket(&no_preflight, Some(root.path())).is_none());
        assert!(preflight_summary_for_prompt(&no_preflight, Some(root.path())).is_none());
    }

    #[test]
    fn static_prefix_orders_protocol_rules_before_guardrails_preflight_context_and_ask() {
        let ticket = ticket_in(Status::Verifying);
        let library = section_library();
        let child = &library.sections()[1];
        assert_eq!(child.id, "vol-01-code#1-1-clarity");
        let summary = ticket
            .environment_preflight
            .as_ref()
            .expect("fixture preflight")
            .prompt_summary();
        let prompt = build_task_prompt(
            &ticket,
            ActorRole::Verifier,
            &child.text,
            std::slice::from_ref(&child.id),
            Some(&summary),
            Some(".unicron/bestpractices/library.md"),
        );
        assert!(prompt.starts_with("## Verdict protocol"), "{prompt}");
        let protocol = prompt.find("## Verdict protocol").unwrap();
        let rules = prompt.find("## Operating rules").unwrap();
        let guardrails = prompt.find("## Project memory guardrails").unwrap();
        let compliance = prompt.find("## Best practices compliance report").unwrap();
        let preflight = prompt.find("## Canonical environment preflight").unwrap();
        let ticket_intro = prompt.find("You are acting as the verifier").unwrap();
        let proposal = prompt.find("## Proposal").unwrap();
        let step = prompt.find("## Your step").unwrap();
        assert!(
            protocol < rules
                && rules < guardrails
                && guardrails < compliance
                && compliance < preflight
                && preflight < ticket_intro
                && ticket_intro < proposal
                && proposal < step,
            "stable verdict/rules prefix must precede guardrails, preflight, ticket context, and step ask"
        );
        assert!(prompt.contains("cargo: available"), "{prompt}");
        assert!(
            prompt.contains(".unicron/bestpractices/library.md"),
            "{prompt}"
        );
    }

    #[test]
    fn role_asks_state_non_overlapping_ownership_and_planner_tags_tasks() {
        let planner = step_ask(Status::Idea, ActorRole::Planner, Some("add-login"));
        assert!(
            planner.contains("annotate every implementation task with exactly one owning role"),
            "{planner}"
        );
        assert!(planner.contains("`Owner: implementer`"), "{planner}");
        assert!(
            planner.contains("never assign the same file or surface to two roles"),
            "{planner}"
        );
        assert!(planner.contains("environment-preflight.json"), "{planner}");
        assert!(planner.contains("verification-plan.json"), "{planner}");

        let ready = step_ask(Status::Ready, ActorRole::Implementer, Some("add-login"));
        assert!(
            ready.contains("You own core/backend/domain logic, integration glue, and repeatable unit/integration/host tests"),
            "{ready}"
        );
        assert!(
            ready.contains("do not create or rewrite browser UI files"),
            "{ready}"
        );

        let implementer = step_ask(
            Status::Implementing,
            ActorRole::Implementer,
            Some("add-login"),
        );
        assert!(
            implementer.contains(
                "You own core/backend/domain logic, integration glue, and unit/integration/host tests"
            ),
            "{implementer}"
        );
        assert!(
            implementer.contains("do not take over browser UI"),
            "{implementer}"
        );
        assert!(
            implementer.contains("owned by another role"),
            "{implementer}"
        );
        assert!(
            implementer.contains("minimal boundary stubs needed by core tests are allowed"),
            "{implementer}"
        );
        assert!(implementer.contains("frontend engineer"), "{implementer}");

        let frontend = step_ask(
            Status::FrontendEngineer,
            ActorRole::FrontendEngineer,
            Some("add-login"),
        );
        assert!(frontend.contains("Own browser-delivered UI"), "{frontend}");
        assert!(
            frontend.contains("component tests, browser E2E tests, and UI evidence"),
            "{frontend}"
        );
        assert!(
            frontend
                .contains("do not rewrite backend/core code or README/API/runbook documentation"),
            "{frontend}"
        );
        assert!(
            frontend.contains("Record only minimal boundary stubs needed by"),
            "{frontend}"
        );
        assert!(frontend.contains("needfulness skip path"), "{frontend}");

        let writer = step_ask(
            Status::TechnicalWriter,
            ActorRole::TechnicalWriter,
            Some("add-login"),
        );
        assert!(writer.contains("Own documentation"), "{writer}");
        assert!(writer.contains("documentation-only changes"), "{writer}");
        assert!(writer.contains("README"), "{writer}");
        assert!(writer.contains("manual-smoke.md"), "{writer}");
        assert!(writer.contains("openspec/config.yaml"), "{writer}");
        assert!(
            writer.contains("do not rewrite application code or tests"),
            "{writer}"
        );
        assert!(
            writer.contains("Record only minimal boundary stubs needed by"),
            "{writer}"
        );
        assert!(writer.contains("needfulness skip path"), "{writer}");

        // Each role ask leaves the other roles' owned surfaces out of its own
        // ownership claims.
        assert!(
            !implementer.contains("Own browser-delivered UI"),
            "{implementer}"
        );
        assert!(!frontend.contains("Own documentation"), "{frontend}");
        assert!(
            !writer.contains("You own core/backend/domain logic"),
            "{writer}"
        );
    }

    #[tokio::test]
    async fn retry_prompt_includes_latest_failure_compact_memory_and_preflight() {
        let root = tempfile::tempdir().expect("tempdir").keep();
        let runner = turn_scripted_runner_with_config_root(
            section_library(),
            section_bundles(),
            Some(
                "unicron-practice: vol-01-code#1-1-clarity applied — first run\nunicron-verdict: ok",
            ),
            config(),
            Some(root.clone()),
        );
        let mut ticket = ticket_in(Status::Verifying);
        let first = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(first.kind, OutcomeKind::Completed);
        assert!(first.audit.as_ref().expect("first audit").memory_rebuilt);

        unicron_core::record_failure(
            &mut ticket,
            "latest blocker: plan missing executable from preflight",
            Vec::new(),
            Actor::agent(ActorRole::Verifier, "verifier-session"),
        )
        .expect("failure records on a verifying ticket");
        runner.gateway().inner.set_transcript(vec![
            assistant_entry(
                "unicron-practice: vol-01-code#1-1-clarity applied — reused compact memory\n\
                 unicron-verdict: failed: still blocked",
            ),
            idle_entry("run succeeded"),
        ]);

        let second = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        match second.kind {
            OutcomeKind::Failed { summary, .. } => {
                assert!(summary.contains("still blocked"), "{summary}");
            }
            other => panic!("expected failed retry verdict, got {other:?}"),
        }
        let audit = second.audit.as_ref().expect("retry audit");
        assert!(audit.memory_reused);
        assert!(!audit.memory_rebuilt);
        assert!(audit.base_memory_reused);
        assert!(!audit.base_memory_rebuilt);
        assert!(!audit.selection_ran);
        assert_eq!(audit.compact_attestations.len(), 1);
        assert_eq!(
            audit.compact_attestations[0].detail.as_deref(),
            Some("reused compact memory")
        );

        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 4, "two prompts per run");
        let retry = &prompts[3].1;
        assert!(
            retry.contains("## Previous verification attempt failed"),
            "{retry}"
        );
        assert!(
            retry.contains("latest blocker: plan missing executable from preflight"),
            "{retry}"
        );
        assert!(retry.contains("## Project memory guardrails"), "{retry}");
        assert!(retry.contains("Child body."), "{retry}");
        assert!(
            retry.contains("## Canonical environment preflight"),
            "{retry}"
        );
        assert!(retry.contains("cargo: available"), "{retry}");
        assert!(retry.contains("at most 8 decisive guardrails"), "{retry}");
        for (_, prompt) in &prompts {
            assert!(
                !prompt.starts_with("You are selecting best practices"),
                "retries reuse compact memory without selection turns: {prompt}"
            );
        }
        assert!(runner.gateway().inner.model_switches().is_empty());
    }

    #[test]
    fn proof_kind_defaults_to_evidence_binding_and_prompt_scopes_claims() {
        let legacy: IntentProofResult = serde_json::from_str(
            r#"{"verified":false,"change_id":"demo","claims":[],"proposal_sha256":null,"error":"boom","lean_version":null,"output":null}"#,
        )
        .expect("legacy proof decodes");
        assert_eq!(
            legacy.proof_kind,
            unicron_core::intent_proof::EVIDENCE_BINDING_PROOF_KIND
        );
        assert_eq!(legacy.proof_kind, "evidence_binding");
        assert_eq!(
            IntentProofResult::failed("demo", "x").proof_kind,
            "evidence_binding"
        );
        assert_eq!(
            fake_verified_proof(Path::new("."), "demo", Path::new("lean")).proof_kind,
            "evidence_binding"
        );

        let prompt = build_prompt(&ticket_in(Status::Verifying), ActorRole::Verifier);
        assert!(
            prompt.contains("evidence-binding Lean intent proof verification"),
            "{prompt}"
        );
        assert!(
            prompt.contains(
                "binding claim metadata, artifact digests, and recorded suite outcomes only, never proving runtime behavior or correctness"
            ),
            "{prompt}"
        );
        let implementer = build_prompt(&ticket_in(Status::Implementing), ActorRole::Implementer);
        assert!(
            !implementer.contains("evidence-binding Lean intent proof"),
            "{implementer}"
        );
    }

    #[test]
    fn prd_source_excerpt_is_rendered_briefly_in_ticket_context() {
        let mut ticket = ticket_in(Status::Implementing);
        ticket.intake = Some(
            unicron_core::Intake::from_parts(
                Some("cookie sign-in".to_string()),
                Vec::new(),
                Vec::new(),
            )
            .expect("intake")
            .with_source_excerpt(Some(
                "- prd.md:section 1: Users SHALL sign in with cookies.\n- prd.md:section 2: Sessions SHALL expire.".to_string(),
            )),
        );
        let prompt = build_prompt(&ticket, ActorRole::Implementer);
        assert!(prompt.contains("## Details and context"), "{prompt}");
        assert!(prompt.contains("- PRD source excerpt:"), "{prompt}");
        assert!(
            prompt.contains("Users SHALL sign in with cookies."),
            "{prompt}"
        );
        assert!(!prompt.contains("serialized_manifest"), "{prompt}");
        let mut excerpt_only = ticket_in(Status::Implementing);
        excerpt_only.intake = Some(unicron_core::Intake {
            goal: None,
            constraints: Vec::new(),
            acceptance: Vec::new(),
            source_excerpt: Some("- prd.md:1: Only excerpt".to_string()),
        });
        let prompt = build_prompt(&excerpt_only, ActorRole::Implementer);
        assert!(prompt.contains("Only excerpt"), "{prompt}");
    }

    #[test]
    fn turn_latency_summary_reports_turns_and_gap_percentiles() {
        let at = |ms: i64| {
            chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
                .unwrap()
                .with_timezone(&chrono::Utc)
                + chrono::Duration::milliseconds(ms)
        };
        let entries = vec![
            TranscriptEntry {
                speaker: "user".to_string(),
                content: "prompt".to_string(),
                at: at(0),
                model: None,
                previous_model: None,
                tools: Vec::new(),
            },
            TranscriptEntry {
                speaker: "assistant".to_string(),
                content: "one".to_string(),
                at: at(100),
                model: None,
                previous_model: None,
                tools: Vec::new(),
            },
            TranscriptEntry {
                speaker: "assistant".to_string(),
                content: "two".to_string(),
                at: at(400),
                model: None,
                previous_model: None,
                tools: Vec::new(),
            },
            TranscriptEntry {
                speaker: "user".to_string(),
                content: "more".to_string(),
                at: at(600),
                model: None,
                previous_model: None,
                tools: Vec::new(),
            },
        ];
        let summary = turn_latency_summary(&entries);
        assert_eq!(summary.assistant_turns, 2);
        assert_eq!(summary.median_gap_ms, Some(200));
        assert_eq!(summary.p90_gap_ms, Some(300));
        assert_eq!(summary.max_gap_ms, Some(300));
        let empty = turn_latency_summary(&[]);
        assert_eq!(empty.assistant_turns, 0);
        assert_eq!(empty.median_gap_ms, None);
        assert_eq!(empty.max_gap_ms, None);
    }

    #[test]
    fn shared_project_preflight_cache_is_written_and_injected_for_planners() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        assert!(project_preflight_summary_for_prompt(Some(root)).is_none());
        let change_dir = root.join("openspec/changes/add-login");
        std::fs::create_dir_all(&change_dir).expect("change dir");
        let preflight = preflight_with_tool("zip", true);
        std::fs::write(
            change_dir.join("environment-preflight.json"),
            serde_json::to_string_pretty(&preflight).unwrap(),
        )
        .expect("write change preflight");
        cache_project_preflight_from_change(root, "add-login");
        assert_eq!(unicron_core::read_project_preflight(root), Some(preflight));
        let summary = project_preflight_summary_for_prompt(Some(root)).expect("summary");
        assert!(summary.contains("zip: available"), "{summary}");
        let planner_prompt = build_task_prompt(
            &ticket_in(Status::Proposed),
            ActorRole::Planner,
            "",
            &[],
            Some(&summary),
            None,
        );
        assert!(
            planner_prompt.contains("## Shared project environment preflight"),
            "{planner_prompt}"
        );
        assert!(
            planner_prompt.contains("zip: available"),
            "{planner_prompt}"
        );
        assert!(
            planner_prompt.contains("do not repeat broad toolchain discovery"),
            "{planner_prompt}"
        );
        let verifier_prompt = build_task_prompt(
            &ticket_in(Status::Verifying),
            ActorRole::Verifier,
            "",
            &[],
            Some(&summary),
            None,
        );
        assert!(
            verifier_prompt.contains("## Canonical environment preflight"),
            "{verifier_prompt}"
        );
    }

    #[tokio::test]
    async fn planner_live_prompt_prefers_the_linked_change_preflight_over_the_project_cache() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let change_dir = root.join("openspec/changes/add-login");
        std::fs::create_dir_all(&change_dir).expect("change dir");
        let mut change_preflight = preflight_with_tool("zip", true);
        change_preflight.environment = "linked change canonical environment".to_string();
        std::fs::write(
            change_dir.join("environment-preflight.json"),
            serde_json::to_string_pretty(&change_preflight).expect("serialize change preflight"),
        )
        .expect("write change preflight");
        let mut cache_preflight = preflight_with_tool("zip", false);
        cache_preflight.environment = "stale cached project environment".to_string();
        write_project_preflight(root, &cache_preflight).expect("write project cache");

        let runner = test_runner_with_factory_root(Some(root.to_path_buf()));
        let mut ticket = Ticket::new("Ship login");
        ticket.attach_openspec("add-login", "INVEST proposal", Vec::new());
        ticket.environment_preflight = None;
        ticket.environment_preflight_error = None;

        let outcome = runner
            .run_step(&ticket, ActorRole::Planner, Role::Planner, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);

        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 2, "needfulness and task prompts");
        let task_prompt = &prompts[1].1;
        assert!(
            task_prompt.contains("## Change environment preflight"),
            "{task_prompt}"
        );
        assert!(
            task_prompt.contains("came from this ticket's linked change"),
            "{task_prompt}"
        );
        assert!(
            task_prompt.contains("linked change canonical environment"),
            "{task_prompt}"
        );
        assert!(
            task_prompt.contains("zip: available"),
            "change preflight wins over stale cache: {task_prompt}"
        );
        assert!(
            !task_prompt.contains("## Shared project environment preflight"),
            "{task_prompt}"
        );
        assert!(
            !task_prompt.contains("stale cached project environment"),
            "{task_prompt}"
        );
        assert!(
            task_prompt.contains("targeted read-only probes"),
            "{task_prompt}"
        );
    }

    #[tokio::test]
    async fn planner_live_prompt_uses_project_cache_fallback_when_no_change_preflight_exists() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let mut cache_preflight = preflight_with_tool("zip", true);
        cache_preflight.environment = "fallback project cache environment".to_string();
        write_project_preflight(root, &cache_preflight).expect("write project cache");

        let runner = test_runner_with_factory_root(Some(root.to_path_buf()));
        let mut ticket = Ticket::new("Ship login");
        ticket.attach_openspec("add-login", "INVEST proposal", Vec::new());
        ticket.environment_preflight = None;
        ticket.environment_preflight_error = None;

        let outcome = runner
            .run_step(&ticket, ActorRole::Planner, Role::Planner, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);

        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 2, "needfulness and task prompts");
        let task_prompt = &prompts[1].1;
        assert!(
            task_prompt.contains("## Shared project environment preflight"),
            "{task_prompt}"
        );
        assert!(
            task_prompt.contains("fallback cached project preflight"),
            "{task_prompt}"
        );
        assert!(
            task_prompt.contains("fallback project cache environment"),
            "{task_prompt}"
        );
        assert!(
            !task_prompt.contains("## Change environment preflight"),
            "{task_prompt}"
        );
        assert!(
            task_prompt.contains("targeted read-only probes"),
            "{task_prompt}"
        );
    }

    #[test]
    fn canonical_preflight_shape_and_verdict_wording_reach_planner_and_gatekeeper_prompts() {
        let idea = step_ask(Status::Idea, ActorRole::Planner, Some("add-login"));
        let unlinked = step_ask(Status::Idea, ActorRole::Planner, None);
        let proposed = step_ask(Status::Proposed, ActorRole::Gatekeeper, Some("add-login"));
        let ready = step_ask(Status::Ready, ActorRole::Gatekeeper, Some("add-login"));
        let unlinked_ready = step_ask(Status::Ready, ActorRole::Gatekeeper, None);
        for ask in [&idea, &unlinked, &proposed, &ready, &unlinked_ready] {
            for expected in [
                "\"schema\"",
                "\"environment\":\"<plain-string",
                "\"tools\"",
                "\"name\"",
                "\"available\"",
                "\"path\"",
                "\"version\"",
                "\"probe_command\"",
                "\"exit_code\"",
                "\"probe_output\"",
                "\"missing_required\"",
                "unicron host-exec <tool> ...",
                "host-bridge evidence",
                "Never rename keys",
                "probes",
                "executables",
                "probed_executables",
                "version_or_bounded_output",
                "host_bridge_probes",
                "wasm32-unknown-unknown",
                "Never request installation",
            ] {
                assert!(ask.contains(expected), "missing {expected:?}: {ask}");
            }
        }
        assert!(proposed.contains("failed naming the blocker"), "{proposed}");
        assert!(
            ready.contains("repair the linked change's verification-plan.json"),
            "{ready}"
        );
        assert!(
            ready.contains("do not implement application code"),
            "{ready}"
        );
        assert!(
            ready.contains("targeted read-only probes and the host bridge"),
            "{ready}"
        );
        assert!(
            ready.contains("preserve the recorded human approval"),
            "{ready}"
        );
        assert!(ready.contains(&format!("`{VERDICT_PREFIX} ok`")), "{ready}");
        assert!(
            ready.contains(&format!("`{VERDICT_PREFIX} failed: <summary>`")),
            "{ready}"
        );

        let proposed_ticket = ticket_in(Status::Proposed);
        let proposed_prompt = build_prompt(&proposed_ticket, ActorRole::Gatekeeper);
        assert!(
            proposed_prompt.contains("records a Proposed review refusal"),
            "{proposed_prompt}"
        );
        assert!(
            proposed_prompt
                .contains("leaves the ticket in Proposed for retry without counting as a repeated-failure block"),
            "{proposed_prompt}"
        );
        assert!(
            proposed_prompt.contains("still escalates immediately to blocked"),
            "{proposed_prompt}"
        );
    }

    #[test]
    fn environment_preflight_parse_error_is_surfaced_in_prompts() {
        let mut ticket = ticket_in(Status::Verifying);
        ticket.environment_preflight = None;
        ticket.environment_preflight_error = Some(
            "environment preflight `openspec/changes/add-login/environment-preflight.json` is \
             invalid: environment preflight records no probed executables"
                .to_string(),
        );
        for role in [ActorRole::Verifier, ActorRole::Implementer] {
            let prompt = build_prompt(&ticket, role);
            assert!(
                prompt.contains("## Environment preflight parse error"),
                "{role}: {prompt}"
            );
            assert!(
                prompt.contains("records no probed executables"),
                "{role}: {prompt}"
            );
            assert!(
                prompt.contains("Repair the artifact rather than assuming no preflight exists"),
                "{role}: {prompt}"
            );
        }
        let planner = build_prompt(&ticket, ActorRole::Planner);
        assert!(
            planner.contains("## Environment preflight parse error"),
            "{planner}"
        );
        assert!(
            planner.contains("records no probed executables"),
            "{planner}"
        );
    }

    #[tokio::test]
    async fn proposed_gatekeeper_failed_verdicts_are_review_refusals_without_failure_loop() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Proposed);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();

        let attempts = DEFAULT_FAILURE_THRESHOLD + 2;
        for i in 0..attempts {
            runner
                .gateway()
                .set_transcript(vec![assistant_entry(&format!(
                    "reviewed\nunicron-verdict: failed: review refusal {i}"
                ))]);
            runner
                .queue()
                .publish(WorkTrigger::for_status(ticket_id, Status::Proposed))
                .await
                .unwrap();
            runner.run_once().await.unwrap();

            let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
            assert_eq!(saved.status, Status::Proposed, "attempt {i}");
            assert_eq!(saved.consecutive_failures, 0, "attempt {i}");
            assert!(saved.failure_history.is_empty(), "attempt {i}");
            assert!(saved.blocked.is_none(), "attempt {i}");
            let refusal = saved
                .latest_gate_result(GateKind::Proposal)
                .expect("Proposal gate result recorded");
            assert!(!refusal.approved, "attempt {i}");
            assert_eq!(
                refusal.unmet_criteria,
                vec![format!("review refusal {i}")],
                "attempt {i}"
            );
            assert!(
                saved.events.iter().any(|event| matches!(
                    &event.kind,
                    EventKind::GateFailed {
                        gate: GateKind::Proposal,
                        unmet_criteria,
                    } if unmet_criteria == &vec![format!("review refusal {i}")]
                )),
                "attempt {i}"
            );
            assert!(
                saved.agent_activity().any(|event| matches!(
                    &event.kind,
                    EventKind::AgentAction {
                        action,
                        outcome: ActionOutcome::Failed,
                    } if action == step_action(ActorRole::Gatekeeper)
                )),
                "attempt {i}"
            );
            if i > 0 {
                let prompts = runner.gateway().prompts();
                let task_prompt = &prompts.last().expect("task prompt").1;
                assert!(
                    task_prompt.contains("## Previous review refusal"),
                    "attempt {i}: {task_prompt}"
                );
                assert!(
                    task_prompt.contains(&format!("review refusal {}", i - 1)),
                    "attempt {i}: {task_prompt}"
                );
            }
        }
    }

    #[tokio::test]
    async fn proposed_gatekeeper_infrastructure_failure_counts_as_a_failed_step() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Proposed);
        let ticket_id = ticket.id;
        let gate_results_before = ticket.gate_results.len();
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .gateway()
            .fail_open(unicron_core::GatewayError::Backend(
                "opencode is down".into(),
            ));
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Proposed))
            .await
            .unwrap();
        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Proposed);
        assert_eq!(saved.consecutive_failures, 1);
        assert_eq!(saved.failure_history.len(), 1);
        assert_eq!(
            saved.gate_results.len(),
            gate_results_before,
            "an infrastructure failure is not a Proposed review refusal"
        );
        assert!(!saved.events.iter().any(|event| matches!(
            &event.kind,
            EventKind::GateFailed {
                gate: GateKind::Proposal,
                ..
            }
        )));
    }

    #[tokio::test]
    async fn proposed_gatekeeper_silent_invalid_verdict_counts_as_a_failed_step() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Proposed);
        let ticket_id = ticket.id;
        let gate_results_before = ticket.gate_results.len();
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("reviewed without a verdict line")]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Proposed))
            .await
            .unwrap();
        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Proposed);
        assert_eq!(saved.consecutive_failures, 1);
        assert_eq!(saved.failure_history.len(), 1);
        assert!(
            saved.failure_history[0].summary.contains("no verdict line"),
            "{:?}",
            saved.failure_history[0].summary
        );
        assert_eq!(
            saved.gate_results.len(),
            gate_results_before,
            "a silent/invalid verdict is not a Proposed review refusal"
        );
        assert!(!saved.events.iter().any(|event| matches!(
            &event.kind,
            EventKind::GateFailed {
                gate: GateKind::Proposal,
                ..
            }
        )));
        let audit = latest_step_audit(&saved);
        assert_eq!(audit.failure_stage.as_deref(), Some("verdict_protocol"));
    }

    #[tokio::test]
    async fn proposed_gatekeeper_errored_or_interrupted_run_counts_as_a_failed_step() {
        for marker in ["run failed: provider crashed", "run interrupted"] {
            let runner = test_runner();
            let mut ticket = ticket_in(Status::Proposed);
            let ticket_id = ticket.id;
            let gate_results_before = ticket.gate_results.len();
            runner.repo().save(&mut ticket).await.unwrap();
            runner.gateway().set_transcript(vec![
                assistant_entry("reviewed\nunicron-verdict: failed: stale line"),
                idle_entry(marker),
            ]);
            runner
                .queue()
                .publish(WorkTrigger::for_status(ticket_id, Status::Proposed))
                .await
                .unwrap();
            runner.run_once().await.unwrap();

            let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
            assert_eq!(saved.status, Status::Proposed, "{marker}");
            assert_eq!(saved.consecutive_failures, 1, "{marker}");
            assert_eq!(saved.failure_history.len(), 1, "{marker}");
            assert!(
                saved.failure_history[0].summary.contains("run errored:"),
                "{marker}: {:?}",
                saved.failure_history[0].summary
            );
            assert_eq!(
                saved.gate_results.len(),
                gate_results_before,
                "{marker}: an errored/interrupted run is not a review refusal"
            );
            assert!(!saved.events.iter().any(|event| matches!(
                &event.kind,
                EventKind::GateFailed {
                    gate: GateKind::Proposal,
                    ..
                }
            )));
            let audit = latest_step_audit(&saved);
            assert_eq!(
                audit.failure_stage.as_deref(),
                Some("run_errored"),
                "{marker}"
            );
        }
    }

    #[tokio::test]
    async fn proposed_gatekeeper_contradictory_requirements_still_blocks_immediately() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Proposed);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "reviewed\nunicron-verdict: contradictory-requirements: conflicts with drop-legacy-auth",
        )]);
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Proposed))
            .await
            .unwrap();
        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Blocked);
        let blocked = saved.blocked.as_ref().expect("blocked");
        assert_eq!(blocked.case, EscalationCase::ContradictoryRequirements);
        assert_eq!(saved.consecutive_failures, 0);
        assert!(!saved.events.iter().any(|event| matches!(
            event.kind,
            EventKind::GateFailed {
                gate: GateKind::Proposal,
                ..
            }
        )));
    }

    fn checkpoint_runner(
        root: PathBuf,
        lifecycle: Arc<dyn ProjectLifecycle>,
        failure_threshold: u32,
        repo_log: Option<Arc<Mutex<Vec<String>>>>,
    ) -> RoleRunner<InMemoryWorkQueue, StubSessionGateway, LoggingRepo, CollectorFanout> {
        RoleRunner::new(
            InMemoryWorkQueue::new(),
            LoggingRepo {
                inner: InMemoryTicketRepository::new(),
                log: repo_log.unwrap_or_else(|| Arc::new(Mutex::new(Vec::new()))),
            },
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                factory_root: Some(root),
                proof_verifier: Some(fake_verified_proof),
                lifecycle: Some(lifecycle),
                failure_threshold,
                ..RunnerOptions::default()
            },
        )
    }

    struct CheckpointLifecycle {
        finalize_calls: Arc<Mutex<usize>>,
        checkpoint_calls: Arc<Mutex<Vec<(TicketId, PathBuf, Status)>>>,
        checkpoint_error: Option<String>,
        log: Option<Arc<Mutex<Vec<String>>>>,
    }

    impl ProjectLifecycle for CheckpointLifecycle {
        fn finalize_done<'a>(
            &'a self,
            ticket: &'a Ticket,
            _project_root: &'a Path,
        ) -> BoxFuture<'a, Result<LifecycleReport, String>> {
            Box::pin(async move {
                *self.finalize_calls.lock().unwrap() += 1;
                let change_id = ticket
                    .openspec
                    .as_ref()
                    .map(|link| link.change_id.clone())
                    .unwrap_or_default();
                Ok(unicron_core::test_support::passing_lifecycle(&change_id))
            })
        }

        fn checkpoint_implementation<'a>(
            &'a self,
            ticket: &'a Ticket,
            project_root: &'a Path,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                if let Some(log) = &self.log {
                    log.lock().unwrap().push("checkpoint".to_string());
                }
                self.checkpoint_calls.lock().unwrap().push((
                    ticket.id,
                    project_root.to_path_buf(),
                    ticket.status,
                ));
                match &self.checkpoint_error {
                    Some(error) => Err(error.clone()),
                    None => Ok(()),
                }
            })
        }
    }

    #[tokio::test]
    async fn implementation_checkpoint_runs_once_with_root_before_save_and_advance() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let log = Arc::new(Mutex::new(Vec::new()));
        let finalize_calls = Arc::new(Mutex::new(0));
        let checkpoint_calls = Arc::new(Mutex::new(Vec::new()));
        let lifecycle = Arc::new(CheckpointLifecycle {
            finalize_calls: finalize_calls.clone(),
            checkpoint_calls: checkpoint_calls.clone(),
            checkpoint_error: None,
            log: Some(log.clone()),
        });
        let runner = checkpoint_runner(
            root.clone(),
            lifecycle,
            DEFAULT_FAILURE_THRESHOLD,
            Some(log.clone()),
        );
        let mut ticket = ticket_in(Status::Implementing);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        log.lock().unwrap().clear();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        assert_eq!(
            *log.lock().unwrap(),
            vec!["checkpoint".to_string(), "save".to_string()],
            "checkpoint runs before the outcome is persisted and status advances"
        );
        {
            let calls = checkpoint_calls.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].0, ticket_id);
            assert_eq!(calls[0].1, root);
            assert_eq!(calls[0].2, Status::Implementing);
        }
        assert_eq!(*finalize_calls.lock().unwrap(), 0);
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::FrontendEngineer);
        let delegated = runner
            .queue()
            .receive()
            .await
            .unwrap()
            .expect("delegated trigger");
        assert_eq!(delegated.status, Status::FrontendEngineer);
    }

    #[tokio::test]
    async fn implementation_checkpoint_failure_fails_the_step_and_does_not_advance() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let finalize_calls = Arc::new(Mutex::new(0));
        let checkpoint_calls = Arc::new(Mutex::new(Vec::new()));
        let lifecycle = Arc::new(CheckpointLifecycle {
            finalize_calls: finalize_calls.clone(),
            checkpoint_calls: checkpoint_calls.clone(),
            checkpoint_error: Some("git commit failed".to_string()),
            log: None,
        });
        let runner = checkpoint_runner(root, lifecycle, DEFAULT_FAILURE_THRESHOLD, None);
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("implemented\nunicron-verdict: ok")]);
        let mut ticket = ticket_in(Status::Implementing);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        assert_eq!(checkpoint_calls.lock().unwrap().len(), 1);
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(
            saved.status,
            Status::Implementing,
            "no advance on checkpoint error"
        );
        assert_eq!(saved.consecutive_failures, 1);
        assert_eq!(saved.failure_history.len(), 1);
        assert!(
            saved.failure_history[0]
                .summary
                .contains("implementation checkpoint failed: git commit failed"),
            "{:?}",
            saved.failure_history[0].summary
        );
        assert!(saved.events.iter().any(|event| matches!(
            &event.kind,
            EventKind::AgentAction {
                action,
                outcome: ActionOutcome::Failed,
            } if action == step_action(ActorRole::Implementer)
        )));
        let audit = saved
            .events
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                EventKind::BestPracticesAudit { audit } => Some(audit),
                _ => None,
            })
            .expect("audit preserved on failed checkpoint");
        assert_eq!(audit.outcome, StepOutcome::Failed);
        assert_eq!(
            audit.failure_stage.as_deref(),
            Some("implementation_checkpoint")
        );
        assert!(runner.queue().receive().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn skipped_implementation_handoff_checkpoints_before_advancing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let finalize_calls = Arc::new(Mutex::new(0));
        let checkpoint_calls = Arc::new(Mutex::new(Vec::new()));
        let lifecycle = Arc::new(CheckpointLifecycle {
            finalize_calls: finalize_calls.clone(),
            checkpoint_calls: checkpoint_calls.clone(),
            checkpoint_error: None,
            log: None,
        });
        let runner = checkpoint_runner(root, lifecycle, DEFAULT_FAILURE_THRESHOLD, None);
        runner
            .gateway()
            .set_needfulness_reply("unicron-needfulness: not-needed: already complete");
        let mut ticket = ticket_in(Status::Implementing);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        assert_eq!(
            checkpoint_calls.lock().unwrap().len(),
            1,
            "skipped implementation handoff must checkpoint before advancing"
        );
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::FrontendEngineer);
    }

    #[tokio::test]
    async fn failed_checkpoint_then_skipped_retry_still_checkpoints_and_blocks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let finalize_calls = Arc::new(Mutex::new(0));
        let checkpoint_calls = Arc::new(Mutex::new(Vec::new()));
        let lifecycle = Arc::new(CheckpointLifecycle {
            finalize_calls: finalize_calls.clone(),
            checkpoint_calls: checkpoint_calls.clone(),
            checkpoint_error: Some("git commit failed".to_string()),
            log: None,
        });
        let runner = checkpoint_runner(root, lifecycle, DEFAULT_FAILURE_THRESHOLD, None);
        runner
            .gateway()
            .set_transcript(vec![assistant_entry("implemented\nunicron-verdict: ok")]);
        let mut ticket = ticket_in(Status::Implementing);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();
        assert_eq!(checkpoint_calls.lock().unwrap().len(), 1);
        let after_failure = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(after_failure.status, Status::Implementing);

        // Retry answers not-needed/already-complete. The skipped implementation
        // handoff must still checkpoint outstanding work, so the checkpoint
        // failure also blocks the advance.
        runner
            .gateway()
            .set_needfulness_reply("unicron-needfulness: not-needed: already complete");
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .unwrap();

        runner.run_once().await.unwrap();
        assert_eq!(checkpoint_calls.lock().unwrap().len(), 2);
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(
            saved.status,
            Status::Implementing,
            "skipped handoff must not advance when the checkpoint fails"
        );
        assert_eq!(saved.consecutive_failures, 2);
        assert!(
            saved.failure_history.iter().all(|failure| failure
                .summary
                .contains("implementation checkpoint failed: git commit failed")),
            "{:?}",
            saved.failure_history
        );
        assert!(runner.queue().receive().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn existing_lifecycle_test_structs_get_the_default_noop_checkpoint() {
        let ticket = ticket_in(Status::Implementing);
        let root = Path::new(".");
        assert!(
            PassingLifecycle
                .checkpoint_implementation(&ticket, root)
                .await
                .is_ok()
        );
        let calls = Arc::new(Mutex::new(0));
        let recording = RecordingLifecycle {
            calls: calls.clone(),
            outcome: LifecycleOutcome::Completed,
        };
        assert!(
            recording
                .checkpoint_implementation(&ticket, root)
                .await
                .is_ok()
        );
        assert_eq!(*calls.lock().unwrap(), 0);
        let archiving = ArchivingLifecycle {
            calls: Arc::new(Mutex::new(0)),
            fail_first: false,
        };
        assert!(
            archiving
                .checkpoint_implementation(&ticket, root)
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn ready_gatekeeper_remediation_repairs_dor_and_advances_to_implementing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let change_dir = root.join("openspec/changes/add-login");
        std::fs::create_dir_all(&change_dir).expect("change dir");
        let runner = test_runner_with_factory_root(Some(root.to_path_buf()));
        let mut ticket = ticket_in(Status::Ready);
        ticket.verification_plan = None;
        ticket.environment_preflight = None;
        ticket.environment_preflight_error = None;
        assert!(matches!(
            machine::advance(
                &mut ticket,
                Status::Implementing,
                Actor::system(),
                &RuleBasedGateDecider
            ),
            Err(TransitionError::GateRefused {
                gate: GateKind::DefinitionOfReady,
                ..
            })
        ));
        std::fs::write(
            change_dir.join("verification-plan.json"),
            serde_json::to_vec(&unicron_core::test_support::passing_verification_plan(
                false,
            ))
            .expect("serialize plan"),
        )
        .expect("write plan");
        std::fs::write(
            change_dir.join("environment-preflight.json"),
            serde_json::to_vec(&unicron_core::test_support::passing_preflight())
                .expect("serialize preflight"),
        )
        .expect("write preflight");
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger {
                role: Some(ActorRole::Gatekeeper),
                ..WorkTrigger::for_status(ticket_id, Status::Ready)
            })
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Implementing);
        assert!(
            saved.approval.is_some(),
            "recorded human approval preserved"
        );
        assert!(saved.verification_plan.is_some());
        assert!(saved.environment_preflight.is_some());
        assert!(
            saved
                .latest_gate_result(GateKind::DefinitionOfReady)
                .expect("DoR evaluated")
                .approved
        );
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 2, "needfulness and task prompts");
        let needfulness_prompt = &prompts[0].1;
        let task_prompt = &prompts[1].1;
        assert!(
            needfulness_prompt.contains("repair the linked change's verification-plan.json"),
            "{needfulness_prompt}"
        );
        assert!(
            needfulness_prompt.contains("do not implement application code"),
            "{needfulness_prompt}"
        );
        assert!(
            needfulness_prompt.contains("probe_command"),
            "canonical preflight shape in remediation step ask: {needfulness_prompt}"
        );
        assert!(
            task_prompt.contains("## Definition of Ready refusal"),
            "{task_prompt}"
        );
        assert!(
            task_prompt.contains("repair the linked change's verification-plan.json"),
            "{task_prompt}"
        );
        assert!(
            task_prompt.contains("do not implement application code"),
            "{task_prompt}"
        );
        let delegated = runner
            .queue()
            .receive()
            .await
            .unwrap()
            .expect("delegated trigger");
        assert_eq!(delegated.status, Status::Implementing);
        assert_eq!(delegated.role, Some(ActorRole::Implementer));
    }

    #[tokio::test]
    async fn ready_gatekeeper_remediation_still_refused_counts_failure_and_blocks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let change_dir = root.join("openspec/changes/add-login");
        std::fs::create_dir_all(&change_dir).expect("change dir");
        let runner: RoleRunner<
            InMemoryWorkQueue,
            StubSessionGateway,
            InMemoryTicketRepository,
            CollectorFanout,
        > = RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                factory_root: Some(root.to_path_buf()),
                proof_verifier: Some(fake_verified_proof),
                lifecycle: passing_lifecycle_option(),
                failure_threshold: 0,
                ..RunnerOptions::default()
            },
        );
        let mut ticket = ticket_in(Status::Ready);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner
            .queue()
            .publish(WorkTrigger {
                role: Some(ActorRole::Gatekeeper),
                ..WorkTrigger::for_status(ticket_id, Status::Ready)
            })
            .await
            .unwrap();

        runner.run_once().await.unwrap();

        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::Blocked);
        let blocked = saved.blocked.as_ref().expect("blocked");
        assert_eq!(blocked.case, EscalationCase::RepeatedlyFailingLoop);
        assert_eq!(saved.consecutive_failures, 1);
        assert_eq!(saved.failure_history.len(), 1);
        assert!(
            saved.failure_history[0]
                .summary
                .contains("the definition-of-ready gate refused the remediation"),
            "{:?}",
            saved.failure_history[0].summary
        );
        assert!(
            saved.failure_history[0]
                .evidence
                .iter()
                .any(|item| item.contains("verification plan")
                    || item.contains("environment preflight")),
            "{:?}",
            saved.failure_history[0].evidence
        );
        let activity: Vec<_> = saved.agent_activity().collect();
        assert!(
            activity.iter().any(|event| matches!(
                &event.kind,
                EventKind::AgentAction {
                    action,
                    outcome: ActionOutcome::Failed,
                } if action == step_action(ActorRole::Gatekeeper)
            )),
            "failed remediation action recorded"
        );
        assert!(runner.queue().receive().await.unwrap().is_none());
    }

    #[test]
    fn planner_prompt_forbids_sibling_scans_and_full_manifest_dumps() {
        let prompt = build_prompt(&ticket_in(Status::Proposed), ActorRole::Planner);
        assert!(
            prompt.contains("Do not scan sibling tickets' proposals, designs, tasks, preflights"),
            "{prompt}"
        );
        assert!(
            prompt.contains("never dump the full PRD manifest or source document"),
            "{prompt}"
        );
    }
}
