//! Role runner (task 6.2): the observer-pattern worker.
//!
//! Consume a work trigger → open an OpenCode session with the role's agent
//! definition and configured model → deliver the ticket's proposal and
//! documentation as context → read the transcript → publish the step's result
//! events (audit + board fan-out), advancing the pipeline and delegating to
//! the next role when the step completes.
//!
//! # Bestpractices selection, budget, and model switching
//!
//! When a bestpractices sidecar library is loaded, a role step runs two
//! tool-free selection turns in the same session before the task turn: the
//! document-selection turn names the documents needed for the role and ticket,
//! and the piece-pruning turn prunes them to the pieces needed for the context.
//! The piece catalog carries each piece's character length and the catalog
//! total, and the piece prompt states the configured character budget
//! ([`DEFAULT_PIECE_BUDGET_CHARS`] unless the server wiring overrides it) and
//! asks for ids ordered by necessity, explaining that the runner applies the
//! ordered selection as a budget prefix and that fewer genuinely necessary
//! pieces are preferred to filling the budget. Resolved pieces are applied in
//! selection order until the next piece would exceed the remaining budget;
//! that piece and every later selection are omitted with a warning while the
//! step proceeds with the kept pieces (design D1).
//!
//! When the configuration resolves an explicit selection model for the role
//! (role override or instance default; see [`RoleModels::selection_model_for`])
//! and selection turns run, the runner switches the session to that model
//! before the first selection prompt and restores the role's task model before
//! delivering the task prompt. A failure of either switch fails the step
//! naming the model-switch failure and delivers no later prompt. Without an
//! explicit selection model — or without a non-empty library — no switch calls
//! occur (design D2).
//!
//! # Prompt economy
//!
//! Selection prompts require only the marker line (no prose, explanations, or
//! extra lines). After selection turns delivered the ticket context in the
//! same session, the task prompt reuses that context: it omits the repeated
//! ticket intro/details while keeping the applied pieces, verifier retry
//! context, role instructions, step ask, verdict protocol, and operating
//! rules; without selection turns the task prompt keeps the full ticket
//! context. Ticket details are deduplicated so a current-state document that
//! also appears among supplemental docs is rendered once (design D3). Task
//! prompts carry concise operating rules (pinned versions, single-default
//! decisions, no re-deriving context, bounded environment probes, avoiding
//! redundant workflow-guide reads and duplicate build/test runs, CodeGraph
//! scope with direct-read fallback, byte-check tools), with planner prompts
//! pinning exact versions in `design.md` for downstream roles.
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
use std::sync::Mutex;
use std::time::Duration;

use futures_util::future::BoxFuture;
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use tracing::{debug, info, warn};
use unicron_config::{Role, SidecarLibrary, SidecarSection};
use unicron_core::{
    ActionOutcome, Actor, ActorRole, BestPracticesAudit, DEFAULT_FAILURE_THRESHOLD, DomainEvent,
    EventKind, GateKind, Intake, IntentProofResult, KeptPieceAudit, LifecycleReport,
    OmittedPieceAudit, PracticeAttestation, PracticeAttestationStatus, QaAdherence,
    RuleBasedGateDecider, SessionGateway, SessionRequest, Status, StepOutcome, StorageError,
    Ticket, TicketId, TicketRepository, TranscriptEntry, TransitionError, WorkQueue, WorkTrigger,
    apply_change_artifacts, change_ids_on_disk, check_definition_of_done_without_lifecycle,
    escalate, machine, proposal_awaiting_approval, read_change_artifacts, read_test_results,
    read_verification_plan, valid_change_id,
};

use crate::engine::{EscalationEngine, OutcomeKind, RoleOutcome};
use crate::error::OrchestrationError;
use crate::fanout::EventFanout;
use crate::gateway::{SPEAKER_IDLE, run_marker_failure};
use crate::models::{RoleModels, config_role};

/// Prefix of the machine-readable verdict line an agent ends its final
/// message with (see the module docs for the grammar).
pub const VERDICT_PREFIX: &str = "unicron-verdict:";

/// Prefix of the machine-readable bestpractices document selection line the
/// role agent answers the document-selection turn with.
pub const DOCUMENTS_PREFIX: &str = "unicron-documents:";

/// Prefix of the machine-readable bestpractices piece selection line the role
/// agent answers the piece-pruning turn with.
pub const PIECES_PREFIX: &str = "unicron-pieces:";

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
    /// `unicron-verdict: not-needed: <reason>`: the agent judged the ticket
    /// not needed for its role and skipped the role work without modifying
    /// files (design D3).
    NotNeeded { reason: String },
    /// `unicron-verdict: host-tool-missing: <tool>`: a required host tool is
    /// unavailable, so the runner asks the host bridge to provide it.
    HostToolMissing { tool: String },
}

/// Parses the step's verdict out of a transcript: the run's terminal idle
/// marker decides first — an errored or interrupted run is a failed step
/// whatever any assistant message said before it (honest-step-completion
/// D1) — then the last verdict line of the last assistant message. No
/// assistant message, no verdict line, and an unrecognized marker are all
/// failed steps too (D2): a finished-but-silent run is a protocol violation,
/// and the escalation engine is the existing handler for that.
pub fn parse_verdict(transcript: &[TranscriptEntry]) -> Verdict {
    if let Some(failure) = transcript
        .iter()
        .rev()
        .find(|entry| entry.speaker == SPEAKER_IDLE)
        .and_then(|entry| run_marker_failure(&entry.content))
    {
        return Verdict::Failed {
            summary: format!("run errored: {failure}"),
        };
    }
    let Some(entry) = transcript
        .iter()
        .rev()
        .find(|entry| entry.speaker == "assistant")
    else {
        return Verdict::Failed {
            summary: "the transcript has no assistant message".to_string(),
        };
    };
    let Some(line) = entry
        .content
        .lines()
        .rev()
        .find(|line| normalize_verdict_line(line).starts_with(VERDICT_PREFIX))
    else {
        return Verdict::Failed {
            summary: "the final assistant message has no verdict line".to_string(),
        };
    };
    parse_verdict_line(line).unwrap_or_else(|| {
        debug!(line, "unrecognized verdict marker counts as a failure");
        Verdict::Failed {
            summary: "the verdict line was not recognized".to_string(),
        }
    })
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
        head if head.eq_ignore_ascii_case("not-needed") => Some(Verdict::NotNeeded {
            reason: detail.unwrap_or_else(|| "agent reported the ticket is not needed".into()),
        }),
        head if head.eq_ignore_ascii_case("host-tool-missing") => {
            let tool = detail.as_deref()?.split_whitespace().next()?;
            valid_host_tool_name(tool).then(|| Verdict::HostToolMissing {
                tool: tool.to_string(),
            })
        }
        _ => None,
    }
}

/// A host tool name is a single plain token: starts with an ASCII letter or
/// digit and continues with ASCII letters, digits, `.`, `_`, `+`, or `-`. No
/// path separators or whitespace.
fn valid_host_tool_name(tool: &str) -> bool {
    let mut chars = tool.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

/// Parses the bestpractices document selection out of the document-selection
/// turn's transcript: the terminal idle marker decides a failed run first (as
/// for verdicts), then the last assistant message's `unicron-documents:` line.
/// `Err` carries the protocol violation summary; `unicron-documents: none` or
/// an empty marker yields an empty selection.
pub fn parse_document_selection(transcript: &[TranscriptEntry]) -> Result<Vec<String>, String> {
    parse_selection_marker(
        transcript,
        DOCUMENTS_PREFIX,
        "bestpractices document selection",
    )
}

/// Parses the bestpractices piece selection out of the piece-pruning turn's
/// transcript: the terminal idle marker decides a failed run first (as for
/// verdicts), then the last assistant message's `unicron-pieces:` line.
/// `Err` carries the protocol violation summary; `unicron-pieces: none` or an
/// empty marker yields an empty selection.
pub fn parse_piece_selection(transcript: &[TranscriptEntry]) -> Result<Vec<String>, String> {
    parse_selection_marker(transcript, PIECES_PREFIX, "bestpractices piece selection")
}

fn parse_selection_marker(
    transcript: &[TranscriptEntry],
    prefix: &str,
    label: &str,
) -> Result<Vec<String>, String> {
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
        .find(|line| line.trim().starts_with(prefix))
    else {
        return Err(format!("the assistant message has no {label} line"));
    };
    let rest = line.trim().strip_prefix(prefix).unwrap_or_default().trim();
    parse_selection_ids(rest, prefix == PIECES_PREFIX)
}

fn parse_selection_ids(rest: &str, pieces: bool) -> Result<Vec<String>, String> {
    let trimmed = rest
        .trim()
        .trim_matches(|ch| matches!(ch, '`' | '"' | '\''));
    let bracket_stripped = trimmed
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(trimmed)
        .trim();
    if bracket_stripped.is_empty()
        || bracket_stripped.eq_ignore_ascii_case("none")
        || bracket_stripped.eq_ignore_ascii_case("none.")
    {
        return Ok(Vec::new());
    }
    let mut ids = Vec::new();
    for raw in bracket_stripped.split(',') {
        let id = raw
            .trim()
            .trim_matches(|ch| matches!(ch, '`' | '"' | '\'' | '[' | ']' | '.'))
            .trim();
        let valid_document = |document: &str| {
            !document.is_empty()
                && !document.chars().any(|ch| ch.is_whitespace() || ch == '#')
                && !document.eq_ignore_ascii_case("none")
        };
        let valid = if pieces {
            id.split_once('#').is_some_and(|(document, heading)| {
                valid_document(document)
                    && !heading.is_empty()
                    && heading
                        .chars()
                        .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
            })
        } else {
            valid_document(id)
        };
        if !valid {
            return Err(format!("invalid bestpractices selection id: {id}"));
        }
        if !ids.iter().any(|existing| existing == id) {
            ids.push(id.to_string());
        }
    }
    Ok(ids)
}

/// Parsed per-piece attestations and verifier QA adherence from a role's
/// final assistant message (audit-factory-runs design D4).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedPracticeAttestations {
    /// Attestations keyed by kept piece id; unknown piece ids are excluded.
    pub attestations: HashMap<String, PracticeAttestation>,
    /// Attestation lines naming piece ids not kept for the step, in encounter
    /// order; the caller logs them as warnings.
    pub unknown_piece_ids: Vec<String>,
    /// The verifier's QA adherence line when one was present.
    pub qa: Option<QaAdherence>,
}

/// Parses an attestation line:
/// `unicron-practice: <piece-id> applied — <evidence>` or
/// `unicron-practice: <piece-id> n/a — <reason>`. Spacing and common dash/colon
/// separators are tolerated.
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
        let remainder = strip_status_keyword(after_id, "n/a")
            .or_else(|| strip_status_keyword(after_id, "not applicable"))
            .or_else(|| strip_status_keyword(after_id, "not-applicable"))?;
        (PracticeAttestationStatus::NotApplicable, remainder)
    };
    let detail = strip_status_separator(remainder);
    let evidence = if detail.is_empty() {
        return None;
    } else {
        Some(detail.to_string())
    };
    Some((id.to_string(), PracticeAttestation { status, evidence }))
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

/// Parses attestation and QA lines from the final assistant message of
/// `transcript`, matching attestations against `kept_ids`. Kept ids without a
/// valid line are absent from `attestations` (the caller marks them missing);
/// unknown ids are reported separately and never added to the attestations.
pub fn parse_practice_attestations(
    transcript: &[TranscriptEntry],
    kept_ids: &[String],
) -> ParsedPracticeAttestations {
    let kept: HashSet<&str> = kept_ids.iter().map(String::as_str).collect();
    let mut parsed = ParsedPracticeAttestations::default();
    let mut unknown_seen: HashSet<String> = HashSet::new();
    let Some(entry) = transcript
        .iter()
        .rev()
        .find(|entry| entry.speaker == "assistant")
    else {
        return parsed;
    };
    for line in entry.content.lines() {
        if let Some((id, attestation)) = parse_practice_attestation_line(line) {
            if kept.contains(id.as_str()) {
                parsed.attestations.insert(id, attestation);
            } else if unknown_seen.insert(id.clone()) {
                parsed.unknown_piece_ids.push(id);
            }
        }
        if let Some(qa) = parse_qa_line(line) {
            parsed.qa = Some(qa);
        }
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

/// Whether a post-verification change to `relative_path` is allowed:
/// markdown documentation anywhere, plus non-protected artifacts under the
/// ticket's linked change directory (or markdown only when unlinked).
fn post_verification_change_allowed(relative_path: &str, change_id: Option<&str>) -> bool {
    let is_markdown = Path::new(relative_path)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"));
    if let Some(change_id) = change_id {
        let prefix = format!("openspec/changes/{change_id}/");
        if let Some(inner) = relative_path.strip_prefix(&prefix) {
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

/// Default character budget for applied bestpractices pieces (design D1):
/// resolved pieces are applied in selection order while their verbatim text
/// fits; the first piece that would exceed the remaining budget and every
/// later selection are omitted with a warning. The server wiring resolves
/// `UNICRON_BESTPRACTICES_PIECE_BUDGET_CHARS` and passes the override in
/// [`RunnerOptions::piece_budget_chars`]; this const is the fallback default.
pub const DEFAULT_PIECE_BUDGET_CHARS: usize = 12_000;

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
const VERIFICATION_PLAN_SHAPE: &str = r#"Write verification-plan.json in exactly this snake_case shape (all suite evidence values are strings, test_paths contain repository-relative paths, and environment is a plain string summary):
{"unit":{"command":"<exact command>","runnable":true,"evidence":"<how runnability was confirmed>","test_paths":["<repo-relative test path>"]},"integration":{"command":"<exact command>","runnable":true,"evidence":"<how runnability was confirmed>","test_paths":["<repo-relative test path>"]},"e2e":{"command":"<exact command>","runnable":true,"evidence":"<how runnability was confirmed>","test_paths":["<repo-relative test path>"]},"environment":"<plain-string execution environment summary>"}
Include the e2e suite when the ticket is dashboard-facing; for a non-dashboard ticket omit e2e or record it with runnable:false and evidence explaining why it is not applicable, and keep any listed test_paths repository-relative. Use snake_case keys (test_paths, evidence, e2e, environment), never camelCase aliases such as testPaths/capabilityEvidence/browser_e2e, and never an object environment."#;

const SPECIALIST_PROPORTIONALITY_GUIDANCE: &str = " Scale the deliverable to the ticket's actual risk and blast radius: keep it concise, avoid duplicating proposal, design, or evidence artifacts, cite existing artifacts instead of hardcoding paths that will move on archive, and when no role-specific obligation or surface applies, make no file changes and end with `unicron-verdict: not-needed: <reason>`.";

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
                 documentation alongside them in that change directory. Also create \
                 openspec/changes/{change_id}/verification-plan.json naming runnable unit and \
                 integration commands (plus browser E2E when dashboard-facing), confirmed \
                 runnable in this environment with capability evidence and repository-relative \
                 test paths; if a required capability is missing, record runnable:false with \
                 the reason honestly instead of claiming it. {VERIFICATION_PLAN_SHAPE}"
            ),
            None => format!(
                "Draft the OpenSpec proposal for this idea in INVEST format and break it down \
                 atomically so the Definition of Ready can be met. Also plan repeatable \
                 verification in verification-plan.json: runnable test commands, capability \
                 evidence, and repository-relative test paths. {VERIFICATION_PLAN_SHAPE}"
            ),
        },
        (Status::Proposed, ActorRole::Gatekeeper) => {
            format!(
                "Review the proposal: assess atomicity, prepare the Definition of Ready inputs, \
                 confirm or correct the change's verification-plan.json so every required suite \
                 is runnable in this environment with evidence and repository-relative test \
                 paths, and flag any contradiction with current or past requirements. If a \
                 required capability cannot be established, end with failed naming the blocker \
                 instead of passing silently. {VERIFICATION_PLAN_SHAPE}"
            )
        }
        (Status::Ready, ActorRole::Implementer) => {
            "Confirm the Definition of Ready is met — including the runnable verification \
             plan — and begin implementing the proposal, writing repeatable smoke and E2E \
             tests into the planned repository paths."
                .to_string()
        }
        (Status::Implementing, ActorRole::Implementer) => {
            "Implement the proposal and prove the change with repeatable unit and integration \
             tests in the repository (and browser E2E when dashboard-facing) at the planned \
             paths, saving evidence under the change's evidence directory; never use /tmp for \
             harnesses or evidence."
                .to_string()
        }
        (Status::Verifying, ActorRole::Verifier) => {
            "Run the test suites required by the verification plan, save repeatable evidence \
             inside the repository, record honest suite statuses and results in the linked \
             OpenSpec change directory's `test-results.json`, and report pass/fail with \
             evidence. Unicron handles the post-Done project lifecycle (archive, guidance, \
             commit); do not archive or commit yourself."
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
            "Implement the frontend user interface for this ticket, add component and E2E \
             tests in the repository, and save UI evidence logs.",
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
            "Write and update the technical documentation for this ticket — README, API \
             docs, and runbooks — in repository docs, recording documentation evidence \
             with the change. Link capability contracts to stable \
             `openspec/specs/<capability>/spec.md` paths instead of active change-delta \
             paths, remove TBD placeholders and volatile git metadata from docs, and keep \
             the project's `openspec/config.yaml` context current.",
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
    (!lines.is_empty()).then(|| format!("\n## Details and context\n{}\n", lines.join("\n")))
}

fn push_ticket_intro(prompt: &mut String, ticket: &Ticket, role: ActorRole) {
    prompt.push_str(&format!(
        "You are acting as the {role} for ticket {} (\"{}\"), currently in status {}.\n",
        ticket.id, ticket.title, ticket.status
    ));
}

/// The ticket-specific context shared by the selection and task prompts:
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

/// The document-selection prompt delivered before a role's piece-pruning and
/// task prompts: the ticket's task context and the sidecar document catalog,
/// asking the role agent to name only the bestpractices documents necessary
/// for the ticket being worked.
fn build_document_selection_prompt(ticket: &Ticket, role: ActorRole, catalog: &str) -> String {
    let mut prompt = String::new();
    prompt.push_str(&format!(
        "You are selecting best practices documents before acting as the {role} for ticket {} \
         (\"{}\"), currently in status {}.\n",
        ticket.id, ticket.title, ticket.status
    ));
    push_ticket_details(&mut prompt, ticket);
    prompt.push_str(&format!(
        "\n## Best practices document selection\n\
         Your step is: {}\n\n\
         Before performing that step, evaluate each bestpractices document in the catalog for \
         relevance to your role as the {role} and to the task this ticket requests. Choose only \
         the documents genuinely necessary for this agent's role and this ticket; do not select \
         unrelated documents or repository-level guidance. You will next prune the selected \
         documents to only the pieces your context needs, and those pieces will be provided in \
         a later message.\n\n\
         ## Best practices document catalog\n{}\n\n\
         Reply with ONLY the marker line in exactly this format — no prose, no explanations, \
         no extra lines:\n\
         `{DOCUMENTS_PREFIX} <document-id>, <document-id>, ...`\n\
         Use `{DOCUMENTS_PREFIX} none` if no document is necessary. Do not perform the step yet \
         and do not write or edit files yet.\n",
        step_ask(
            ticket.status,
            role,
            ticket.openspec.as_ref().map(|link| link.change_id.as_str())
        ),
        catalog.trim()
    ));
    prompt
}

/// The piece-pruning prompt delivered after document selection: the ticket's
/// task context and the piece catalog restricted to the selected documents,
/// asking the role agent to prune to only the pieces needed for its context.
/// The prompt states the applicable character budget, asks for piece ids
/// ordered by necessity (most necessary first), and explains that the runner
/// applies the ordered selection as a budget prefix without requiring exact
/// sum arithmetic; fewer genuinely necessary pieces are preferred over filling
/// the budget.
fn build_piece_selection_prompt(
    ticket: &Ticket,
    role: ActorRole,
    catalog: &str,
    budget_chars: usize,
) -> String {
    let mut prompt = String::new();
    prompt.push_str(&format!(
        "You are pruning selected best practices documents for the {role} for ticket {} \
         (\"{}\"), currently in status {}.\n",
        ticket.id, ticket.title, ticket.status
    ));
    prompt.push_str(&format!(
        "\n## Best practices piece selection\n\
         Your step is: {}\n\n\
         Using the ticket context already in this session, evaluate each piece in the selected \
         documents below for relevance to the current {role}'s role and this ticket, and prune \
         to only the pieces needed for that context. Select only the pieces genuinely necessary \
         for this agent's role and this ticket; do not include unrelated pieces from those \
         documents. The full text of the pieces you select will be provided in the next \
         message.\n\n\
         The piece catalog shows each piece's character length and the total character length. \
         The applicable character budget is {budget_chars} characters. Order the selected piece \
         ids by necessity, most necessary first; the runner applies your ordered selection as a \
         prefix that fits the budget, so you do not need to compute exact sums. Select only \
         pieces genuinely necessary for this role and ticket, and prefer fewer pieces over \
         filling the budget.\n\n\
         ## Selected documents and pieces\n{}\n\n\
         Reply with ONLY the marker line in exactly this format — no prose, no explanations, \
         no extra lines:\n\
         `{PIECES_PREFIX} <piece-id>, <piece-id>, ...`\n\
         Use `{PIECES_PREFIX} none` if no piece is necessary. Do not perform the step yet \
         and do not write or edit files yet.\n",
        step_ask(
            ticket.status,
            role,
            ticket.openspec.as_ref().map(|link| link.change_id.as_str())
        ),
        catalog.trim()
    ));
    prompt
}

/// Applies the deterministic prefix budget (design D1) to resolved pieces in
/// selection order: keeps pieces while their verbatim text fits the remaining
/// character budget; at the first piece that would exceed it, that piece and
/// all later selected pieces are omitted. An exact fit is kept. Returns
/// `(kept, omitted, kept_chars)`.
fn apply_piece_budget(
    pieces: Vec<&SidecarSection>,
    budget_chars: usize,
) -> (Vec<&SidecarSection>, Vec<&SidecarSection>, usize) {
    let mut kept = Vec::new();
    let mut omitted = Vec::new();
    let mut kept_chars = 0usize;
    let mut full = false;
    for piece in pieces {
        let chars = piece.char_count();
        if !full && chars <= budget_chars.saturating_sub(kept_chars) {
            kept_chars += chars;
            kept.push(piece);
        } else {
            full = true;
            omitted.push(piece);
        }
    }
    (kept, omitted, kept_chars)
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

/// Finalizes an audit record against the constructed outcome and attaches it
/// to the outcome. Verifier steps in `verifying` always carry QA adherence:
/// when no QA line was parsed (including early failures/transcript-fetch
/// failures), the record flags it missing.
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

/// The prompt delivered to a role's session: the ticket's proposal and
/// documentation, the step's ask, and the verdict protocol. Bestpractices
/// content reaches a task prompt only through pieces the agent selected as
/// relevant to its role and ticket.
#[cfg(test)]
fn build_prompt(ticket: &Ticket, role: ActorRole) -> String {
    build_prompt_with_sections(ticket, role, &[])
}

/// The task prompt with the agent-selected bestpractices pieces read into
/// context ahead of the ticket context and step ask. No fixed baseline sidecar
/// text is prepended. Callers/tests without prior selection turns get the full
/// ticket context.
fn build_prompt_with_sections(
    ticket: &Ticket,
    role: ActorRole,
    sections: &[&SidecarSection],
) -> String {
    build_task_prompt(ticket, role, sections, false)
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
     `unicron-verdict: host-tool-missing: <tool>`, or, only when \
     the ticket is not needed for your role and you perform no work and make \
     no file changes, `unicron-verdict: not-needed: <reason>`). \
     Write the verdict on its own final plain line with no backticks, code \
     fences, or surrounding markup.\n"
}

/// Role-invariant needfulness instruction block (design D3): every task
/// prompt states the definition of needed, the evaluate-before-work rule, the
/// not-needed protocol, and the no-file-changes rule on a skip.
fn needfulness_block() -> &'static str {
    "## Needfulness evaluation\n\
     Before doing any work, evaluate whether this ticket is needed for your \
     role. Needed means valuable outcomes will occur if you work through to \
     conclusion of your role's goal before the ticket hands off to the next \
     status on the board. Scale any work and records to the ticket's actual \
     risk and blast radius; do not create ceremonial documents or duplicate \
     artifacts when no role-specific obligation or surface applies. If you \
     judge the ticket not needed — there is no \
     value for your role or it is not worth proceeding — do not modify files \
     and end your final message with `unicron-verdict: not-needed: <reason>` \
     on its own final plain line instead of the normal verdict lines. If the \
     ticket is needed, proceed with your role goal and end with the existing \
     verdict lines (`unicron-verdict: ok`, `unicron-verdict: failed: <summary>`, \
     `unicron-verdict: failing-tests: <summary>`, or \
     `unicron-verdict: contradictory-requirements: <reason>`).\n"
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
     - Do not re-derive facts already present in the ticket context.\n\
     - Run host toolchain and Unix utilities on the host through the host bridge: common \
     commands (`tar`, `zip`, `unzip`, `jar`, `java`, `javac`, `mvn`) are PATH shims \
     executing on the host, and any other host tool can be run as \
     `unicron host-exec <tool> [args...]`; do not install tools in the container. If a host \
     command reports `UNICRON_HOST_TOOL_MISSING: <tool>` or a required host tool is \
     unavailable, end with `unicron-verdict: host-tool-missing: <tool>` instead of falling \
     back or reporting a generic failure, because Unicron requests the host install it.\n\
     - Avoid redundant reading: rely on the ticket context and change artifacts already in \
     this session; do not open OpenSpec workflow-guide skills or CLI help unless a required \
     step is otherwise unclear, prefer `openspec instructions` when CLI guidance is needed, \
     and bound long file or shell output.\n\
     - Avoid duplicate work: do not re-run the same build or test suite within a role \
     unless inputs changed.\n\
     - Use CodeGraph for symbol lookup in non-trivial indexed codebases; read known paths \
     directly for tiny or new workspaces, or when CodeGraph output omits the source.\n\
     - Prefer `cmp`/`sha256sum`-style byte checks over shell-capture tricks.\n\
     - Batch related shell, build, and test actions into fewer tool calls instead of one \
     command per turn.\n\
     - Never use `/tmp` or paths outside the repository for harnesses, scripts, or evidence; \
     keep repeatable tests and evidence inside the repository and save logs under the \
     change's `evidence/` directory.\n"
}

fn attestation_block(kept_ids: &[&str]) -> String {
    format!(
        "\n## Best practices attestation\n\
         In your final assistant message, attest every kept best practices piece id ({}) \
         on its own plain line using exactly one of these formats:\n\
         `{PRACTICE_PREFIX} <piece-id> applied — <concrete evidence from this work>`\n\
         `{PRACTICE_PREFIX} <piece-id> n/a — <reason>`\n\
         Use `applied` with concrete evidence from the work you did, or `n/a` with a reason \
         when the piece does not apply to this task. List one attestation line per kept piece \
         id above; do not attest piece ids that were not kept for this step.\n",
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
    prompt.push_str(&format!(
        "\nAs the verifier, record what actually ran: write {results_target} in the test-results \
         shape \
         `{{\"unit\": {{\"passed\": true, \"summary\": \"…\", \"status\": \"executed\", \
         \"evidence\": [\"tests/…\", \"{evidence_dir}unit.log\"], \
         \"output_ref\": \"{evidence_dir}unit.log\"}}, \"integration\": {{…}}, \
         \"residual_risk\": null}}`, plus `\"e2e\"` when the ticket is dashboard-facing{}. \
         Every required suite declares an explicit `\"status\"`: `executed` only when the \
         suite actually ran (non-empty summary, at least one repository-relative `evidence` \
         path, repository-relative `output_ref`); `inapplicable` only for a non-browser \
         required suite whose summary explains why it does not apply, with a non-empty \
         top-level `residual_risk` (a dashboard-facing browser E2E suite can never be \
         inapplicable); `manual` and `not_run` never satisfy Done. Run every applicable \
         suite; when an applicable suite cannot run, record `not_run` and report \
         `{VERDICT_PREFIX} failed: <summary>` naming the blocker. Keep repeatable tests and \
         evidence logs inside the repository (for example under `{evidence_dir}`); never \
         use `/tmp`, absolute, URL-like, or `tmp/` paths. Report \
         `{VERDICT_PREFIX} failing-tests: <summary>` when suites fail. Unicron runs the \
         post-Done project lifecycle itself; do not archive, commit, or clean up the project. \
         Also formalize the proposal's outcomes for Lean intent proof verification: write \
         {manifest_target} declaring `change_id` and a non-empty `claims` list, where each \
         claim has a unique `id`, non-empty `outcome_id`, `statement`, `artifacts` entries \
         with relative `path` and `kind` of `proposal`, `built_code`, or `test_code` (at \
         least one of each, pointing at the actual proposal and built/test code files), \
         non-empty `required_suites` drawn from `unit`, `integration`, `e2e`, and a \
         `theorem` field holding only the bare Lean identifier declared inside \
         `namespace UnicronProofs` (for example `claim_demo_outcome`, never \
         `UnicronProofs.claim_demo_outcome`; use only ASCII letters, digits, `_`, or `'`, \
         starting with a letter or `_`). Write {proof_target} importing `Unicron.Intent` and \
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
        if ticket.dashboard_facing {
            " (this ticket is dashboard-facing)"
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

/// Shared task-prompt builder. Role-invariant verdict protocol and operating
/// rules form a stable leading prefix before dynamic content: bestpractices
/// pieces, ticket context, retry failure context, the step ask, and
/// role-specific blocks (harden-factory-run-quality D4/D5). With
/// `reuse_selection_context` the ticket's intake, proposal, supplemental docs,
/// and current-state doc were already delivered by the selection turns in
/// this session, so the repeated intro and details are replaced by a short
/// reuse line (design D3).
fn build_task_prompt(
    ticket: &Ticket,
    role: ActorRole,
    sections: &[&SidecarSection],
    reuse_selection_context: bool,
) -> String {
    let mut prompt = String::new();
    prompt.push_str(verdict_protocol_block());
    prompt.push('\n');
    prompt.push_str(operating_rules_block());
    if !sections.is_empty() {
        prompt.push_str(
            "\n## Best practices pieces selected for this task\n\
             These pieces from the bestpractices sidecar documents were selected as necessary \
             for this agent's role and this ticket's task.\n",
        );
        for section in sections {
            prompt.push_str(&format!(
                "\n---\n<!-- piece {} | {} -->\n{}\n",
                section.id, section.document, section.text
            ));
        }
        let kept_ids: Vec<&str> = sections.iter().map(|section| section.id.as_str()).collect();
        prompt.push_str(&attestation_block(&kept_ids));
        prompt.push('\n');
    }
    if reuse_selection_context {
        prompt.push_str(&format!(
            "\nYou are acting as the {role} for this ticket; reuse the ticket context already in \
             this session above.\n"
        ));
    } else {
        prompt.push('\n');
        push_ticket_intro(&mut prompt, ticket, role);
        push_ticket_details(&mut prompt, ticket);
    }
    push_failure_context(&mut prompt, ticket, role);
    prompt.push_str(&format!(
        "\n## Your step\n{}\n",
        step_ask(
            ticket.status,
            role,
            ticket.openspec.as_ref().map(|link| link.change_id.as_str())
        )
    ));
    prompt.push_str(needfulness_block());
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
             inputs, verification-plan runnability, contradictions. Whether a human has \
             approved is not yours to enforce — when your review passes, end with \
             `{VERDICT_PREFIX} ok` even though the ticket is not approved yet; the system \
             blocks it for proposal approval on its own, and a `{VERDICT_PREFIX} failed` line \
             here records a failed review step.\n"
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
}

/// Opaque proof that a [`WorkGate`] admitted a ticket; held by the runner
/// until the role session opens and dropped afterwards. Blanket-implemented
/// for every `Send + Sync + 'static` value, so tests can return `()` and a
/// production gate can return a lock guard.
pub trait WorkAdmission: Send + Sync {}
impl<T: Send + Sync + 'static> WorkAdmission for T {}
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
}

/// Tuning for a [`RoleRunner`].
#[derive(Clone)]
pub struct RunnerOptions {
    /// Parsed bestpractices sidecar library used to let each role agent first
    /// select the documents necessary for its ticket and then prune them to
    /// the pieces it needs (task-scoped-bestpractices-sections,
    /// prune-bestpractices-document-pieces). `None` skips the selection turns.
    pub library: Option<Arc<SidecarLibrary>>,
    /// Character budget for the verbatim bestpractices pieces applied in
    /// selection order (design D1); defaults to
    /// [`DEFAULT_PIECE_BUDGET_CHARS`]. The server wiring resolves
    /// `UNICRON_BESTPRACTICES_PIECE_BUDGET_CHARS` and overrides it.
    pub piece_budget_chars: usize,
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
}

impl std::fmt::Debug for RunnerOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunnerOptions")
            .field("library", &self.library)
            .field("piece_budget_chars", &self.piece_budget_chars)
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
            .finish()
    }
}

impl Default for RunnerOptions {
    fn default() -> Self {
        Self {
            library: None,
            piece_budget_chars: DEFAULT_PIECE_BUDGET_CHARS,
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
        }
    }
}

/// Key for the per-runner bestpractices selection cache (harden-factory-run-
/// quality D5): a step reuses a prior successful selection only when every
/// dimension that shapes the selection is unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SelectionCacheKey {
    ticket_id: String,
    role: String,
    status: String,
    change_id: Option<String>,
    context_fingerprint: String,
    piece_budget_chars: usize,
}

/// A prior step's successful selection, re-resolved against the immutable
/// sidecar library on reuse.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CachedSelection {
    selected_document_ids: Vec<String>,
    requested_piece_ids: Vec<String>,
}

/// Fingerprint of the ticket context that shapes document and piece
/// selection: title, guided intake, linked proposal and supplemental docs,
/// and current-state documentation. Any content change invalidates the entry.
fn selection_context_fingerprint(ticket: &Ticket) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    ticket.title.hash(&mut hasher);
    if let Some(intake) = &ticket.intake {
        intake.goal.hash(&mut hasher);
        intake.constraints.hash(&mut hasher);
        intake.acceptance.hash(&mut hasher);
    }
    if let Some(link) = &ticket.openspec {
        link.change_id.hash(&mut hasher);
        link.proposal.hash(&mut hasher);
        link.supplemental_docs.hash(&mut hasher);
    }
    ticket.current_state_doc.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn selection_cache_key(ticket: &Ticket, role: ActorRole, budget_chars: usize) -> SelectionCacheKey {
    SelectionCacheKey {
        ticket_id: ticket.id.to_string(),
        role: role.as_str().to_string(),
        status: ticket.status.to_string(),
        change_id: ticket.openspec.as_ref().map(|link| link.change_id.clone()),
        context_fingerprint: selection_context_fingerprint(ticket),
        piece_budget_chars: budget_chars,
    }
}

/// Resolves a selected document/piece id list against the immutable library
/// and fills the audit record's selection fields: kept pieces with character
/// counts, omitted pieces with reasons, and the kept character total. Shared
/// by the live selection flow and the cache-reuse path so both produce the
/// same audit detail.
fn apply_selection_ids<'a>(
    library: &'a SidecarLibrary,
    audit: &mut BestPracticesAudit,
    selected_document_ids: &[String],
    piece_ids: &[String],
    budget_chars: usize,
    ticket_id: &TicketId,
    role: ActorRole,
) -> Vec<&'a SidecarSection> {
    audit.selected_documents = selected_document_ids.to_vec();
    audit.requested_pieces = piece_ids.to_vec();
    let allowed_documents: HashSet<&str> =
        selected_document_ids.iter().map(String::as_str).collect();
    let known_by_id: HashMap<&str, &SidecarSection> = library
        .sections()
        .iter()
        .filter(|piece| allowed_documents.contains(piece.document_id.as_str()))
        .map(|piece| (piece.id.as_str(), piece))
        .collect();
    let unknown: Vec<&str> = piece_ids
        .iter()
        .map(String::as_str)
        .filter(|id| !known_by_id.contains_key(*id))
        .collect();
    if !unknown.is_empty() {
        warn!(
            ticket = %ticket_id,
            role = %role,
            ?unknown,
            "ignoring unknown or out-of-scope bestpractices piece ids"
        );
    }
    let resolved = library.resolve_pieces(selected_document_ids, piece_ids);
    let resolved_ids: HashSet<&str> = resolved.iter().map(|piece| piece.id.as_str()).collect();
    let (kept, omitted, kept_chars) = apply_piece_budget(resolved, budget_chars);
    let omitted_chars: usize = omitted.iter().map(|piece| piece.char_count()).sum();
    info!(
        ticket = %ticket_id,
        role = %role,
        budget_chars,
        kept_pieces = kept.len(),
        omitted_pieces = omitted.len(),
        kept_chars,
        omitted_chars,
        "bestpractices piece selection applied"
    );
    if !omitted.is_empty() {
        let omitted_ids: Vec<&str> = omitted.iter().map(|piece| piece.id.as_str()).collect();
        warn!(
            ticket = %ticket_id,
            role = %role,
            budget_chars,
            ?omitted_ids,
            omitted_count = omitted.len(),
            kept_chars,
            omitted_chars,
            "omitted bestpractices pieces over the character budget"
        );
    }
    audit.kept_pieces = kept
        .iter()
        .map(|piece| {
            KeptPieceAudit::new(
                piece.id.clone(),
                piece.document_id.clone(),
                piece.char_count(),
            )
        })
        .collect();
    audit.total_chars = kept_chars;
    let budget_omitted_ids: HashSet<&str> = omitted.iter().map(|piece| piece.id.as_str()).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    for id in piece_ids {
        let Some(piece) = known_by_id.get(id.as_str()) else {
            audit
                .omitted_pieces
                .push(OmittedPieceAudit::unknown(id.clone()));
            continue;
        };
        if !seen.insert(id.as_str()) || !resolved_ids.contains(id.as_str()) {
            audit
                .omitted_pieces
                .push(OmittedPieceAudit::duplicate_or_subsumed(
                    id.clone(),
                    piece.document_id.clone(),
                    piece.char_count(),
                ));
        } else if budget_omitted_ids.contains(id.as_str()) {
            audit.omitted_pieces.push(OmittedPieceAudit::over_budget(
                id.clone(),
                piece.document_id.clone(),
                piece.char_count(),
            ));
        }
    }
    kept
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
    library: Option<Arc<SidecarLibrary>>,
    piece_budget_chars: usize,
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
    selection_cache: Mutex<HashMap<SelectionCacheKey, CachedSelection>>,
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
            library: options.library,
            piece_budget_chars: options.piece_budget_chars,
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
            selection_cache: Mutex::new(HashMap::new()),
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
        // The gate's admission token stays alive through the pre-dispatch
        // rechecks and the session open below; it drops only once the session
        // has started (or the trigger aborts before dispatch).
        let mut admission: Option<Box<dyn WorkAdmission>> = None;
        if let Some(gate) = &self.work_gate {
            match gate.0.ensure_ready(&ticket).await {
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

        let outcome = self
            .run_step_admitted(&ticket, role, config_role, change_snapshot, admission)
            .await;
        let outcome = match &post_verification_snapshot {
            Some((root, before)) => {
                enforce_post_verification_guard(&ticket, role, outcome, root, before)
            }
            None => outcome,
        };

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
            if let Some(link) = ticket.openspec.clone()
                && let Some(root) = self.root_for(ticket)
            {
                match read_test_results(&root, &link.change_id) {
                    Some(results) => ticket.attach_test_results(results),
                    None => ticket.test_results = None,
                }
                let root = root.to_path_buf();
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
            } else {
                // No linked change or project root to verify against: a stale
                // proof result from an earlier project must not stay as a
                // gate input.
                ticket.intent_proof = None;
            }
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

        // Escalation engine: failures, failing tests, and contradictions move
        // the ticket to blocked through the core state machine.
        if let Err(error) = self.engine.apply(ticket, outcome, actor.clone()) {
            warn!(
                ticket = %ticket.id,
                "escalation engine could not apply the outcome (continuing): {error}"
            );
        }

        // The gatekeeper may update the linked change's verification plan
        // during review. Reload it before the Definition-of-Ready advance so
        // the gate sees the reviewed plan, not the planner's stale snapshot.
        // A missing or malformed file (or unavailable link/root) clears the
        // old input rather than allowing stale evidence through the gate.
        if role == ActorRole::Gatekeeper {
            ticket.verification_plan = ticket.openspec.as_ref().and_then(|link| {
                self.root_for(ticket)
                    .and_then(|root| read_verification_plan(&root, &link.change_id))
            });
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
                && let Ok(Some(dir)) =
                    unicron_core::openspec_fs::resolve_change_dir(&root, &change_id)
                && let Some(results) = &mut ticket.test_results
            {
                unicron_core::openspec_fs::rebase_test_results(results, &change_id, &dir);
            }
        }

        // On a completed or skipped step, advance to the next board status:
        // the new status's role is invoked via a fresh work trigger once the
        // save lands ("agents delegate to each other"). Gate refusals are
        // recorded on the ticket and wait for a human or later gate input —
        // except a refused Definition of Done, which fails the final-status
        // step.
        let mut delegated = false;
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

    /// Stores a successful selection for reuse by later steps with the same
    /// selection key (harden-factory-run-quality D5).
    fn store_selection_cache(
        &self,
        key: SelectionCacheKey,
        selected_document_ids: Vec<String>,
        requested_piece_ids: Vec<String>,
    ) {
        if let Ok(mut cache) = self.selection_cache.lock() {
            cache.insert(
                key,
                CachedSelection {
                    selected_document_ids,
                    requested_piece_ids,
                },
            );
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

    /// Runs one role step with an optional work-gate admission token: open
    /// the session (role agent definition + the role's effective model, in
    /// the ticket's project directory — the stamp, else the boot-time root),
    /// deliver the prompt, read the transcript, parse the verdict. Gateway
    /// failures become failed outcomes — they are escalation input, not
    /// orchestrator errors. The admission token is dropped immediately after
    /// the session open returns, so a provider's binding lock is held through
    /// session start but not for the whole step.
    async fn run_step_admitted(
        &self,
        ticket: &Ticket,
        role: ActorRole,
        config_role: Role,
        change_snapshot: Option<HashSet<String>>,
        admission: Option<Box<dyn WorkAdmission>>,
    ) -> RoleOutcome {
        let mut audit = BestPracticesAudit::new(role, self.piece_budget_chars);
        let model = match self.models.for_actor(role) {
            Some(model) => {
                let model = model.to_string();
                audit.task_model = Some(model.clone());
                audit.task_effort = Some(model_effort(&model));
                model
            }
            None => {
                audit.failure_stage = Some("model_resolution".to_string());
                let outcome = RoleOutcome::failed(
                    None,
                    format!("no model configured for role {role}"),
                    Vec::new(),
                );
                return attach_step_audit(audit, role, ticket.status, outcome);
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
        let open_result = self.gateway.open(request).await;
        drop(admission);
        let handle = match open_result {
            Ok(handle) => handle,
            Err(error) => {
                audit.failure_stage = Some("session_open".to_string());
                let outcome = RoleOutcome::failed(
                    None,
                    format!("failed to open the {role} session: {error}"),
                    Vec::new(),
                );
                return attach_step_audit(audit, role, ticket.status, outcome);
            }
        };

        let selection_library = self
            .library
            .as_deref()
            .filter(|library| !library.is_empty());
        // Selection turns use the configured selection model only when they
        // actually run; absent a selection model (or library) no switch calls
        // occur (design D2). A cache hit skips both selection turns and
        // selection model switches (harden-factory-run-quality D5).
        let configured_selection_model = selection_library
            .and_then(|_| self.models.selection_model_for(config_role))
            .map(str::to_string);
        let effective_selection_model = selection_library
            .map(|_| {
                configured_selection_model
                    .as_deref()
                    .unwrap_or(model.as_str())
            })
            .map(str::to_string);
        audit.selection_model = effective_selection_model.clone();
        audit.selection_effort = effective_selection_model.as_deref().map(model_effort);

        let mut switched_to_selection_model = false;
        let selected_sections: Vec<&SidecarSection> = match selection_library {
            Some(library) => {
                let cache_key = selection_cache_key(ticket, role, self.piece_budget_chars);
                let cached = self
                    .selection_cache
                    .lock()
                    .ok()
                    .and_then(|cache| cache.get(&cache_key).cloned());
                if let Some(cached) = cached {
                    let selected_documents =
                        library.resolve_documents(&cached.selected_document_ids);
                    let selected_document_ids: Vec<String> = selected_documents
                        .iter()
                        .map(|document| document.id.clone())
                        .collect();
                    let sections = apply_selection_ids(
                        library,
                        &mut audit,
                        &selected_document_ids,
                        &cached.requested_piece_ids,
                        self.piece_budget_chars,
                        &ticket.id,
                        role,
                    );
                    audit.selection_ran = false;
                    audit.selection_reused = true;
                    audit.selection_skipped_reason =
                        Some("selection reused from a previous step".to_string());
                    sections
                } else {
                    if let Some(selection_model) = configured_selection_model.as_deref()
                        && let Err(error) = self
                            .gateway
                            .switch_model(&handle.session_id, selection_model)
                            .await
                    {
                        audit.failure_stage = Some("selection_model_switch".to_string());
                        let outcome = RoleOutcome::failed(
                            Some(handle.session_id.clone()),
                            format!(
                                "failed to switch the {role} session to the selection model: {error}"
                            ),
                            Vec::new(),
                        );
                        return attach_step_audit(audit, role, ticket.status, outcome);
                    }
                    switched_to_selection_model = configured_selection_model.is_some();

                    // Task-scoped bestpractices context: when the sidecar
                    // library is loaded, the role agent first determines which
                    // documents it needs for this ticket, then prunes those
                    // selected documents to only the pieces its role/ticket
                    // context needs, and those pieces are read into the task
                    // prompt.
                    let document_prompt =
                        build_document_selection_prompt(ticket, role, &library.document_catalog());
                    if let Err(error) = self
                        .gateway
                        .send_prompt_without_tools(&handle.session_id, document_prompt)
                        .await
                    {
                        audit.failure_stage = Some("document_selection_prompt".to_string());
                        let outcome = RoleOutcome::failed(
                            Some(handle.session_id.clone()),
                            format!(
                                "failed to deliver the {role} document-selection prompt: {error}"
                            ),
                            Vec::new(),
                        );
                        return attach_step_audit(audit, role, ticket.status, outcome);
                    }
                    audit.selection_ran = true;
                    let transcript = match self.gateway.transcript(&handle.session_id).await {
                        Ok(transcript) => transcript,
                        Err(error) => {
                            audit.failure_stage = Some("document_selection_transcript".to_string());
                            let outcome = RoleOutcome::failed(
                                Some(handle.session_id.clone()),
                                format!(
                                    "failed to read the {role} document-selection transcript: {error}"
                                ),
                                Vec::new(),
                            );
                            return attach_step_audit(audit, role, ticket.status, outcome);
                        }
                    };
                    let document_ids = match parse_document_selection(&transcript) {
                        Ok(ids) => ids,
                        Err(error) => {
                            audit.failure_stage = Some("document_selection_protocol".to_string());
                            let outcome = RoleOutcome::failed(
                                Some(handle.session_id.clone()),
                                format!("bestpractices document selection failed: {error}"),
                                Vec::new(),
                            );
                            return attach_step_audit(audit, role, ticket.status, outcome);
                        }
                    };
                    let unknown_documents: Vec<&str> = document_ids
                        .iter()
                        .map(String::as_str)
                        .filter(|id| library.resolve_documents(&[(*id).to_string()]).is_empty())
                        .collect();
                    if !unknown_documents.is_empty() {
                        warn!(
                            ticket = %ticket.id,
                            role = %role,
                            ?unknown_documents,
                            "ignoring unknown bestpractices document ids"
                        );
                    }
                    let selected_documents = library.resolve_documents(&document_ids);
                    let selected_document_ids: Vec<String> = selected_documents
                        .iter()
                        .map(|document| document.id.clone())
                        .collect();
                    audit.selected_documents = selected_document_ids.clone();
                    if selected_document_ids.is_empty() {
                        audit.selection_skipped_reason = Some("no documents selected".to_string());
                        self.store_selection_cache(cache_key, selected_document_ids, Vec::new());
                        Vec::new()
                    } else {
                        let piece_catalog = library.catalog_for_documents(&selected_document_ids);
                        let piece_prompt = build_piece_selection_prompt(
                            ticket,
                            role,
                            &piece_catalog,
                            self.piece_budget_chars,
                        );
                        if let Err(error) = self
                            .gateway
                            .send_prompt_without_tools(&handle.session_id, piece_prompt.clone())
                            .await
                        {
                            audit.failure_stage = Some("piece_selection_prompt".to_string());
                            let outcome = RoleOutcome::failed(
                                Some(handle.session_id.clone()),
                                format!(
                                    "failed to deliver the {role} piece-selection prompt: {error}"
                                ),
                                Vec::new(),
                            );
                            return attach_step_audit(audit, role, ticket.status, outcome);
                        }
                        let transcript = match self.gateway.transcript(&handle.session_id).await {
                            Ok(transcript) => transcript,
                            Err(error) => {
                                audit.failure_stage =
                                    Some("piece_selection_transcript".to_string());
                                let outcome = RoleOutcome::failed(
                                    Some(handle.session_id.clone()),
                                    format!(
                                        "failed to read the {role} piece-selection transcript: {error}"
                                    ),
                                    Vec::new(),
                                );
                                return attach_step_audit(audit, role, ticket.status, outcome);
                            }
                        };
                        let Some(piece_prompt_index) = transcript.iter().rposition(|entry| {
                            entry.speaker == "user" && entry.content == piece_prompt
                        }) else {
                            audit.failure_stage =
                                Some("piece_selection_prompt_missing".to_string());
                            let outcome = RoleOutcome::failed(
                                Some(handle.session_id.clone()),
                                format!(
                                    "the {role} transcript has no piece-selection prompt message"
                                ),
                                Vec::new(),
                            );
                            return attach_step_audit(audit, role, ticket.status, outcome);
                        };
                        let piece_ids =
                            match parse_piece_selection(&transcript[piece_prompt_index + 1..]) {
                                Ok(ids) => ids,
                                Err(error) => {
                                    audit.failure_stage =
                                        Some("piece_selection_protocol".to_string());
                                    let outcome = RoleOutcome::failed(
                                        Some(handle.session_id.clone()),
                                        format!("bestpractices piece selection failed: {error}"),
                                        Vec::new(),
                                    );
                                    return attach_step_audit(audit, role, ticket.status, outcome);
                                }
                            };
                        let sections = apply_selection_ids(
                            library,
                            &mut audit,
                            &selected_document_ids,
                            &piece_ids,
                            self.piece_budget_chars,
                            &ticket.id,
                            role,
                        );
                        self.store_selection_cache(cache_key, selected_document_ids, piece_ids);
                        sections
                    }
                }
            }
            None => {
                audit.selection_skipped_reason = Some("no library configured".to_string());
                Vec::new()
            }
        };

        // Restore the role's task model before the task prompt whenever the
        // selection flow ran under a configured selection model (including
        // document `none` and piece `none` paths). A restore failure fails the
        // step and delivers no task prompt (design D2).
        if switched_to_selection_model
            && let Err(error) = self.gateway.switch_model(&handle.session_id, &model).await
        {
            audit.failure_stage = Some("task_model_restore".to_string());
            let outcome = RoleOutcome::failed(
                Some(handle.session_id.clone()),
                format!("failed to restore the {role} task model before the task prompt: {error}"),
                Vec::new(),
            );
            return attach_step_audit(audit, role, ticket.status, outcome);
        }

        let selection_turns_ran = audit.selection_ran;
        let prompt = if selection_turns_ran {
            build_task_prompt(ticket, role, &selected_sections, true)
        } else {
            build_prompt_with_sections(ticket, role, &selected_sections)
        };
        let task_prompt_to_match = selection_turns_ran.then(|| prompt.clone());
        if let Err(error) = self.gateway.send_prompt(&handle.session_id, prompt).await {
            audit.failure_stage = Some("task_prompt".to_string());
            let outcome = RoleOutcome::failed(
                Some(handle.session_id.clone()),
                format!("failed to deliver the {role} prompt: {error}"),
                Vec::new(),
            );
            return attach_step_audit(audit, role, ticket.status, outcome);
        }

        let transcript = match self.gateway.transcript(&handle.session_id).await {
            Ok(transcript) => transcript,
            Err(error) => {
                audit.failure_stage = Some("task_transcript".to_string());
                let outcome = RoleOutcome::failed(
                    Some(handle.session_id.clone()),
                    format!("failed to read the {role} transcript: {error}"),
                    Vec::new(),
                );
                return attach_step_audit(audit, role, ticket.status, outcome);
            }
        };

        // The reused session still contains the selection turn. Only messages
        // after that turn may decide whether the task prompt completed or what
        // verdict it returned; otherwise a selection reply that happens to
        // include a verdict can make a silent task look successful.
        let task_transcript = if let Some(task_prompt) = task_prompt_to_match {
            match transcript
                .iter()
                .rposition(|entry| entry.speaker == "user" && entry.content == task_prompt)
            {
                Some(index) => &transcript[index + 1..],
                None => {
                    audit.failure_stage = Some("task_prompt_missing".to_string());
                    let outcome = RoleOutcome::failed(
                        Some(handle.session_id.clone()),
                        format!("the {role} transcript has no task-prompt message"),
                        Vec::new(),
                    );
                    return attach_step_audit(audit, role, ticket.status, outcome);
                }
            }
        } else {
            &transcript
        };

        // Parse per-piece attestations and (for verifier steps) QA adherence
        // from the task's final assistant message. Missing lines are flagged
        // in the audit record and never change the verdict outcome.
        let kept_ids = audit.kept_piece_ids();
        let parsed = parse_practice_attestations(task_transcript, &kept_ids);
        for unknown in &parsed.unknown_piece_ids {
            warn!(
                ticket = %ticket.id,
                role = %role,
                piece_id = %unknown,
                "ignoring attestation for a bestpractices piece id that was not kept for the step"
            );
        }
        for piece in &mut audit.kept_pieces {
            piece.attestation = parsed
                .attestations
                .get(&piece.id)
                .cloned()
                .unwrap_or_else(PracticeAttestation::missing);
        }
        if role == ActorRole::Verifier && ticket.status == Status::Verifying {
            audit.qa_adherence = Some(parsed.qa.unwrap_or(QaAdherence::Missing));
        }

        let outcome = match parse_verdict(task_transcript) {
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
            Verdict::NotNeeded { reason } => {
                audit.needed = Some(false);
                audit.needfulness_reason = Some(reason.clone());
                RoleOutcome::skipped(&handle.session_id, reason)
            }
            Verdict::Failed { summary } => {
                audit.needed = Some(true);
                RoleOutcome::failed(Some(handle.session_id), summary, Vec::new())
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
                match self.host_tools.as_ref() {
                    None => RoleOutcome::failed(
                        Some(handle.session_id),
                        format!(
                            "host tool `{tool}` is missing and no host tool provisioner is configured"
                        ),
                        vec![format!("host-tool:{tool}")],
                    ),
                    Some(provisioner) => match provisioner.request_tool_install(&tool).await {
                        Ok(
                            HostToolInstallOutcome::AlreadyAvailable
                            | HostToolInstallOutcome::Installed,
                        ) => RoleOutcome::host_tool_ready(handle.session_id, tool),
                        Ok(HostToolInstallOutcome::ApprovalRequired(request)) => {
                            RoleOutcome::host_tool_missing(handle.session_id, tool, request)
                        }
                        Ok(HostToolInstallOutcome::Failed(message)) => RoleOutcome::failed(
                            Some(handle.session_id),
                            format!("could not install host tool `{tool}`: {message}"),
                            vec![format!("host-tool:{tool}")],
                        ),
                        Err(error) => RoleOutcome::failed(
                            Some(handle.session_id),
                            format!("host tool install request for `{tool}` failed: {error}"),
                            vec![format!("host-tool:{tool}")],
                        ),
                    },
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
    use unicron_config::{DefaultsConfig, ProjectConfig, RoleConfig, RolesConfig};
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

    fn config_with_selection_model(selection_model: Option<&str>) -> unicron_config::Config {
        let mut config = config();
        config.defaults.selection_model = selection_model.map(str::to_string);
        config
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

    /// The same stack with a loaded bestpractices section library, so the
    /// runner performs the agent-driven selection turn before the task prompt.
    fn test_runner_with_library(library: SidecarLibrary) -> TestRunner {
        RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config()).expect("models resolve"),
            RunnerOptions {
                library: Some(Arc::new(library)),
                proof_verifier: Some(fake_verified_proof),
                lifecycle: passing_lifecycle_option(),
                ..RunnerOptions::default()
            },
        )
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
    /// `c#document`) for deterministic prefix-budget tests.
    fn budget_library() -> SidecarLibrary {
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
    }

    fn host_tool_runner(
        reply: Result<HostToolInstallOutcome, String>,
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
                    requested: requested.clone(),
                })),
                ..RunnerOptions::default()
            },
        );
        (runner, requested)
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

        // The prompt carried the proposal, docs, and the step ask.
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 1);
        let prompt = &prompts[0].1;
        assert!(prompt.contains("acting as the verifier"), "{prompt}");
        assert!(
            prompt.contains("INVEST: add cookie-based login"),
            "{prompt}"
        );
        assert!(prompt.contains("current state: auth is ad hoc"), "{prompt}");
        assert!(prompt.contains("Run the test suites"), "{prompt}");
        assert!(prompt.contains("test-results.json"), "{prompt}");
        assert!(prompt.contains("failing-tests"), "{prompt}");
        assert!(prompt.contains(VERDICT_PREFIX), "{prompt}");

        // The verifier completion advanced the board to the next lifecycle
        // status (devops_release_engineer) and is auditable and fanned out.
        let saved = runner.repo().get(ticket_id).await.unwrap().unwrap();
        assert_eq!(saved.status, Status::DevopsReleaseEngineer);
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

        struct AdmissionGuard(Arc<AtomicBool>);
        impl Drop for AdmissionGuard {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }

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
            }),
            integration: Some(SuiteResult {
                passed: true,
                summary: "passed".into(),
                output_ref: Some("openspec/changes/demo-change/evidence/integration.log".into()),
                status: unicron_core::SuiteStatus::Executed,
                evidence: vec!["tests/integration.rs".into()],
                residual_risk: None,
            }),
            e2e: None,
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
            }),
            integration: None,
            e2e: None,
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
        let runner = test_runner();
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
        let runner = test_runner();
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
        assert_eq!(blocked.host_tool, Some(request));
        assert_eq!(blocked.prior_status, Status::Implementing);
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
        machine::advance(
            &mut ticket,
            Status::Implementing,
            Actor::system(),
            &RuleBasedGateDecider,
        )
        .expect("the next step's readiness gate sees the reviewed plan");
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
            std::fs::remove_dir_all(root).expect("remove gatekeeper test root");
        }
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
            runner.gateway().set_transcript(vec![assistant_entry(
                "incomplete verification\nunicron-verdict: failed: incomplete",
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
            }),
            integration: Some(SuiteResult {
                passed: false,
                summary: "2 failed".into(),
                output_ref: Some("openspec/changes/demo-change/evidence/integration.log".into()),
                status: unicron_core::SuiteStatus::Executed,
                evidence: vec!["tests/integration.rs".into()],
                residual_risk: None,
            }),
            e2e: None,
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
    fn not_needed_verdicts_parse_with_reason_backticks_and_fallback() {
        assert_eq!(
            parse_verdict(&[assistant_entry(
                "no security surface changed\nunicron-verdict: not-needed: no security surface changed"
            )]),
            Verdict::NotNeeded {
                reason: "no security surface changed".to_string()
            }
        );
        assert_eq!(
            parse_verdict(&[assistant_entry(
                "`unicron-verdict: not-needed: docs already cover this`"
            )]),
            Verdict::NotNeeded {
                reason: "docs already cover this".to_string()
            }
        );
        assert_eq!(
            parse_verdict(&[assistant_entry(
                "unicron-verdict: NOT-NEEDED: skipped by uppercase key"
            )]),
            Verdict::NotNeeded {
                reason: "skipped by uppercase key".to_string()
            }
        );
        assert_eq!(
            parse_verdict(&[assistant_entry("unicron-verdict: not-needed")]),
            Verdict::NotNeeded {
                reason: "agent reported the ticket is not needed".to_string()
            }
        );
        // A malformed not-needed marker is still an unrecognized verdict
        // failure, and existing verdicts keep their meanings.
        assert_eq!(
            parse_verdict(&[assistant_entry("unicron-verdict: not_needed: x")]),
            Verdict::Failed {
                summary: "the verdict line was not recognized".to_string()
            }
        );
        assert_eq!(
            parse_verdict(&[assistant_entry("unicron-verdict: ok")]),
            Verdict::Completed { change_id: None }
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
        for bad in [
            "unicron-verdict: host-tool-missing: ../zip",
            "unicron-verdict: host-tool-missing: tools/zip",
            "unicron-verdict: host-tool-missing: zip/tool",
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
        let prompt = build_task_prompt(&ticket, ActorRole::Verifier, &[], false);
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
        for dashboard_facing in [false, true] {
            let mut ticket = ticket_in(Status::Verifying);
            ticket.dashboard_facing = dashboard_facing;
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
                prompt.contains("(this ticket is dashboard-facing)"),
                dashboard_facing
            );
        }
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
    fn document_and_piece_selection_parsers_read_markers_and_handle_none() {
        assert_eq!(
            parse_document_selection(&[assistant_entry(
                "unicron-documents: vol-01-code, vol-02-deps"
            )]),
            Ok(vec!["vol-01-code".to_string(), "vol-02-deps".to_string(),])
        );
        assert_eq!(
            parse_document_selection(&[assistant_entry("unicron-documents: none")]),
            Ok(Vec::new())
        );
        assert_eq!(
            parse_document_selection(&[assistant_entry("unicron-documents:")]),
            Ok(Vec::new())
        );
        assert_eq!(
            parse_document_selection(&[assistant_entry(
                "Reasoning follows.\nunicron-documents: `vol-01-code`, vol-01-code."
            )]),
            Ok(vec!["vol-01-code".to_string()])
        );

        assert_eq!(
            parse_piece_selection(&[assistant_entry(
                "unicron-pieces: vol-01-code#1-1-clarity, vol-02-deps#1-1-selection"
            )]),
            Ok(vec![
                "vol-01-code#1-1-clarity".to_string(),
                "vol-02-deps#1-1-selection".to_string(),
            ])
        );
        assert_eq!(
            parse_piece_selection(&[assistant_entry(
                "Reasoning follows.\nunicron-pieces: `vol-01-code#1-1-clarity`, vol-01-code#1-1-clarity."
            )]),
            Ok(vec!["vol-01-code#1-1-clarity".to_string()])
        );
        assert_eq!(
            parse_piece_selection(&[assistant_entry("unicron-pieces: none")]),
            Ok(Vec::new())
        );
        assert_eq!(
            parse_piece_selection(&[assistant_entry("unicron-pieces:")]),
            Ok(Vec::new())
        );
        for invalid in [
            "some prose",
            ",",
            "vol-01-code#1-scope,",
            "none, vol-01-code#1-scope",
            "vol-01-code#",
            "vol-01-code#1-scope#extra",
        ] {
            assert!(
                parse_piece_selection(&[assistant_entry(&format!("unicron-pieces: {invalid}"))])
                    .is_err(),
                "{invalid}"
            );
        }
        assert_eq!(
            parse_piece_selection(&[assistant_entry("unicron-pieces: unknown#valid")]),
            Ok(vec!["unknown#valid".to_string()])
        );
        for invalid in [
            "some prose",
            ",",
            "vol-01-code,",
            "none, vol-01-code",
            "doc#piece",
        ] {
            assert!(
                parse_document_selection(&[assistant_entry(&format!(
                    "unicron-documents: {invalid}"
                ))])
                .is_err(),
                "{invalid}"
            );
        }

        let missing_doc = parse_document_selection(&[assistant_entry("unicron-verdict: ok")])
            .expect_err("missing document selection line");
        assert!(
            missing_doc.contains("no bestpractices document selection line"),
            "{missing_doc}"
        );
        let missing_piece =
            parse_piece_selection(&[assistant_entry("unicron-documents: vol-01-code")])
                .expect_err("missing piece selection line");
        assert!(
            missing_piece.contains("no bestpractices piece selection line"),
            "{missing_piece}"
        );

        let no_assistant = parse_document_selection(&[]).expect_err("empty transcript");
        assert!(
            no_assistant.contains("no assistant message"),
            "{no_assistant}"
        );

        let errored_doc = parse_document_selection(&[
            assistant_entry("unicron-documents: none"),
            idle_entry("run failed: provider refused"),
        ])
        .expect_err("failed document run");
        assert!(
            errored_doc.contains("run errored: provider refused"),
            "{errored_doc}"
        );
        let errored_piece = parse_piece_selection(&[
            assistant_entry("unicron-pieces: none"),
            idle_entry("run failed: provider refused"),
        ])
        .expect_err("failed piece run");
        assert!(
            errored_piece.contains("run errored: provider refused"),
            "{errored_piece}"
        );
    }

    #[test]
    fn document_selection_prompt_carries_the_ticket_task_and_document_catalog() {
        let mut ticket = ticket_in(Status::Verifying);
        ticket.intake = Intake::from_parts(
            Some("Prove the timer actually fires".to_string()),
            vec!["no wall-clock sleeps".to_string()],
            vec!["test suite passes".to_string()],
        );
        let library = two_document_library();
        let prompt = build_document_selection_prompt(
            &ticket,
            ActorRole::Verifier,
            &library.document_catalog(),
        );

        assert!(
            prompt.starts_with(
                "You are selecting best practices documents before acting as the verifier"
            ),
            "{prompt}"
        );
        assert!(prompt.contains("Ship login"), "{prompt}");
        assert!(
            prompt.contains("Prove the timer actually fires"),
            "{prompt}"
        );
        assert!(prompt.contains("## Proposal"), "{prompt}");
        assert!(prompt.contains("[vol-01-code]"), "{prompt}");
        assert!(prompt.contains("src/vol-02-deps.md"), "{prompt}");
        assert!(prompt.contains("Dependency body."), "{prompt}");
        assert!(
            !prompt.contains("vol-01-code#1-1-clarity"),
            "the document turn does not list piece ids: {prompt}"
        );
        assert!(prompt.contains("unicron-documents:"), "{prompt}");
        assert!(prompt.contains("ONLY the marker line"), "{prompt}");
        assert!(prompt.contains("no prose"), "{prompt}");
        assert!(prompt.contains("no explanations"), "{prompt}");
        assert!(prompt.contains("no extra lines"), "{prompt}");
        assert!(prompt.contains("Do not perform the step yet"), "{prompt}");
        assert!(!prompt.contains("unicron-pieces:"), "{prompt}");
        assert!(!prompt.contains("unicron-verdict:"), "{prompt}");
        assert!(
            prompt.contains(
                "relevance to your role as the verifier and to the task this ticket requests"
            ),
            "selection turns direct the agent to evaluate relevance to its role and ticket: {prompt}"
        );
    }

    #[test]
    fn piece_selection_prompt_lists_only_selected_document_pieces() {
        let ticket = ticket_in(Status::Verifying);
        let library = two_document_library();
        let catalog = library.catalog_for_documents(&["vol-01-code".to_string()]);
        let prompt = build_piece_selection_prompt(&ticket, ActorRole::Verifier, &catalog, 12_000);

        assert!(
            prompt
                .starts_with("You are pruning selected best practices documents for the verifier"),
            "{prompt}"
        );
        assert!(prompt.contains("vol-01-code#1-1-clarity"), "{prompt}");
        assert!(prompt.contains("src/vol-01-code.md"), "{prompt}");
        assert!(
            !prompt.contains("vol-02-deps"),
            "unselected documents are not offered for pruning: {prompt}"
        );
        assert!(prompt.contains("unicron-pieces:"), "{prompt}");
        assert!(prompt.contains("ONLY the marker line"), "{prompt}");
        assert!(prompt.contains("no prose"), "{prompt}");
        assert!(prompt.contains("no explanations"), "{prompt}");
        assert!(prompt.contains("no extra lines"), "{prompt}");
        assert!(
            prompt.contains("applicable character budget is 12000 characters"),
            "piece prompt states the configured character budget: {prompt}"
        );
        assert!(
            prompt.contains("Order the selected piece ids by necessity, most necessary first"),
            "piece prompt asks for necessity-ordered ids: {prompt}"
        );
        assert!(
            prompt.contains("applies your ordered selection as a"),
            "piece prompt explains runner-applied prefix budget: {prompt}"
        );
        assert!(
            prompt.contains("prefix that fits the budget"),
            "piece prompt explains runner-applied prefix budget: {prompt}"
        );
        assert!(
            prompt.contains("do not need to compute exact sums"),
            "piece prompt relieves exact-sum arithmetic: {prompt}"
        );
        assert!(
            prompt.contains("prefer fewer pieces over filling the budget"),
            "piece prompt prefers fewer necessary pieces: {prompt}"
        );
        assert!(prompt.contains("Do not perform the step yet"), "{prompt}");
        assert!(!prompt.contains("unicron-verdict:"), "{prompt}");
        assert!(
            prompt.contains("relevance to the current verifier's role and this ticket"),
            "piece-pruning turns direct the agent to evaluate relevance to its role and ticket: {prompt}"
        );
    }

    #[test]
    fn task_prompt_injects_only_the_selected_pieces_before_the_ticket_context() {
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
            prompt.contains("## Best practices pieces selected for this task"),
            "{prompt}"
        );
        let prefix = prompt.find("## Operating rules").expect("rules block");
        let pieces = prompt
            .find("Best practices pieces selected")
            .expect("pieces block");
        assert!(
            prefix < pieces,
            "static protocol and rules precede the dynamic pieces"
        );
        assert!(
            prompt.contains("<!-- piece vol-01-code#1-1-clarity | src/vol-01-code.md -->"),
            "{prompt}"
        );
        assert!(prompt.contains("Child body."), "{prompt}");
        assert!(
            !prompt.contains("Chapter body."),
            "unselected parent text must not be loaded: {prompt}"
        );
        let ticket_intro = prompt
            .find("You are acting as the verifier")
            .expect("ticket intro");
        assert!(pieces < ticket_intro, "pieces precede ticket context");
        assert!(prompt.contains("## Your step"), "{prompt}");
    }

    #[test]
    fn task_prompt_preserves_selected_section_whitespace() {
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
    fn task_prompt_reuses_selection_context_without_repeating_ticket_artifacts() {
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

        let reused = build_task_prompt(&ticket, ActorRole::Verifier, &[child], true);
        assert!(
            reused.contains("You are acting as the verifier for this ticket"),
            "{reused}"
        );
        assert!(
            reused.contains("reuse the ticket context already in this session above"),
            "{reused}"
        );
        // Applied pieces, step ask, verdict protocol, role instructions, and
        // operating rules remain in the reuse-mode task prompt.
        assert!(
            reused.contains("## Best practices pieces selected for this task"),
            "{reused}"
        );
        assert!(reused.contains("Child body."), "{reused}");
        assert!(reused.contains("## Your step"), "{reused}");
        assert!(
            reused.contains("End your final message with a machine-readable verdict line"),
            "{reused}"
        );
        assert!(
            reused.contains("Write the verdict on its own final plain line"),
            "{reused}"
        );
        assert!(reused.contains("## Operating rules"), "{reused}");
        assert!(
            reused.contains("Lean verification is project-agnostic"),
            "{reused}"
        );
        // Repeated ticket artifacts are omitted.
        for omitted in [
            "## Details and context",
            "Prove the timer actually fires",
            "## Proposal",
            "notes: cookies only",
            "## Supplemental documentation",
            "## Current-state documentation",
            "current state: auth is ad hoc",
            "Ship login",
        ] {
            assert!(
                !reused.contains(omitted),
                "reuse prompt must omit {omitted:?}: {reused}"
            );
        }

        // Without prior selection turns the full ticket context is retained.
        let full = build_prompt_with_sections(&ticket, ActorRole::Verifier, &[child]);
        assert!(
            full.contains("You are acting as the verifier for ticket"),
            "{full}"
        );
        assert!(
            !full.contains("reuse the ticket context already in this session above"),
            "{full}"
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
                full.contains(present),
                "full prompt keeps {present:?}: {full}"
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

        let selection = build_document_selection_prompt(
            &ticket,
            ActorRole::Verifier,
            &two_document_library().document_catalog(),
        );
        assert_eq!(
            selection.matches("auth is ad hoc").count(),
            1,
            "selection prompt deduplicates ticket details too: {selection}"
        );
        assert_eq!(
            selection.matches("notes: cookies only").count(),
            1,
            "{selection}"
        );
    }

    #[test]
    fn task_prompts_include_operating_rules_and_version_directions() {
        let ticket = ticket_in(Status::Verifying);
        for role in ActorRole::ALL {
            if matches!(role, ActorRole::Human | ActorRole::System) {
                continue;
            }
            for reuse in [false, true] {
                let prompt = build_task_prompt(&ticket, role, &[], reuse);
                assert!(prompt.contains("## Operating rules"), "{role}: {prompt}");
                for rule in [
                    "Honor exact versions pinned in the proposal or design",
                    "researching latest versions",
                    "choose one sensible default",
                    "enumerating alternatives",
                    "Do not re-derive facts already present in the ticket context",
                    "Run host toolchain and Unix utilities on the host through the host bridge",
                    "PATH shims executing on the host",
                    "`unicron host-exec <tool> [args...]`",
                    "do not install tools in the container",
                    "`UNICRON_HOST_TOOL_MISSING: <tool>`",
                    "end with `unicron-verdict: host-tool-missing: <tool>`",
                    "instead of falling back or reporting a generic failure",
                    "because Unicron requests the host install it",
                    "Avoid redundant reading",
                    "rely on the ticket context and change artifacts already in this session",
                    "do not open OpenSpec workflow-guide skills or CLI help",
                    "unless a required step is otherwise unclear",
                    "prefer `openspec instructions` when CLI guidance is needed",
                    "bound long file or shell output",
                    "Avoid duplicate work",
                    "do not re-run the same build or test suite within a role",
                    "unless inputs changed",
                    "Use CodeGraph for symbol lookup in non-trivial indexed codebases",
                    "read known paths directly for tiny or new workspaces",
                    "when CodeGraph output omits the source",
                    "`cmp`/`sha256sum`-style byte checks over shell-capture tricks",
                    "Batch related shell, build, and test actions into fewer tool calls",
                    "Never use `/tmp` or paths outside the repository for harnesses",
                    "keep repeatable tests and evidence inside the repository",
                ] {
                    assert!(
                        prompt.contains(rule),
                        "{role} (reuse={reuse}) missing rule {rule:?}: {prompt}"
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
                        prompt.contains("do not re-research latest versions unless a pin is missing or incompatible"),
                        "{role} prompt directs not re-researching latest unless missing/incompatible: {prompt}"
                    );
                }
            }
        }
    }

    #[test]
    fn every_status_role_prompt_carries_the_needfulness_definition_and_not_needed_protocol() {
        for status in Status::ALL {
            let Some(role) = status.default_role() else {
                continue;
            };
            let mut ticket = unicron_core::test_support::fully_loaded_ticket();
            unicron_core::test_support::walk_to(&mut ticket, status);
            let prompt = build_task_prompt(&ticket, role, &[], false);
            assert!(
                prompt.starts_with("## Verdict protocol"),
                "{status}/{role}: static prefix leads: {prompt}"
            );
            assert!(
                prompt.contains("## Needfulness evaluation"),
                "{status}/{role}: missing needfulness section: {prompt}"
            );
            assert!(
                prompt.contains(
                    "Needed means valuable outcomes will occur if you work through to conclusion \
                     of your role's goal before the ticket hands off to the next status on the \
                     board"
                ),
                "{status}/{role}: missing definition of needed: {prompt}"
            );
            assert!(
                prompt.contains("Before doing any work, evaluate whether this ticket is needed"),
                "{status}/{role}: missing evaluate-before-work rule: {prompt}"
            );
            assert!(
                prompt.contains("do not modify files"),
                "{status}/{role}: missing no-file-changes rule: {prompt}"
            );
            assert!(
                prompt.contains("`unicron-verdict: not-needed: <reason>`"),
                "{status}/{role}: missing not-needed protocol: {prompt}"
            );
            let step = prompt.find("## Your step").expect("step ask");
            let needfulness = prompt
                .find("## Needfulness evaluation")
                .expect("needfulness block");
            assert!(
                step < needfulness,
                "{status}/{role}: needfulness follows the step ask in the dynamic part"
            );
            assert!(
                prompt.contains("`unicron-verdict: failed: <summary>`"),
                "{status}/{role}: existing verdict lines remain: {prompt}"
            );
        }
    }

    struct TurnScriptedGateway {
        inner: StubSessionGateway,
        selection_reply: String,
        piece_reply: Option<String>,
        task_reply: Option<String>,
        fail_switch_to: Option<String>,
    }

    impl TurnScriptedGateway {
        fn new(selection_reply: &str, task_reply: Option<&str>) -> Self {
            Self {
                inner: StubSessionGateway::new(),
                selection_reply: selection_reply.to_string(),
                piece_reply: Some(selection_reply.to_string()),
                task_reply: task_reply.map(str::to_string),
                fail_switch_to: None,
            }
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
            if self.fail_switch_to.as_deref() == Some(model) {
                return Err(GatewayError::Backend(format!(
                    "injected switch failure for {model}"
                )));
            }
            self.inner.switch_model(session_id, model).await
        }

        async fn transcript(&self, session_id: &str) -> Result<Vec<TranscriptEntry>, GatewayError> {
            let prompts = self.inner.prompts();
            if prompts.len() == self.inner.tool_free_prompts().len() {
                let mut transcript = Vec::new();
                for (index, (_, prompt)) in prompts.iter().enumerate() {
                    transcript.push(TranscriptEntry {
                        speaker: "user".to_string(),
                        content: prompt.clone(),
                        at: unicron_core::time::now(),
                        model: None,
                        previous_model: None,
                        tools: Vec::new(),
                    });
                    let reply = if index == 0 {
                        Some(&self.selection_reply)
                    } else {
                        self.piece_reply.as_ref()
                    };
                    if let Some(reply) = reply {
                        transcript.push(assistant_entry(reply));
                    }
                    transcript.push(idle_entry("run succeeded"));
                }
                return Ok(transcript);
            }

            let task_prompt = prompts.last().expect("task prompt was delivered").1.clone();
            let mut transcript = vec![
                assistant_entry(&self.selection_reply),
                idle_entry("run succeeded"),
                TranscriptEntry {
                    speaker: "user".to_string(),
                    content: task_prompt,
                    at: unicron_core::time::now(),
                    model: None,
                    previous_model: None,
                    tools: Vec::new(),
                },
            ];
            if let Some(reply) = &self.task_reply {
                transcript.push(assistant_entry(reply));
            }
            transcript.push(idle_entry("run succeeded"));
            if prompts
                .last()
                .is_none_or(|(prompt_session, _)| prompt_session != session_id)
            {
                return Err(GatewayError::SessionNotFound(session_id.to_string()));
            }
            Ok(transcript)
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
        selection_reply: &str,
        task_reply: Option<&str>,
    ) -> TurnScriptedRunner {
        turn_scripted_runner_with_config(
            library,
            selection_reply,
            task_reply,
            config(),
            DEFAULT_PIECE_BUDGET_CHARS,
        )
    }

    fn turn_scripted_runner_with_config(
        library: SidecarLibrary,
        selection_reply: &str,
        task_reply: Option<&str>,
        config: unicron_config::Config,
        piece_budget_chars: usize,
    ) -> TurnScriptedRunner {
        RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            TurnScriptedGateway::new(selection_reply, task_reply),
            CollectorFanout::new(),
            RoleModels::from_config(&config).expect("models resolve"),
            RunnerOptions {
                library: Some(Arc::new(library)),
                piece_budget_chars,
                proof_verifier: Some(fake_verified_proof),
                lifecycle: passing_lifecycle_option(),
                ..RunnerOptions::default()
            },
        )
    }

    #[tokio::test]
    async fn a_role_step_selects_documents_and_prunes_pieces_in_the_same_session() {
        let runner = turn_scripted_runner(
            section_library(),
            "unicron-documents: vol-01-code\nunicron-pieces: vol-01-code#1-1-clarity\nunicron-verdict: ok",
            Some("task work complete\nunicron-verdict: ok"),
        );
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);

        let prompts = runner.gateway().prompts();
        assert_eq!(
            prompts.len(),
            3,
            "document prompt, piece prompt, then task prompt"
        );
        assert_eq!(prompts[0].0, prompts[1].0, "turns share one session");
        assert_eq!(prompts[1].0, prompts[2].0, "turns share one session");
        assert_eq!(
            runner.gateway().tool_free_prompts(),
            vec![prompts[0].0.clone(), prompts[1].0.clone()],
            "both selection prompts use tool-free permissions"
        );
        assert!(
            prompts[0].1.starts_with(
                "You are selecting best practices documents before acting as the verifier"
            ),
            "{}",
            prompts[0].1
        );
        assert!(prompts[0].1.contains("[vol-01-code]"), "{}", prompts[0].1);
        assert!(
            prompts[1]
                .1
                .starts_with("You are pruning selected best practices documents for the verifier"),
            "{}",
            prompts[1].1
        );
        assert!(
            prompts[1].1.contains("vol-01-code#1-1-clarity"),
            "{}",
            prompts[1].1
        );
        assert!(
            prompts[2]
                .1
                .contains("## Best practices pieces selected for this task"),
            "{}",
            prompts[2].1
        );
        assert!(prompts[2].1.contains("Child body."), "{}", prompts[2].1);
        assert!(
            !prompts[2].1.contains("Chapter body."),
            "only the selected piece is read into the task prompt: {}",
            prompts[2].1
        );
        assert!(
            prompts[2]
                .1
                .contains("You are acting as the verifier for this ticket"),
            "{}",
            prompts[2].1
        );
        assert!(
            prompts[2]
                .1
                .contains("reuse the ticket context already in this session above"),
            "{}",
            prompts[2].1
        );
        for omitted in [
            "## Proposal",
            "## Supplemental documentation",
            "## Current-state documentation",
        ] {
            assert!(
                !prompts[2].1.contains(omitted),
                "selection-turn task prompt omits {omitted:?}: {}",
                prompts[2].1
            );
        }
        assert!(prompts[0].1.contains("## Proposal"), "{}", prompts[0].1);
        assert!(
            prompts[0].1.contains("## Current-state documentation"),
            "{}",
            prompts[0].1
        );
    }

    #[tokio::test]
    async fn document_none_skips_piece_selection_and_proceeds_without_pieces() {
        let runner = turn_scripted_runner(
            section_library(),
            "unicron-documents: none\nunicron-verdict: ok",
            Some("unicron-verdict: ok"),
        );
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 2, "document selection then task prompt");
        assert!(
            prompts[0].1.starts_with(
                "You are selecting best practices documents before acting as the verifier"
            ),
            "{}",
            prompts[0].1
        );
        assert!(
            !prompts[1]
                .1
                .contains("## Best practices pieces selected for this task"),
            "{}",
            prompts[1].1
        );
    }

    #[tokio::test]
    async fn piece_none_proceeds_without_extra_pieces() {
        let runner = turn_scripted_runner(
            section_library(),
            "unicron-documents: vol-01-code\nunicron-pieces: none\nunicron-verdict: ok",
            Some("task work complete\nunicron-verdict: ok"),
        );
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 3);
        assert!(
            !prompts[2]
                .1
                .contains("## Best practices pieces selected for this task"),
            "{}",
            prompts[2].1
        );
    }

    #[tokio::test]
    async fn a_silent_task_fails_even_when_selection_returned_a_verdict() {
        let runner = turn_scripted_runner(
            section_library(),
            "unicron-documents: none\nunicron-verdict: ok",
            None,
        );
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
            other => panic!("a selection verdict cannot complete a silent task: {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_missing_document_selection_line_fails_the_step_without_a_task_prompt() {
        let runner = test_runner_with_library(section_library());
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        match outcome.kind {
            OutcomeKind::Failed { summary, .. } => {
                assert!(
                    summary.contains("bestpractices document selection failed"),
                    "{summary}"
                );
                assert!(
                    summary.contains("no bestpractices document selection line"),
                    "{summary}"
                );
            }
            other => panic!("expected a failed step, got {other:?}"),
        }
        let audit = outcome.audit.as_ref().expect("selection failure audit");
        assert_eq!(
            audit.failure_stage.as_deref(),
            Some("document_selection_protocol")
        );
        assert!(audit.selection_ran);
        assert_eq!(audit.outcome, StepOutcome::Failed);
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 1, "no task prompt after a selection failure");
        assert!(
            prompts[0].1.starts_with(
                "You are selecting best practices documents before acting as the verifier"
            ),
            "{}",
            prompts[0].1
        );
    }

    #[tokio::test]
    async fn a_missing_piece_selection_line_fails_the_step_without_a_task_prompt() {
        let runner = turn_scripted_runner(
            section_library(),
            "unicron-documents: vol-01-code\nunicron-verdict: ok",
            Some("unicron-verdict: ok"),
        );
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        match outcome.kind {
            OutcomeKind::Failed { summary, .. } => {
                assert!(
                    summary.contains("bestpractices piece selection failed"),
                    "{summary}"
                );
                assert!(
                    summary.contains("no bestpractices piece selection line"),
                    "{summary}"
                );
            }
            other => panic!("expected a failed step, got {other:?}"),
        }
        let prompts = runner.gateway().prompts();
        assert_eq!(
            prompts.len(),
            2,
            "document selection then failed piece selection; no task prompt"
        );
    }

    #[tokio::test]
    async fn a_silent_piece_turn_cannot_reuse_the_document_turn_reply() {
        let mut runner = turn_scripted_runner(
            section_library(),
            "unicron-documents: vol-01-code\nunicron-pieces: vol-01-code#1-1-clarity",
            Some("unicron-verdict: ok"),
        );
        runner.gateway.piece_reply = None;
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
                assert!(summary.contains("no assistant message"), "{summary}");
            }
            other => panic!("a silent piece turn must fail: {other:?}"),
        }
        assert_eq!(runner.gateway().prompts().len(), 2);
    }

    #[tokio::test]
    async fn unknown_and_out_of_scope_ids_are_ignored_while_selected_pieces_load() {
        let runner = turn_scripted_runner(
            two_document_library(),
            "unicron-documents: missing-doc, vol-01-code\nunicron-pieces: vol-02-deps#1-scope, bogus#id, vol-01-code#1-1-clarity\nunicron-verdict: ok",
            Some("unicron-verdict: ok"),
        );
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 3);
        assert!(prompts[2].1.contains("Child body."), "{}", prompts[2].1);
        assert!(
            !prompts[2].1.contains("Dependency child."),
            "piece from an unselected document must not load: {}",
            prompts[2].1
        );
    }

    #[tokio::test]
    async fn a_tool_free_selection_failure_never_delivers_a_task_prompt() {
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
        assert!(runner.gateway().prompts().is_empty());
    }

    #[tokio::test]
    async fn without_a_library_the_step_keeps_a_single_prompt() {
        let runner = test_runner();
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        let audit = outcome.audit.as_ref().expect("step audit attached");
        assert_eq!(audit.task_model.as_deref(), Some("other/verifier-model"));
        assert_eq!(audit.task_effort.as_deref(), Some("default"));
        assert_eq!(audit.selection_model, None);
        assert!(!audit.selection_ran);
        assert_eq!(
            audit.selection_skipped_reason.as_deref(),
            Some("no library configured")
        );
        assert_eq!(audit.budget_chars, DEFAULT_PIECE_BUDGET_CHARS);
        assert!(audit.selected_documents.is_empty());
        assert!(audit.kept_pieces.is_empty());
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 1);
        assert!(
            prompts[0].1.starts_with("## Verdict protocol"),
            "the static protocol leads the single prompt: {}",
            prompts[0].1
        );
        assert!(prompts[0].1.contains("## Proposal"), "{}", prompts[0].1);
        assert!(
            prompts[0].1.contains("## Current-state documentation"),
            "{}",
            prompts[0].1
        );
        assert!(
            !prompts[0]
                .1
                .contains("reuse the ticket context already in this session above"),
            "no-selection prompt keeps full context rather than a reuse line: {}",
            prompts[0].1
        );
        assert!(
            prompts[0].1.contains("## Operating rules"),
            "{}",
            prompts[0].1
        );
    }

    #[test]
    fn piece_budget_keeps_within_budget_and_exact_fit() {
        let library = budget_library();
        let pieces: Vec<&SidecarSection> = library.sections().iter().collect();
        assert_eq!(
            pieces
                .iter()
                .map(|piece| piece.char_count())
                .collect::<Vec<_>>(),
            vec![4, 10, 2]
        );

        // Within budget: every selected piece is kept.
        let (kept, omitted, kept_chars) = apply_piece_budget(pieces.clone(), 16);
        assert_eq!(
            kept.iter()
                .map(|piece| piece.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a#document", "b#document", "c#document"]
        );
        assert!(omitted.is_empty());
        assert_eq!(kept_chars, 16);

        // Exact-fit boundary: the piece whose addition lands exactly on the
        // budget is kept; the following piece is omitted.
        let (kept, omitted, kept_chars) = apply_piece_budget(pieces.clone(), 14);
        assert_eq!(
            kept.iter()
                .map(|piece| piece.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a#document", "b#document"]
        );
        assert_eq!(
            omitted
                .iter()
                .map(|piece| piece.id.as_str())
                .collect::<Vec<_>>(),
            vec!["c#document"]
        );
        assert_eq!(kept_chars, 14);
        assert_eq!(kept_chars, 14, "exact fit is kept, not omitted");

        // Exact fit for the first piece alone.
        let (kept, omitted, kept_chars) = apply_piece_budget(pieces.clone(), 4);
        assert_eq!(
            kept.iter()
                .map(|piece| piece.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a#document"]
        );
        assert_eq!(
            omitted
                .iter()
                .map(|piece| piece.id.as_str())
                .collect::<Vec<_>>(),
            vec!["b#document", "c#document"]
        );
        assert_eq!(kept_chars, 4);
    }

    #[test]
    fn piece_budget_omits_the_offending_piece_and_all_later_ones() {
        let library = budget_library();
        let pieces: Vec<&SidecarSection> = library.sections().iter().collect();

        // Budget 6: `a` (4 chars) fits, `b` (10 chars) is the first piece that
        // exceeds the remaining budget, and `c` (2 chars) would fit the
        // remaining 2 chars but is omitted because it comes after the
        // offending piece.
        let (kept, omitted, kept_chars) = apply_piece_budget(pieces, 6);
        assert_eq!(
            kept.iter()
                .map(|piece| piece.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a#document"]
        );
        assert_eq!(
            omitted
                .iter()
                .map(|piece| piece.id.as_str())
                .collect::<Vec<_>>(),
            vec!["b#document", "c#document"]
        );
        assert_eq!(kept_chars, 4);
    }

    #[test]
    fn piece_budget_empty_selection_yields_nothing() {
        let (kept, omitted, kept_chars) = apply_piece_budget(Vec::new(), 100);
        assert!(kept.is_empty());
        assert!(omitted.is_empty());
        assert_eq!(kept_chars, 0);
    }

    #[tokio::test]
    async fn over_budget_piece_selection_loads_only_kept_piece_text_into_the_task_prompt() {
        let runner = turn_scripted_runner_with_config(
            budget_library(),
            "unicron-documents: a, b, c\n\
             unicron-pieces: a#document, b#document, c#document\n\
             unicron-verdict: ok",
            Some("task work complete\nunicron-verdict: ok"),
            config(),
            6,
        );
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);

        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 3, "selection turns then task prompt");
        assert!(
            prompts[1]
                .1
                .contains("applicable character budget is 6 characters"),
            "{}",
            prompts[1].1
        );
        let task = &prompts[2].1;
        assert!(task.contains("AAAA"), "kept piece text is loaded: {task}");
        assert!(
            !task.contains("BBBBBBBBBB"),
            "the offending over-budget piece is omitted: {task}"
        );
        assert!(
            !task.contains("QQ"),
            "pieces after the offending piece are omitted too: {task}"
        );
        assert!(task.contains("<!-- piece a#document | a.md -->"), "{task}");
        assert!(!task.contains("<!-- piece b#document"), "{task}");
        assert!(!task.contains("<!-- piece c#document"), "{task}");
    }

    #[tokio::test]
    async fn selection_model_switches_before_selection_and_restores_task_model_before_task() {
        let runner = turn_scripted_runner_with_config(
            section_library(),
            "unicron-documents: vol-01-code\n\
             unicron-pieces: vol-01-code#1-1-clarity\n\
             unicron-verdict: ok",
            Some("task work complete\nunicron-verdict: ok"),
            config_with_selection_model(Some("opencode/selection-model")),
            DEFAULT_PIECE_BUDGET_CHARS,
        );
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);

        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 3);
        let session_id = prompts[0].0.clone();
        assert_eq!(
            runner.gateway().inner.model_switches(),
            vec![
                (session_id.clone(), "opencode/selection-model".to_string()),
                (session_id.clone(), "other/verifier-model".to_string()),
            ],
            "switch to selection model before selection, restore task model before task"
        );
        assert_eq!(
            runner.gateway().inner.active_model(&session_id).as_deref(),
            Some("other/verifier-model"),
            "the session ends on the role task model"
        );
    }

    #[tokio::test]
    async fn no_selection_model_or_empty_library_makes_no_model_switches() {
        // No selection model configured: selection runs under the task model.
        let runner = turn_scripted_runner(
            section_library(),
            "unicron-documents: vol-01-code\n\
             unicron-pieces: vol-01-code#1-1-clarity\n\
             unicron-verdict: ok",
            Some("unicron-verdict: ok"),
        );
        let ticket = ticket_in(Status::Verifying);
        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        assert!(runner.gateway().inner.model_switches().is_empty());
        let audit = outcome.audit.as_ref().expect("selection audit");
        assert_eq!(
            audit.selection_model.as_deref(),
            Some("other/verifier-model"),
            "selection falls back to the role task model"
        );
        assert_eq!(audit.selection_effort.as_deref(), Some("default"));
        let session_id = runner.gateway().prompts()[0].0.clone();
        assert_eq!(
            runner.gateway().inner.active_model(&session_id).as_deref(),
            Some("other/verifier-model")
        );

        // Selection model configured but no library loaded: no selection turns
        // and no switch calls.
        let no_library_runner = RoleRunner::new(
            InMemoryWorkQueue::new(),
            InMemoryTicketRepository::new(),
            StubSessionGateway::new(),
            CollectorFanout::new(),
            RoleModels::from_config(&config_with_selection_model(Some(
                "opencode/selection-model",
            )))
            .expect("models resolve"),
            RunnerOptions {
                library: None,
                proof_verifier: Some(fake_verified_proof),
                ..RunnerOptions::default()
            },
        );
        let outcome = no_library_runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        assert!(no_library_runner.gateway().model_switches().is_empty());
        assert_eq!(no_library_runner.gateway().prompts().len(), 1);

        // Selection model configured but the library is empty: same.
        let empty_library_runner = turn_scripted_runner_with_config(
            SidecarLibrary::default(),
            "unicron-verdict: ok",
            Some("unicron-verdict: ok"),
            config_with_selection_model(Some("opencode/selection-model")),
            DEFAULT_PIECE_BUDGET_CHARS,
        );
        let outcome = empty_library_runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        assert!(
            empty_library_runner
                .gateway()
                .inner
                .model_switches()
                .is_empty()
        );
        assert_eq!(empty_library_runner.gateway().prompts().len(), 1);
    }

    #[tokio::test]
    async fn selection_cache_reuses_successful_selection_without_turns_or_switches() {
        let runner = turn_scripted_runner_with_config(
            section_library(),
            "unicron-documents: vol-01-code\n\
             unicron-pieces: vol-01-code#1-1-clarity\n\
             unicron-verdict: ok",
            Some("task work complete\nunicron-verdict: ok"),
            config_with_selection_model(Some("opencode/selection-model")),
            DEFAULT_PIECE_BUDGET_CHARS,
        );
        let ticket = ticket_in(Status::Verifying);

        let first = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(first.kind, OutcomeKind::Completed);
        let first_audit = first.audit.as_ref().expect("first audit");
        assert!(first_audit.selection_ran);
        assert!(!first_audit.selection_reused);
        assert_eq!(
            first_audit.selected_documents,
            vec!["vol-01-code".to_string()]
        );
        assert_eq!(
            first_audit.requested_pieces,
            vec!["vol-01-code#1-1-clarity".to_string()]
        );
        let kept_before = first_audit.kept_pieces.clone();
        let total_before = first_audit.total_chars;
        assert_eq!(runner.gateway().prompts().len(), 3);
        let switches_before = runner.gateway().inner.model_switches();
        assert_eq!(switches_before.len(), 2, "selection switch and restore");

        let second = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(second.kind, OutcomeKind::Completed);
        let audit = second.audit.as_ref().expect("second audit");
        assert!(!audit.selection_ran);
        assert!(audit.selection_reused);
        assert_eq!(
            audit.selection_skipped_reason.as_deref(),
            Some("selection reused from a previous step")
        );
        assert_eq!(audit.selected_documents, vec!["vol-01-code".to_string()]);
        assert_eq!(
            audit.requested_pieces,
            vec!["vol-01-code#1-1-clarity".to_string()]
        );
        assert_eq!(audit.kept_pieces, kept_before);
        assert_eq!(audit.total_chars, total_before);
        assert_eq!(audit.budget_chars, DEFAULT_PIECE_BUDGET_CHARS);
        assert_eq!(
            audit.selection_model.as_deref(),
            Some("opencode/selection-model")
        );
        assert_eq!(audit.selection_effort.as_deref(), Some("default"));

        let prompts = runner.gateway().prompts();
        assert_eq!(
            prompts.len(),
            4,
            "a cache hit delivers only the task prompt: {prompts:?}"
        );
        let task_prompt = &prompts[3].1;
        assert!(
            !task_prompt.contains("## Best practices pieces selected for this task")
                || task_prompt.contains("Child body."),
            "{task_prompt}"
        );
        assert!(
            task_prompt.contains("Child body."),
            "cached pieces are re-resolved into the task prompt: {task_prompt}"
        );
        assert!(
            task_prompt.contains("You are acting as the verifier for ticket"),
            "cache hits deliver full ticket context (not a reuse line): {task_prompt}"
        );
        assert!(
            !task_prompt.contains("reuse the ticket context already in this session above"),
            "{task_prompt}"
        );
        assert_eq!(
            runner.gateway().inner.model_switches(),
            switches_before,
            "cache hits skip selection model switches and restores"
        );
    }

    #[test]
    fn selection_cache_key_changes_with_every_shaping_dimension() {
        let ticket = ticket_in(Status::Verifying);
        let baseline =
            selection_cache_key(&ticket, ActorRole::Verifier, DEFAULT_PIECE_BUDGET_CHARS);

        let mut changed_title = ticket.clone();
        changed_title.title = "Ship login with MFA".to_string();
        assert_ne!(
            baseline,
            selection_cache_key(
                &changed_title,
                ActorRole::Verifier,
                DEFAULT_PIECE_BUDGET_CHARS
            )
        );

        let mut changed_intake = ticket.clone();
        changed_intake.intake =
            Intake::from_parts(Some("new goal".to_string()), Vec::new(), Vec::new());
        assert_ne!(
            baseline,
            selection_cache_key(
                &changed_intake,
                ActorRole::Verifier,
                DEFAULT_PIECE_BUDGET_CHARS
            )
        );

        let mut changed_proposal = ticket.clone();
        changed_proposal.openspec.as_mut().unwrap().proposal =
            Some("INVEST: different proposal".to_string());
        assert_ne!(
            baseline,
            selection_cache_key(
                &changed_proposal,
                ActorRole::Verifier,
                DEFAULT_PIECE_BUDGET_CHARS
            )
        );

        let mut changed_docs = ticket.clone();
        changed_docs.openspec.as_mut().unwrap().supplemental_docs = vec!["extra notes".to_string()];
        assert_ne!(
            baseline,
            selection_cache_key(
                &changed_docs,
                ActorRole::Verifier,
                DEFAULT_PIECE_BUDGET_CHARS
            )
        );

        let mut changed_current = ticket.clone();
        changed_current.current_state_doc = Some("new current state".to_string());
        assert_ne!(
            baseline,
            selection_cache_key(
                &changed_current,
                ActorRole::Verifier,
                DEFAULT_PIECE_BUDGET_CHARS
            )
        );

        let mut changed_change_id = ticket.clone();
        changed_change_id.openspec.as_mut().unwrap().change_id = "other-change".to_string();
        assert_ne!(
            baseline,
            selection_cache_key(
                &changed_change_id,
                ActorRole::Verifier,
                DEFAULT_PIECE_BUDGET_CHARS
            )
        );

        let mut changed_status = ticket.clone();
        changed_status.status = Status::Implementing;
        assert_ne!(
            baseline,
            selection_cache_key(
                &changed_status,
                ActorRole::Verifier,
                DEFAULT_PIECE_BUDGET_CHARS
            )
        );

        assert_ne!(
            baseline,
            selection_cache_key(&ticket, ActorRole::Implementer, DEFAULT_PIECE_BUDGET_CHARS)
        );
        assert_ne!(
            baseline,
            selection_cache_key(&ticket, ActorRole::Verifier, DEFAULT_PIECE_BUDGET_CHARS + 1)
        );

        assert_eq!(
            selection_cache_key(
                &changed_docs,
                ActorRole::Verifier,
                DEFAULT_PIECE_BUDGET_CHARS
            ),
            selection_cache_key(
                &changed_docs,
                ActorRole::Verifier,
                DEFAULT_PIECE_BUDGET_CHARS
            ),
            "identical context produces an identical key"
        );
    }

    #[tokio::test]
    async fn explicitly_configured_selection_model_equal_to_task_model_keeps_switches() {
        let runner = turn_scripted_runner_with_config(
            section_library(),
            "unicron-documents: vol-01-code\n\
             unicron-pieces: vol-01-code#1-1-clarity\n\
             unicron-verdict: ok",
            Some("unicron-verdict: ok"),
            config_with_selection_model(Some("other/verifier-model")),
            DEFAULT_PIECE_BUDGET_CHARS,
        );
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        let session_id = runner.gateway().prompts()[0].0.clone();
        assert_eq!(
            runner.gateway().inner.model_switches(),
            vec![
                (session_id.clone(), "other/verifier-model".to_string()),
                (session_id.clone(), "other/verifier-model".to_string()),
            ],
            "an explicit selection model remains explicit even when equal to the task model"
        );
        assert_eq!(
            runner.gateway().inner.active_model(&session_id).as_deref(),
            Some("other/verifier-model")
        );
    }

    #[tokio::test]
    async fn document_none_with_selection_model_still_restores_the_task_model() {
        let runner = turn_scripted_runner_with_config(
            section_library(),
            "unicron-documents: none\nunicron-verdict: ok",
            Some("unicron-verdict: ok"),
            config_with_selection_model(Some("opencode/selection-model")),
            DEFAULT_PIECE_BUDGET_CHARS,
        );
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        let prompts = runner.gateway().prompts();
        assert_eq!(prompts.len(), 2, "document selection then task prompt");
        let session_id = prompts[0].0.clone();
        assert_eq!(
            runner.gateway().inner.model_switches(),
            vec![
                (session_id.clone(), "opencode/selection-model".to_string()),
                (session_id.clone(), "other/verifier-model".to_string()),
            ],
            "the document-none path still restores before the task prompt"
        );
        assert_eq!(
            runner.gateway().inner.active_model(&session_id).as_deref(),
            Some("other/verifier-model")
        );
    }

    #[tokio::test]
    async fn selection_model_switch_failure_fails_the_step_without_prompts() {
        let runner = turn_scripted_runner_with_config(
            section_library(),
            "unicron-documents: vol-01-code\nunicron-verdict: ok",
            Some("unicron-verdict: ok"),
            config_with_selection_model(Some("opencode/selection-model")),
            DEFAULT_PIECE_BUDGET_CHARS,
        );
        runner
            .gateway()
            .inner
            .fail_switch_model(GatewayError::Backend("selection switch denied".into()));
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        match outcome.kind {
            OutcomeKind::Failed { summary, .. } => {
                assert!(
                    summary
                        .contains("failed to switch the verifier session to the selection model"),
                    "{summary}"
                );
                assert!(summary.contains("selection switch denied"), "{summary}");
            }
            other => panic!("expected a failed step, got {other:?}"),
        }
        let audit = outcome.audit.as_ref().expect("switch failure audit");
        assert_eq!(
            audit.failure_stage.as_deref(),
            Some("selection_model_switch")
        );
        assert_eq!(
            audit.selection_model.as_deref(),
            Some("opencode/selection-model")
        );
        assert_eq!(audit.task_model.as_deref(), Some("other/verifier-model"));
        assert!(!audit.selection_ran);
        assert!(
            runner.gateway().prompts().is_empty(),
            "no selection or task prompt is delivered after a switch failure"
        );
        assert!(runner.gateway().inner.model_switches().is_empty());
    }

    #[tokio::test]
    async fn task_model_restore_failure_fails_the_step_without_a_task_prompt() {
        let mut runner = turn_scripted_runner_with_config(
            section_library(),
            "unicron-documents: vol-01-code\n\
             unicron-pieces: vol-01-code#1-1-clarity\n\
             unicron-verdict: ok",
            Some("unicron-verdict: ok"),
            config_with_selection_model(Some("opencode/selection-model")),
            DEFAULT_PIECE_BUDGET_CHARS,
        );
        runner.gateway.fail_switch_to = Some("other/verifier-model".to_string());
        let ticket = ticket_in(Status::Verifying);

        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        match outcome.kind {
            OutcomeKind::Failed { summary, .. } => {
                assert!(
                    summary.contains(
                        "failed to restore the verifier task model before the task prompt"
                    ),
                    "{summary}"
                );
                assert!(
                    summary.contains("injected switch failure for other/verifier-model"),
                    "{summary}"
                );
            }
            other => panic!("expected a failed step, got {other:?}"),
        }
        let prompts = runner.gateway().prompts();
        assert_eq!(
            prompts.len(),
            2,
            "selection prompts were sent, but no task prompt was delivered"
        );
        assert_eq!(
            runner.gateway().tool_free_prompts().len(),
            2,
            "both sent prompts are the tool-free selection turns"
        );
        assert!(
            prompts[1]
                .1
                .starts_with("You are pruning selected best practices documents"),
            "{}",
            prompts[1].1
        );
        assert_eq!(
            runner.gateway().inner.model_switches(),
            vec![(prompts[0].0.clone(), "opencode/selection-model".to_string())],
            "the failed restore was not recorded as a switch"
        );
        let audit = outcome.audit.as_ref().expect("restore failure audit");
        assert_eq!(audit.failure_stage.as_deref(), Some("task_model_restore"));
        assert_eq!(audit.selected_documents, vec!["vol-01-code".to_string()]);
        assert_eq!(
            audit.requested_pieces,
            vec!["vol-01-code#1-1-clarity".to_string()]
        );
        assert_eq!(audit.kept_pieces.len(), 1);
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
    fn practice_attestations_and_qa_lines_parse_from_the_final_assistant_message() {
        let kept = vec![
            "vol-01-code#1-1-clarity".to_string(),
            "vol-02-deps#1-scope".to_string(),
        ];
        let transcript = vec![
            assistant_entry("unicron-practice: vol-01-code#1-1-clarity applied — old"),
            assistant_entry(
                "unicron-practice: vol-01-code#1-1-clarity applied — added tests for login\n\
                 unicron-practice: vol-02-deps#1-scope n/a - already covered elsewhere\n\
                 unicron-practice: bogus#id applied — should be ignored\n\
                 unicron-qa: pass — guardrails satisfied\n\
                 unicron-verdict: ok",
            ),
        ];
        let parsed = parse_practice_attestations(&transcript, &kept);
        let applied = parsed
            .attestations
            .get("vol-01-code#1-1-clarity")
            .expect("applied attestation");
        assert_eq!(applied.status, PracticeAttestationStatus::Applied);
        assert_eq!(applied.evidence.as_deref(), Some("added tests for login"));
        let not_applicable = parsed
            .attestations
            .get("vol-02-deps#1-scope")
            .expect("n/a attestation");
        assert_eq!(
            not_applicable.status,
            PracticeAttestationStatus::NotApplicable
        );
        assert_eq!(
            not_applicable.evidence.as_deref(),
            Some("already covered elsewhere")
        );
        assert_eq!(parsed.unknown_piece_ids, vec!["bogus#id".to_string()]);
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

        // Kept ids with no line stay absent (the caller marks them missing);
        // a failing QA line records the reason; malformed lines are ignored.
        let parsed = parse_practice_attestations(
            &[assistant_entry(
                "unicron-qa: fail — violated guardrail 2\nunicron-verdict: ok",
            )],
            &kept,
        );
        assert!(parsed.attestations.is_empty());
        assert_eq!(parsed.qa, Some(QaAdherence::failed("violated guardrail 2")));
        assert!(parse_practice_attestation_line("unicron-practice: id").is_none());
        assert!(parse_practice_attestation_line("unicron-practice: id rejected — no").is_none());
        assert!(
            parse_practice_attestation_line("unicron-practice: vol-01-code#1-1-clarity applied")
                .is_none(),
            "applied attestations require evidence"
        );
        assert!(
            parse_practice_attestation_line("unicron-practice: vol-01-code#1-1-clarity n/a —")
                .is_none(),
            "not-applicable attestations require a reason"
        );
        assert!(parse_qa_adherence(&[assistant_entry("unicron-verdict: ok")]).is_none());
    }

    #[test]
    fn verifier_prompt_requires_piece_attestation_and_qa_without_other_roles() {
        let ticket = ticket_in(Status::Verifying);
        let library = two_document_library();
        let sections: Vec<&SidecarSection> = library
            .sections()
            .iter()
            .filter(|piece| piece.id == "vol-01-code#1-scope" || piece.id == "vol-02-deps#1-scope")
            .collect();
        let prompt = build_task_prompt(&ticket, ActorRole::Verifier, &sections, false);
        assert!(prompt.contains("vol-01-code#1-scope"), "{prompt}");
        assert!(prompt.contains("vol-02-deps#1-scope"), "{prompt}");
        assert!(
            prompt.contains("unicron-practice: <piece-id> applied — <concrete evidence"),
            "{prompt}"
        );
        assert!(
            prompt.contains("unicron-practice: <piece-id> n/a — <reason>"),
            "{prompt}"
        );
        assert!(prompt.contains("unicron-qa: pass — <summary>"), "{prompt}");
        assert!(prompt.contains("unicron-qa: fail — <reason>"), "{prompt}");

        for role in [
            ActorRole::Planner,
            ActorRole::Implementer,
            ActorRole::Gatekeeper,
        ] {
            let other = build_task_prompt(&ticket, role, &sections, false);
            assert!(
                other.contains("unicron-practice: <piece-id> applied"),
                "{role} prompt still requires per-piece attestation: {other}"
            );
            assert!(
                !other.contains("unicron-qa:"),
                "{role} prompt must not ask for the verifier QA line: {other}"
            );
        }

        // No kept pieces means no attestation section; non-verifiers never
        // receive the QA instruction.
        let empty = build_task_prompt(&ticket, ActorRole::Planner, &[], false);
        assert!(!empty.contains("## Best practices attestation"), "{empty}");
        assert!(!empty.contains("unicron-qa:"), "{empty}");
    }

    #[tokio::test]
    async fn step_audit_records_selection_metadata_budget_and_attestations() {
        let runner = turn_scripted_runner_with_config(
            budget_library(),
            "unicron-documents: a, b, c\n\
             unicron-pieces: a#document, b#document, c#document\n\
             unicron-verdict: ok",
            Some(
                "unicron-practice: a#document applied — abbreviated the budget\n\
                 unicron-practice: bogus#id applied — should be ignored\n\
                 unicron-qa: pass — guardrails honored\n\
                 unicron-verdict: ok",
            ),
            config(),
            6,
        );
        let ticket = ticket_in(Status::Verifying);
        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        let audit = outcome.audit.as_ref().expect("audit attached");
        assert_eq!(audit.role, ActorRole::Verifier);
        assert_eq!(audit.outcome, StepOutcome::Completed);
        assert_eq!(audit.needed, Some(true));
        assert!(audit.needfulness_reason.is_none());
        assert_eq!(audit.task_model.as_deref(), Some("other/verifier-model"));
        assert_eq!(audit.task_effort.as_deref(), Some("default"));
        assert_eq!(
            audit.selection_model.as_deref(),
            Some("other/verifier-model"),
            "selection falls back to the role task model"
        );
        assert_eq!(audit.selection_effort.as_deref(), Some("default"));
        assert!(audit.selection_ran);
        assert_eq!(audit.selection_skipped_reason, None);
        assert_eq!(audit.selected_documents, vec!["a", "b", "c"]);
        assert_eq!(
            audit.requested_pieces,
            vec!["a#document", "b#document", "c#document"]
        );
        assert_eq!(audit.budget_chars, 6);
        assert_eq!(audit.total_chars, 4);
        assert_eq!(audit.kept_pieces.len(), 1);
        let kept = &audit.kept_pieces[0];
        assert_eq!(kept.id, "a#document");
        assert_eq!(kept.document_id, "a");
        assert_eq!(kept.chars, 4);
        assert_eq!(kept.attestation.status, PracticeAttestationStatus::Applied);
        assert_eq!(
            kept.attestation.evidence.as_deref(),
            Some("abbreviated the budget")
        );
        assert_eq!(audit.omitted_pieces.len(), 2);
        assert_eq!(audit.omitted_pieces[0].id, "b#document");
        assert_eq!(audit.omitted_pieces[0].document_id.as_deref(), Some("b"));
        assert_eq!(audit.omitted_pieces[0].chars, Some(10));
        assert_eq!(audit.omitted_pieces[0].reason, OmissionReason::OverBudget);
        assert_eq!(audit.omitted_pieces[1].id, "c#document");
        assert_eq!(audit.omitted_pieces[1].reason, OmissionReason::OverBudget);
        assert_eq!(
            audit.qa_adherence,
            Some(QaAdherence::passed(Some("guardrails honored".to_string())))
        );
        assert_eq!(audit.failure_stage, None);
        assert!(!audit.has_missing_attestations());
    }

    #[tokio::test]
    async fn missing_attestations_and_unknown_subsumed_omissions_are_flagged_without_failing_the_step()
     {
        let runner = turn_scripted_runner(
            two_document_library(),
            "unicron-documents: missing-doc, vol-01-code, vol-02-deps\n\
             unicron-pieces: vol-01-code#1-scope, vol-01-code#1-1-clarity, \
             vol-02-deps#1-scope, bogus#id\n\
             unicron-verdict: ok",
            Some(
                "unicron-practice: vol-01-code#1-scope applied — kept the scope\n\
                 unicron-verdict: ok",
            ),
        );
        let ticket = ticket_in(Status::Verifying);
        let outcome = runner
            .run_step(&ticket, ActorRole::Verifier, Role::Verifier, None)
            .await;
        assert_eq!(
            outcome.kind,
            OutcomeKind::Completed,
            "missing attestation/QA never changes the verdict"
        );
        let audit = outcome.audit.as_ref().expect("audit attached");
        assert_eq!(audit.selected_documents, vec!["vol-01-code", "vol-02-deps"]);
        assert_eq!(audit.kept_pieces.len(), 2);
        assert_eq!(audit.kept_pieces[0].id, "vol-01-code#1-scope");
        assert_eq!(
            audit.kept_pieces[0].attestation.status,
            PracticeAttestationStatus::Applied
        );
        assert_eq!(audit.kept_pieces[1].id, "vol-02-deps#1-scope");
        assert!(audit.kept_pieces[1].attestation.is_missing());
        assert!(audit.has_missing_attestations());
        let subsumed = audit
            .omitted_pieces
            .iter()
            .find(|piece| piece.id == "vol-01-code#1-1-clarity")
            .expect("subsumed descendant omitted");
        assert_eq!(subsumed.reason, OmissionReason::DuplicateSubsumed);
        assert_eq!(subsumed.document_id.as_deref(), Some("vol-01-code"));
        let unknown = audit
            .omitted_pieces
            .iter()
            .find(|piece| piece.id == "bogus#id")
            .expect("unknown piece omitted");
        assert_eq!(unknown.reason, OmissionReason::Unknown);
        assert_eq!(unknown.document_id, None);
        assert_eq!(unknown.chars, None);
        assert_eq!(audit.qa_adherence, Some(QaAdherence::Missing));
    }

    #[tokio::test]
    async fn verifier_qa_failure_is_recorded_without_changing_the_verdict() {
        let runner = turn_scripted_runner(
            section_library(),
            "unicron-documents: vol-01-code\n\
             unicron-pieces: vol-01-code#1-1-clarity\n\
             unicron-verdict: ok",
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
    }

    #[tokio::test]
    async fn apply_step_outcome_records_the_best_practices_audit_event() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::Implementing);
        runner.repo().save(&mut ticket).await.unwrap();
        let mut audit = BestPracticesAudit::new(ActorRole::Implementer, 100);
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
        let mut audit = BestPracticesAudit::new(ActorRole::Implementer, 100);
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
        assert!(proposed.contains("failed naming the blocker"), "{proposed}");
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
        assert!(ready.contains("repeatable smoke and E2E tests"), "{ready}");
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
                "component and E2E tests",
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
                    ask.contains("`unicron-verdict: not-needed: <reason>`"),
                    "{status}: skip guidance missing: {ask}"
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
        for protected in [
            "openspec/changes/add-login/test-results.json",
            "openspec/changes/add-login/intent-proof.json",
            "openspec/changes/add-login/verification-plan.json",
            "openspec/changes/add-login/proofs/IntentProofs.lean",
            "openspec/changes/add-login/proofs/README.md",
            "openspec/changes/add-login/evidence/built_code.rs",
            "openspec/changes/add-login/evidence/test_code.rs",
        ] {
            assert!(
                !post_verification_change_allowed(protected, Some("add-login")),
                "{protected}"
            );
        }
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
        let runner = test_runner();
        let mut ticket = ticket_in(Status::SecurityEngineer);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "reviewed the change\nunicron-verdict: not-needed: no security surface changed",
        )]);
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
        runner.gateway().set_transcript(vec![assistant_entry(
            "no proposal value\nunicron-verdict: not-needed: not worth drafting a proposal",
        )]);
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
        let runner = test_runner();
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
        runner.gateway().set_transcript(vec![assistant_entry(
            "nothing left for privacy\nunicron-verdict: not-needed: no privacy obligation changed",
        )]);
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
    async fn skipped_final_step_with_unmet_dod_is_refused_and_counts_a_failure() {
        let runner = test_runner();
        let mut ticket = ticket_in(Status::PrivacyComplianceEngineer);
        let ticket_id = ticket.id;
        runner.repo().save(&mut ticket).await.unwrap();
        runner.gateway().set_transcript(vec![assistant_entry(
            "not needed\nunicron-verdict: not-needed: no privacy obligation changed",
        )]);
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
        let activity: Vec<_> = saved.agent_activity().collect();
        assert_eq!(activity.len(), 2, "skipped action plus failed final step");
        assert!(matches!(
            activity[0].kind,
            EventKind::AgentAction {
                outcome: ActionOutcome::Skipped,
                ..
            }
        ));
        assert!(matches!(
            activity[1].kind,
            EventKind::AgentAction {
                outcome: ActionOutcome::Failed,
                ..
            }
        ));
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
            }),
            integration: Some(SuiteResult {
                passed: false,
                summary: "2 failed".into(),
                output_ref: Some("openspec/changes/demo-change/evidence/integration.log".into()),
                status: unicron_core::SuiteStatus::Executed,
                evidence: vec!["tests/integration.rs".into()],
                residual_risk: None,
            }),
            e2e: None,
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
}
