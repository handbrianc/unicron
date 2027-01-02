//! Ports (design D2/D8 seams): ticket persistence, the work queue, and the
//! session gateway.
//!
//! The traits are async with native async-in-trait, desugared to
//! `impl Future<...> + Send` so generic callers can `tokio::spawn` their
//! futures without extra bounds. Later changes implement these ports with
//! sqlx (persistence) and NATS + the OpenCode HTTP API (orchestrator); this
//! crate ships in-memory implementations in [`crate::memory`].

use std::future::Future;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::escalation::{Escalation, EscalationCase};
use crate::event::ActorRole;
use crate::status::Status;
use crate::ticket::{Ticket, TicketId};
use crate::time::now;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StorageError {
    #[error("storage backend failure: {0}")]
    Backend(String),
    #[error("serialization failure: {0}")]
    Serde(String),
    /// The writer's view of the aggregate is stale (another writer saved
    /// first, design D2): the save was refused, nothing was overwritten.
    #[error("concurrent modification: {0}")]
    Conflict(String),
}

/// Persistence port for the ticket aggregate. `save` persists with
/// optimistic concurrency (design D2): the ticket's `version` is the
/// writer's view of the aggregate, the store refuses with
/// [`StorageError::Conflict`] when another writer saved since, and on
/// success bumps the ticket's version to the stored one — consecutive saves
/// from one aggregate keep comparing correctly. The caller's event list must
/// be the gap-free, 1-based audit trail; only the events the store does not
/// hold yet are appended.
pub trait TicketRepository: Send + Sync {
    fn save(&self, ticket: &mut Ticket) -> impl Future<Output = Result<(), StorageError>> + Send;

    fn get(
        &self,
        id: TicketId,
    ) -> impl Future<Output = Result<Option<Ticket>, StorageError>> + Send;

    fn list(&self) -> impl Future<Output = Result<Vec<Ticket>, StorageError>> + Send;

    /// The highest persisted work-order rank in `project` (`0` when none is
    /// ranked), used to allocate the next rank without loading every ticket
    /// and its event history. `include_unstamped` includes legacy rows whose
    /// project stamp is `NULL` (they belong to the boot binding). The default
    /// falls back to [`Self::list`] so existing test repositories keep
    /// compiling; Postgres overrides it with a project-scoped aggregate.
    fn max_work_order_in_project(
        &self,
        project: &str,
        include_unstamped: bool,
    ) -> impl Future<Output = Result<u64, StorageError>> + Send {
        async move {
            let tickets = self.list().await?;
            Ok(tickets
                .into_iter()
                .filter(|ticket| {
                    ticket.project.as_deref() == Some(project)
                        || (include_unstamped && ticket.project.is_none())
                })
                .filter_map(|ticket| ticket.work_order)
                .max()
                .unwrap_or(0))
        }
    }

    /// The earliest unfinished ticket of `project` in deterministic execution
    /// order — persisted work-order rank (legacy rows with no rank sort first,
    /// matching [`Ticket::execution_order_key`]), creation time, then id.
    /// `Done` is the only finished status; `Blocked` stays unfinished so an
    /// earlier blocked ticket holds back later work. `include_unstamped`
    /// includes legacy rows whose project stamp is `NULL` (they belong to the
    /// boot binding). The default falls back to [`Self::list`] so existing
    /// test repositories keep compiling; Postgres overrides it with a
    /// project-scoped `LIMIT 1` id query followed by loading only that
    /// aggregate and its events.
    fn earliest_unfinished_ticket_in_project(
        &self,
        project: &str,
        include_unstamped: bool,
    ) -> impl Future<Output = Result<Option<Ticket>, StorageError>> + Send {
        async move {
            let tickets = self.list().await?;
            Ok(tickets
                .into_iter()
                .filter(|ticket| {
                    (ticket.project.as_deref() == Some(project)
                        || (include_unstamped && ticket.project.is_none()))
                        && ticket.status != Status::Done
                })
                .min_by_key(Ticket::execution_order_key))
        }
    }

    /// The active-ticket window of `project`: the first `limit` unfinished,
    /// non-blocked ticket ids in deterministic execution order — persisted
    /// work-order rank (legacy rows with no rank sort first, matching
    /// [`Ticket::execution_order_key`]), creation time, then id. `Done` and
    /// `Blocked` tickets are excluded so neither occupies an active slot and a
    /// blocked ticket never stalls later work. `include_unstamped` includes
    /// legacy rows whose project stamp is `NULL` (they belong to the boot
    /// binding). The default falls back to [`Self::list`] so existing test
    /// repositories keep compiling; Postgres overrides it with a project-scoped
    /// ordered id query.
    fn active_unfinished_ticket_ids_in_project(
        &self,
        project: &str,
        include_unstamped: bool,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<TicketId>, StorageError>> + Send {
        async move {
            let mut tickets: Vec<Ticket> = self
                .list()
                .await?
                .into_iter()
                .filter(|ticket| {
                    (ticket.project.as_deref() == Some(project)
                        || (include_unstamped && ticket.project.is_none()))
                        && !matches!(ticket.status, Status::Done | Status::Blocked)
                })
                .collect();
            tickets.sort_by_key(Ticket::execution_order_key);
            tickets.truncate(limit);
            Ok(tickets.into_iter().map(|ticket| ticket.id).collect())
        }
    }

    /// Ticket ids in `project` blocked specifically on proposal approval,
    /// used by reconcile's automatic-approval safety net so those tickets can
    /// be resumed even though `Blocked` never occupies an active-window slot.
    /// `include_unstamped` includes legacy rows whose project stamp is `NULL`.
    /// The default falls back to [`Self::list`]; Postgres overrides it with a
    /// project-scoped column query.
    fn blocked_proposal_approval_ticket_ids_in_project(
        &self,
        project: &str,
        include_unstamped: bool,
    ) -> impl Future<Output = Result<Vec<TicketId>, StorageError>> + Send {
        async move {
            let tickets = self.list().await?;
            Ok(tickets
                .into_iter()
                .filter(|ticket| {
                    (ticket.project.as_deref() == Some(project)
                        || (include_unstamped && ticket.project.is_none()))
                        && ticket.status == Status::Blocked
                        && ticket
                            .blocked
                            .as_ref()
                            .is_some_and(|blocked| blocked.case == EscalationCase::ProposalApproval)
                })
                .map(|ticket| ticket.id)
                .collect())
        }
    }

    /// The OpenSpec change ids already linked by tickets in `project`, used
    /// to de-collide newly derived change ids without loading full ticket
    /// aggregates and event histories. The default falls back to
    /// [`Self::list`]; Postgres overrides it with a project-scoped column
    /// query.
    fn linked_change_ids_in_project(
        &self,
        project: &str,
        include_unstamped: bool,
    ) -> impl Future<Output = Result<Vec<String>, StorageError>> + Send {
        async move {
            let tickets = self.list().await?;
            Ok(tickets
                .into_iter()
                .filter(|ticket| {
                    ticket.project.as_deref() == Some(project)
                        || (include_unstamped && ticket.project.is_none())
                })
                .filter_map(|ticket| ticket.openspec.map(|link| link.change_id))
                .collect())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QueueError {
    #[error("queue backend failure: {0}")]
    Backend(String),
}

/// A work trigger: a ticket entered a status and the role configured for
/// that status should act (agent-orchestration spec: "Status entry invokes
/// the configured agent role").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkTrigger {
    pub ticket_id: TicketId,
    pub status: Status,
    /// The role to invoke; `None` for statuses without a configured role
    /// (no agent is invoked and the ticket waits).
    pub role: Option<ActorRole>,
    pub at: DateTime<Utc>,
}

impl WorkTrigger {
    pub fn for_status(ticket_id: TicketId, status: Status) -> Self {
        Self {
            ticket_id,
            status,
            role: status.default_role(),
            at: now(),
        }
    }
}

/// Work-queue port for agent triggers (NATS JetStream durable pull consumers
/// in a later change; triggers delivered while the broker is down are
/// re-derivable from ticket status, so loss degrades latency, never
/// correctness).
pub trait WorkQueue: Send + Sync {
    fn publish(&self, trigger: WorkTrigger) -> impl Future<Output = Result<(), QueueError>> + Send;

    /// Poll for the next trigger; `Ok(None)` when the queue is empty.
    fn receive(&self) -> impl Future<Output = Result<Option<WorkTrigger>, QueueError>> + Send;
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GatewayError {
    #[error("session {0} not found")]
    SessionNotFound(String),
    #[error("session {0} is closed")]
    SessionClosed(String),
    #[error("gateway failure: {0}")]
    Backend(String),
}

/// A request to open an agent session for a ticket (OpenCode server in a
/// later change; per-role model config is applied at session creation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRequest {
    pub ticket_id: TicketId,
    pub role: ActorRole,
    pub model: Option<String>,
    /// The directory agent sessions for this request run in (design D4): the
    /// ticket's stamped project, set by the callers. `None` = the gateway's
    /// default directory.
    pub directory: Option<String>,
}

/// The handle returned when a session is opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHandle {
    pub session_id: String,
    pub ticket_id: TicketId,
    pub role: ActorRole,
    pub model: Option<String>,
    pub opened_at: DateTime<Utc>,
}

/// Model identity and effort level recorded for a transcript entry.
///
/// `provider` and `id` name the OpenCode model; `variant` is the OpenCode
/// model variant selecting the effort level (for example `low`, `high`, or
/// `default`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TranscriptModel {
    pub provider: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
}

impl TranscriptModel {
    /// `provider/id` — the model reference without its effort suffix.
    pub fn model_ref(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }

    /// Effective effort level: OpenCode's variant, or `default` when absent.
    pub fn effort(&self) -> &str {
        self.variant.as_deref().unwrap_or("default")
    }

    /// One-line model and effort description used by text renderings.
    pub fn describe(&self) -> String {
        format!("{} (effort {})", self.model_ref(), self.effort())
    }
}

/// One structured tool invocation stored on a transcript entry: the tool
/// name, bounded redacted arguments, status, exit status when known, bounded
/// redacted/truncated output with a truncation flag and a stable `output_ref`
/// identifying the source invocation, and any error text. All observability
/// fields are optional and serde-defaulted so pre-existing persisted rows
/// decode unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TranscriptToolCall {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub output_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Input tool arguments stored on a transcript tool call (characters).
pub const TOOL_INPUT_MAX_CHARS: usize = 4_000;
/// Tool output stored on a transcript tool call (characters).
pub const TOOL_OUTPUT_MAX_CHARS: usize = 8_000;
/// Tool error text stored on a transcript tool call (characters).
pub const TOOL_ERROR_MAX_CHARS: usize = 4_000;

/// One transcript entry, mirroring the OpenCode message stream.
///
/// Model metadata is optional and defaults for pre-existing persisted rows:
/// assistant entries carry the model they ran under, and `model-switched`
/// entries carry the new model plus the previous one. Structured tool calls
/// are optional as well; legacy rows without them render as before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptEntry {
    pub speaker: String,
    pub content: String,
    pub at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<TranscriptModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_model: Option<TranscriptModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<TranscriptToolCall>,
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '-'
}

fn is_word_start(chars: &[char], index: usize) -> bool {
    is_word_char(chars[index]) && (index == 0 || !is_word_char(chars[index - 1]))
}

fn find_char_subsequence(chars: &[char], needle: &str) -> Option<usize> {
    let needle: Vec<char> = needle.chars().collect();
    chars
        .windows(needle.len())
        .position(|window| window == needle)
}

fn redact_pem_line(line_chars: &[char], in_private_key: &mut bool) -> String {
    let upper: String = line_chars.iter().collect::<String>().to_ascii_uppercase();
    let upper_chars: Vec<char> = upper.chars().collect();
    let mut cursor = 0usize;
    let mut out = String::new();

    if *in_private_key {
        if let Some(end) = find_char_subsequence(&upper_chars, "-----END ") {
            let marker_end = find_char_subsequence(&upper_chars[end..], "PRIVATE KEY-----")
                .map(|relative| end + relative + "PRIVATE KEY-----".chars().count());
            if let Some(marker_end) = marker_end {
                out.push_str("[REDACTED PRIVATE KEY]");
                cursor = marker_end;
                *in_private_key = false;
            } else {
                out.push_str("[REDACTED PRIVATE KEY]");
                return out;
            }
        } else {
            out.push_str("[REDACTED PRIVATE KEY]");
            return out;
        }
    }

    loop {
        if cursor >= line_chars.len() {
            break;
        }
        let begin = find_char_subsequence(&upper_chars[cursor..], "-----BEGIN ")
            .map(|relative| cursor + relative);
        let end = find_char_subsequence(&upper_chars[cursor..], "-----END ")
            .map(|relative| cursor + relative);

        match (begin, end) {
            (Some(begin), Some(end)) if end < begin => {
                let marker_end = find_char_subsequence(&upper_chars[end..], "PRIVATE KEY-----")
                    .map(|relative| end + relative + "PRIVATE KEY-----".chars().count());
                if let Some(marker_end) = marker_end {
                    out.push_str("[REDACTED PRIVATE KEY]");
                    cursor = marker_end;
                    *in_private_key = false;
                    continue;
                }
                break;
            }
            (Some(begin), _) => {
                let prefix: String = line_chars[cursor..begin].iter().collect();
                out.push_str(&redact_sensitive_inner(&prefix, false));
                let marker_end = find_char_subsequence(&upper_chars[begin..], "PRIVATE KEY-----")
                    .map(|relative| begin + relative + "PRIVATE KEY-----".chars().count())
                    .unwrap_or(begin);
                let end_after_begin =
                    find_char_subsequence(&upper_chars[marker_end..], "-----END ")
                        .map(|relative| marker_end + relative);
                let end_marker_end = end_after_begin.and_then(|end| {
                    find_char_subsequence(&upper_chars[end..], "PRIVATE KEY-----")
                        .map(|relative| end + relative + "PRIVATE KEY-----".chars().count())
                });
                out.push_str("[REDACTED PRIVATE KEY]");
                if let Some(end_marker_end) = end_marker_end {
                    cursor = end_marker_end;
                    *in_private_key = false;
                    continue;
                }
                *in_private_key = true;
                cursor = line_chars.len();
            }
            (None, Some(end)) => {
                let marker_end = find_char_subsequence(&upper_chars[end..], "PRIVATE KEY-----")
                    .map(|relative| end + relative + "PRIVATE KEY-----".chars().count());
                if let Some(marker_end) = marker_end {
                    out.push_str("[REDACTED PRIVATE KEY]");
                    cursor = marker_end;
                    *in_private_key = false;
                    continue;
                }
                break;
            }
            _ => {
                let suffix: String = line_chars[cursor..].iter().collect();
                out.push_str(&redact_sensitive_inner(&suffix, false));
                cursor = line_chars.len();
            }
        }
    }

    out
}

fn is_sensitive_key(lower: &str) -> bool {
    const FRAGMENTS: [&str; 8] = [
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "access_key",
        "credential",
    ];
    lower == "auth"
        || lower == "key"
        || lower.ends_with("_key")
        || lower.ends_with("_auth")
        || FRAGMENTS.iter().any(|fragment| lower.contains(fragment))
}

fn is_sensitive_token(word: &str) -> bool {
    const PREFIXES: [&str; 8] = [
        "sk-",
        "ghp_",
        "gho_",
        "ghs_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "AKIA",
    ];
    PREFIXES.iter().any(|prefix| {
        word.starts_with(prefix) && word.len() >= prefix.len() + 8 // minimum token body
    })
}

/// Redacts secrets from tool arguments, output, or error text before it is
/// stored: authorization headers, bearer/basic tokens, URL userinfo,
/// credential-like key/value assignments, private key blocks, and common API
/// token prefixes. The surrounding diagnostic text is retained.
pub fn redact_sensitive(input: &str) -> String {
    redact_sensitive_inner(input, true)
}

fn redact_sensitive_inner(input: &str, scan_pem: bool) -> String {
    let chars: Vec<char> = input.chars().collect();
    let len = chars.len();
    let mut out = String::new();
    let mut i = 0usize;
    let mut in_private_key = false;

    while i < len {
        // Private-key PEM blocks: replace lines between BEGIN/END markers.
        if scan_pem && (i == 0 || chars[i - 1] == '\n') {
            let line_start = i;
            let mut line_end = line_start;
            while line_end < len && chars[line_end] != '\n' {
                line_end += 1;
            }
            if line_start < len {
                let line: String = chars[line_start..line_end].iter().collect();
                let upper = line.to_ascii_uppercase();
                if upper.contains("PRIVATE KEY-----") {
                    let line_chars: Vec<char> = chars[line_start..line_end].to_vec();
                    out.push_str(&redact_pem_line(&line_chars, &mut in_private_key));
                    if line_end < len && chars[line_end] == '\n' {
                        out.push('\n');
                    }
                    i = if line_end < len {
                        line_end + 1
                    } else {
                        line_end
                    };
                    continue;
                }
            }
            if in_private_key {
                out.push_str("[REDACTED PRIVATE KEY]");
                if line_end < len && chars[line_end] == '\n' {
                    out.push('\n');
                }
                i = if line_end < len {
                    line_end + 1
                } else {
                    line_end
                };
                continue;
            }
        }

        if is_word_start(&chars, i) {
            let start = i;
            let mut end = i;
            while end < len && is_word_char(chars[end]) {
                end += 1;
            }
            let word: String = chars[start..end].iter().collect();
            let lower = word.to_ascii_lowercase();

            // URL userinfo (`scheme://user:pass@host/...`).
            if end + 2 < len && chars[end] == ':' && chars[end + 1] == '/' && chars[end + 2] == '/'
            {
                let mut token_end = end;
                while token_end < len
                    && !chars[token_end].is_whitespace()
                    && !matches!(chars[token_end], '"' | '\'' | '<' | '>')
                {
                    token_end += 1;
                }
                let token: String = chars[start..token_end].iter().collect();
                let scheme_end = token.find("://").map(|idx| idx + 3).unwrap_or(0);
                let path_start = token[scheme_end..]
                    .find('/')
                    .map(|idx| scheme_end + idx)
                    .unwrap_or(token.len());
                if let Some(at) = token.find('@')
                    && at >= scheme_end
                    && at < path_start
                {
                    out.push_str(&token[..scheme_end]);
                    out.push_str("[REDACTED]@");
                    let at_char = token[..at].chars().count();
                    i = start + at_char + 1;
                    continue;
                }
                out.push_str(&token[..scheme_end]);
                let scheme_end_char = token[..scheme_end].chars().count();
                i = start + scheme_end_char;
                continue;
            }

            if lower == "bearer" || lower == "basic" {
                out.push_str(&word);
                let mut j = end;
                while j < len && (chars[j] == ' ' || chars[j] == '\t') {
                    out.push(chars[j]);
                    j += 1;
                }
                let value_start = j;
                while j < len
                    && !chars[j].is_whitespace()
                    && !matches!(chars[j], '"' | '\'' | ',' | ';')
                {
                    j += 1;
                }
                if j > value_start {
                    out.push_str("[REDACTED]");
                }
                i = j;
                continue;
            }

            if lower == "authorization" {
                let mut j = end;
                if j < len && (chars[j] == '"' || chars[j] == '\'') {
                    j += 1;
                }
                let mut saw_colon = false;
                while j < len && (chars[j] == ' ' || chars[j] == '\t') {
                    j += 1;
                }
                if j < len && chars[j] == ':' {
                    saw_colon = true;
                    j += 1;
                }
                if saw_colon {
                    out.push_str(&word);
                    out.push(':');
                    let mut k = j;
                    while k < len && chars[k] != '\n' && chars[k] != '\r' {
                        k += 1;
                    }
                    out.push_str(" [REDACTED]");
                    i = k;
                    continue;
                }
            }

            if is_sensitive_key(&lower) {
                let mut j = end;
                if j < len && (chars[j] == '"' || chars[j] == '\'') {
                    j += 1;
                }
                while j < len && (chars[j] == ' ' || chars[j] == '\t') {
                    j += 1;
                }
                if j < len && (chars[j] == '=' || chars[j] == ':') {
                    out.push_str(&word);
                    // Preserve any closing quote before the separator.
                    let sep_end = j;
                    out.extend(chars[end..sep_end].iter());
                    out.push(chars[sep_end]);
                    let mut k = sep_end + 1;
                    while k < len && (chars[k] == ' ' || chars[k] == '\t') {
                        out.push(chars[k]);
                        k += 1;
                    }
                    if k < len && (chars[k] == '"' || chars[k] == '\'') {
                        let quote = chars[k];
                        let value_start = k + 1;
                        let mut m = value_start;
                        while m < len && chars[m] != quote && chars[m] != '\n' {
                            m += 1;
                        }
                        out.push(quote);
                        out.push_str("[REDACTED]");
                        if m < len && chars[m] == quote {
                            out.push(quote);
                            m += 1;
                        }
                        i = m;
                    } else {
                        let value_start = k;
                        while k < len
                            && !chars[k].is_whitespace()
                            && !matches!(chars[k], ',' | ';' | '}' | ')' | ']' | '&' | '#')
                        {
                            k += 1;
                        }
                        if k > value_start {
                            out.push_str("[REDACTED]");
                        }
                        i = k;
                    }
                    continue;
                }
            }

            if is_sensitive_token(&word) {
                out.push_str("[REDACTED]");
                i = end;
                continue;
            }

            out.push_str(&word);
            i = end;
            continue;
        }

        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Redacts sensitive text and bounds it to `max_chars` characters by keeping
/// a head and tail excerpt with an explicit omission marker. Returns the
/// bounded text and whether truncation occurred.
pub fn sanitize_tool_text(text: &str, max_chars: usize) -> (String, bool) {
    let redacted = redact_sensitive(text);
    let total = redacted.chars().count();
    if total <= max_chars {
        return (redacted, false);
    }
    let marker_budget = 64usize.min(max_chars.saturating_sub(1));
    let keep_budget = max_chars.saturating_sub(marker_budget);
    let head_budget = keep_budget.saturating_mul(2) / 3;
    let tail_budget = keep_budget.saturating_sub(head_budget);
    let omitted = total.saturating_sub(head_budget + tail_budget);
    let head: String = redacted.chars().take(head_budget).collect();
    let tail: String = redacted
        .chars()
        .rev()
        .take(tail_budget)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let mut bounded = String::with_capacity(max_chars);
    bounded.push_str(&head);
    bounded.push_str(&format!("\n[... {omitted} characters omitted ...]\n"));
    bounded.push_str(&tail);
    (bounded, true)
}

/// The speaker name of the entries the factory itself produces when it sends
/// a prompt: the transcript pane's `user` role. One spelling for every
/// producer ([`crate::memory`]'s gateway, the OpenCode gateway, the server's
/// snapshot path).
pub const USER_SPEAKER: &str = "user";

/// Session gateway port: drive agent sessions for tickets and read their
/// transcripts (the live transcript pane and failure evidence both come
/// through here).
pub trait SessionGateway: Send + Sync {
    fn open(
        &self,
        request: SessionRequest,
    ) -> impl Future<Output = Result<SessionHandle, GatewayError>> + Send;

    fn send_prompt(
        &self,
        session_id: &str,
        prompt: String,
    ) -> impl Future<Output = Result<(), GatewayError>> + Send;

    /// Run a selection turn with every tool denied. Unsupported gateways
    /// must fail rather than silently run the prompt with normal permissions.
    fn send_prompt_without_tools(
        &self,
        _session_id: &str,
        _prompt: String,
    ) -> impl Future<Output = Result<(), GatewayError>> + Send {
        async {
            Err(GatewayError::Backend(
                "tool-free prompts are not supported by this gateway".to_string(),
            ))
        }
    }

    /// Switch the agent driving the session. Unsupported gateways must fail
    /// rather than silently ignore the switch.
    fn switch_agent(
        &self,
        _session_id: &str,
        _agent: &str,
    ) -> impl Future<Output = Result<(), GatewayError>> + Send {
        async {
            Err(GatewayError::Backend(
                "agent switching is not supported by this gateway".to_string(),
            ))
        }
    }

    /// Switch the model used by the session's next model call. Unsupported
    /// gateways must fail rather than silently ignore the switch.
    fn switch_model(
        &self,
        _session_id: &str,
        _model: &str,
    ) -> impl Future<Output = Result<(), GatewayError>> + Send {
        async {
            Err(GatewayError::Backend(
                "model switching is not supported by this gateway".to_string(),
            ))
        }
    }

    fn transcript(
        &self,
        session_id: &str,
    ) -> impl Future<Output = Result<Vec<TranscriptEntry>, GatewayError>> + Send;

    fn close(&self, session_id: &str) -> impl Future<Output = Result<(), GatewayError>> + Send;
}

/// A persisted escalation occurrence (design D8 `escalations`): the case,
/// the reason, the evidence links, and when it was raised. The ticket's
/// *current* escalation lives on the ticket (`blocked`); this is the
/// append-only history, including resumed occurrences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EscalationRecord {
    pub ticket_id: TicketId,
    pub case: EscalationCase,
    pub reason: String,
    pub evidence: Vec<String>,
    pub at: DateTime<Utc>,
}

/// One role/model step in a ticket-scoped session's history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRoleStep {
    pub role: ActorRole,
    pub model: Option<String>,
    pub switched_at: DateTime<Utc>,
}

/// A persisted session record: the session handle plus its persisted closure
/// state (`state` and `closed_at` in the `sessions` table). The handle alone
/// carries no state, so listing records is how a restart recovers whether a
/// session was already closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSession {
    pub handle: SessionHandle,
    pub closed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<DateTime<Utc>>,
    /// Snapshot is durable and remote-close completion is in progress.
    #[serde(default)]
    pub closing: bool,
    /// Snapshot/remote-close phase.  `remote_closed` permits retry to write
    /// closure state without deleting again.
    #[serde(default)]
    pub closing_phase: Option<String>,
    /// When the latest role step started on this session (design D4). `None`
    /// for legacy rows, whose in-flight check falls back to `opened_at`.
    #[serde(default)]
    pub last_step_at: Option<DateTime<Utc>>,
    /// Project directory the session was opened in (ticket-scoped reuse).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
    /// Role currently driving the session after any agent switches. `None`
    /// for legacy records, where the opening role applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_role: Option<ActorRole>,
    /// Chronological role/model steps on this session (initial + switches).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_history: Vec<SessionRoleStep>,
}

impl StoredSession {
    /// The role currently driving the session (the latest switched role, else
    /// the opening role).
    pub fn current_role(&self) -> ActorRole {
        self.current_role.unwrap_or(self.handle.role)
    }
}

/// Session persistence port (design D8 `sessions`): which agent session was
/// opened for which ticket and role, with its model and state. The
/// [`SessionGateway`] opens and drives sessions; this port records them so
/// the drill-down can list a ticket's sessions and failure evidence can link
/// back to transcripts.
pub trait SessionStore: Send + Sync {
    fn record_opened(
        &self,
        handle: &SessionHandle,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// Record an opened session together with the project directory it runs
    /// in. The default delegates to [`Self::record_opened`] for simple test
    /// stores.
    fn record_opened_in(
        &self,
        handle: &SessionHandle,
        _directory: Option<&str>,
    ) -> impl Future<Output = Result<(), StorageError>> + Send {
        async move { self.record_opened(handle).await }
    }

    /// Update the current role/model of a ticket-scoped session and append
    /// the switch to its role history.
    fn record_switch(
        &self,
        _session_id: &str,
        _role: ActorRole,
        _model: Option<&str>,
    ) -> impl Future<Output = Result<(), StorageError>> + Send {
        async { Ok(()) }
    }

    /// Mark a session closed. Errors when the session was never recorded.
    fn record_closed(
        &self,
        session_id: &str,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// Persist the pre-delete phase marker.  The marker must be committed
    /// before a remote session is deleted.
    fn mark_closing(
        &self,
        session_id: &str,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    fn mark_remote_closed(
        &self,
        session_id: &str,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// Record the start of a role step on an open session (design D4). The
    /// Postgres and in-memory stores persist the timestamp; the default is a
    /// no-op so simple test doubles keep compiling.
    fn mark_step_started(
        &self,
        session_id: &str,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<(), StorageError>> + Send {
        let _ = (session_id, at);
        async { Ok(()) }
    }

    /// The latest open, not-closing session for a ticket regardless of role
    /// (ticket-scoped session reuse), or `None` when no reusable session
    /// exists. The default scans [`Self::list_session_records_for_ticket`].
    fn latest_open_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> impl Future<Output = Result<Option<StoredSession>, StorageError>> + Send {
        async move {
            let records = self.list_session_records_for_ticket(ticket_id).await?;
            Ok(records
                .into_iter()
                .filter(|record| !record.closed && !record.closing)
                .max_by(|left, right| {
                    (left.handle.opened_at, left.handle.session_id.as_str())
                        .cmp(&(right.handle.opened_at, right.handle.session_id.as_str()))
                }))
        }
    }

    /// The latest open, not-closing session for `(ticket_id, role)` (design
    /// D4), or `None` when no reusable session exists. The default scans
    /// [`Self::list_session_records_for_ticket`] so test stores inherit the
    /// same reuse semantics; stores that can query directly override it.
    fn latest_open_for_ticket_role(
        &self,
        ticket_id: TicketId,
        role: ActorRole,
    ) -> impl Future<Output = Result<Option<StoredSession>, StorageError>> + Send {
        async move {
            let records = self.list_session_records_for_ticket(ticket_id).await?;
            Ok(records
                .into_iter()
                .filter(|record| !record.closed && !record.closing && record.handle.role == role)
                .max_by(|left, right| {
                    (left.handle.opened_at, left.handle.session_id.as_str())
                        .cmp(&(right.handle.opened_at, right.handle.session_id.as_str()))
                }))
        }
    }

    /// The sessions recorded for a ticket, oldest first (open and closed).
    fn list_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> impl Future<Output = Result<Vec<SessionHandle>, StorageError>> + Send;

    /// The sessions recorded for a ticket with their persisted closure state,
    /// oldest first. The default adapts [`SessionStore::list_for_ticket`]
    /// (all open, no `closed_at`) so existing test stores keep compiling;
    /// the Postgres and in-memory stores override it with real persisted
    /// state.
    fn list_session_records_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> impl Future<Output = Result<Vec<StoredSession>, StorageError>> + Send {
        async move {
            Ok(self
                .list_for_ticket(ticket_id)
                .await?
                .into_iter()
                .map(|handle| StoredSession {
                    handle,
                    closed: false,
                    closed_at: None,
                    closing: false,
                    closing_phase: None,
                    last_step_at: None,
                    directory: None,
                    current_role: None,
                    role_history: Vec::new(),
                })
                .collect())
        }
    }
}

/// Transcript persistence port (design D8 `transcripts`): the ordered
/// transcript of an agent session, mirrored from the OpenCode event stream
/// so it survives the session (the live transcript pane reads this; the
/// [`SessionGateway::transcript`] read is for the live session).
pub trait TranscriptStore: Send + Sync {
    /// Append one entry; the store assigns the next per-session ordinal.
    fn append(
        &self,
        session_id: &str,
        entry: &TranscriptEntry,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// Replace the transcript only if it still matches the previously read entries.
    fn replace(
        &self,
        session_id: &str,
        expected: &[TranscriptEntry],
        entries: &[TranscriptEntry],
    ) -> impl Future<Output = Result<bool, StorageError>> + Send;

    /// The full transcript in ordinal order.
    fn read(
        &self,
        session_id: &str,
    ) -> impl Future<Output = Result<Vec<TranscriptEntry>, StorageError>> + Send;
}

/// Escalation persistence port (design D8 `escalations`): the append-only
/// history of escalations raised per ticket.
pub trait EscalationStore: Send + Sync {
    fn record(
        &self,
        ticket_id: TicketId,
        escalation: &Escalation,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    fn list_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> impl Future<Output = Result<Vec<EscalationRecord>, StorageError>> + Send;
}

/// Factory-state persistence port (design D6): the single active project
/// binding, persisted in the one-row `factory_state` table so a restart
/// rebinds to the project the operator left active (the boot-time pin and
/// the config file still take precedence over it — design D2's resolution
/// order). `None` = no project is bound (the unbound state).
pub trait FactoryStateStore: Send + Sync {
    /// The active project binding's absolute path, if any.
    fn get_active(&self) -> impl Future<Output = Result<Option<String>, StorageError>> + Send;

    /// Replace the active project binding; `None` clears it (unused for now,
    /// but keeps the port honest).
    fn set_active(
        &self,
        path: Option<&str>,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// Whether Unicorn automatically approves linked proposals (design D1).
    /// Defaulted off so existing stores and test doubles keep compiling.
    fn get_auto_approve_proposals(
        &self,
    ) -> impl Future<Output = Result<bool, StorageError>> + Send {
        async { Ok(false) }
    }

    /// Persist the proposal auto-approval setting. Defaulted no-op so existing
    /// stores and test doubles keep compiling.
    fn set_auto_approve_proposals(
        &self,
        _enabled: bool,
    ) -> impl Future<Output = Result<(), StorageError>> + Send {
        async { Ok(()) }
    }

    /// Whether the operator opted out of the host terminal in the persisted
    /// UI settings. Defaulted off (terminal enabled by default) so existing
    /// stores and test doubles keep compiling.
    fn get_terminal_opt_out(&self) -> impl Future<Output = Result<bool, StorageError>> + Send {
        async { Ok(false) }
    }

    /// Persist the host-terminal UI opt-out. Defaulted no-op so existing
    /// stores and test doubles keep compiling.
    fn set_terminal_opt_out(
        &self,
        _opt_out: bool,
    ) -> impl Future<Output = Result<(), StorageError>> + Send {
        async { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_trigger_for_status_resolves_the_governing_role() {
        let ticket_id = Ticket::new("trigger roles").id;
        for status in Status::ALL {
            let trigger = WorkTrigger::for_status(ticket_id, status);
            assert_eq!(trigger.status, status);
            assert_eq!(trigger.role, status.default_role(), "{status}");
        }
        assert_eq!(
            WorkTrigger::for_status(ticket_id, Status::UxResearcher).role,
            Some(ActorRole::UxResearcher)
        );
        assert_eq!(
            WorkTrigger::for_status(ticket_id, Status::SecurityEngineer).role,
            Some(ActorRole::SecurityEngineer)
        );
        assert_eq!(
            WorkTrigger::for_status(ticket_id, Status::PrivacyComplianceEngineer).role,
            Some(ActorRole::PrivacyComplianceEngineer)
        );
        assert_eq!(WorkTrigger::for_status(ticket_id, Status::Done).role, None);
        assert_eq!(
            WorkTrigger::for_status(ticket_id, Status::Blocked).role,
            None
        );
    }

    #[test]
    fn transcript_entry_without_tools_decodes_legacy_payloads() {
        let legacy = r#"{
            "speaker": "assistant",
            "content": "hello",
            "at": "2026-01-01T00:00:00Z"
        }"#;
        let entry: TranscriptEntry = serde_json::from_str(legacy).expect("legacy entry");
        assert_eq!(entry.content, "hello");
        assert!(entry.tools.is_empty());
        let encoded = serde_json::to_string(&entry).unwrap();
        assert!(!encoded.contains("\"tools\""), "empty tools stay omitted");
    }

    #[test]
    fn redact_sensitive_removes_tokens_and_credentials() {
        let input = "Authorization: Bearer abc123\n\
                     export MY_API_KEY=supersecretvalue\n\
                     token=\"quoted-secret-value\"\n\
                     curl https://user:pa55@example.com/path\n\
                     key ghp_abcdefghijklmnopqrstuvwxyz123456\n\
                     -----BEGIN RSA PRIVATE KEY-----\nMIIsecret\n-----END RSA PRIVATE KEY-----";
        let redacted = redact_sensitive(input);
        assert!(redacted.contains("Authorization: [REDACTED]"), "{redacted}");
        assert!(redacted.contains("MY_API_KEY=[REDACTED]"), "{redacted}");
        assert!(redacted.contains("token=\"[REDACTED]\""), "{redacted}");
        assert!(
            redacted.contains("https://[REDACTED]@example.com/path"),
            "{redacted}"
        );
        assert!(
            redacted.contains("ghp_[REDACTED]") || redacted.contains("[REDACTED]"),
            "{redacted}"
        );
        assert!(redacted.contains("[REDACTED PRIVATE KEY]"), "{redacted}");
        for secret in [
            "abc123",
            "supersecretvalue",
            "quoted-secret-value",
            "pa55",
            "ghp_abcdefghijklmnopqrstuvwxyz123456",
            "MIIsecret",
        ] {
            assert!(!redacted.contains(secret), "`{secret}` leaked: {redacted}");
        }
    }

    #[test]
    fn redact_sensitive_leaves_ordinary_text_alone() {
        let input = "cargo test --workspace && echo done\nstatus: success\ntoken count: 12";
        let redacted = redact_sensitive(input);
        assert_eq!(redacted, input);
    }

    #[test]
    fn redact_sensitive_handles_embedded_and_escaped_pem() {
        let escaped = r#"{"key":"-----BEGIN RSA PRIVATE KEY-----\\nMIIsecret\\n-----END RSA PRIVATE KEY-----"}"#;
        let redacted = redact_sensitive(escaped);
        assert!(redacted.contains("[REDACTED PRIVATE KEY]"), "{redacted}");
        assert!(!redacted.contains("MIIsecret"), "{redacted}");

        let embedded = "api_key=prefix-secret prefix -----BEGIN EC PRIVATE KEY----- payload -----END EC PRIVATE KEY----- token=suffix-secret";
        let redacted = redact_sensitive(embedded);
        assert!(
            redacted.contains("api_key=[REDACTED]") && redacted.contains("token=[REDACTED]"),
            "{redacted}"
        );
        assert!(!redacted.contains("payload"), "{redacted}");
        assert!(!redacted.contains("prefix-secret"), "{redacted}");
        assert!(!redacted.contains("suffix-secret"), "{redacted}");

        let multiline_end =
            "-----END RSA PRIVATE KEY----- Authorization: ****** api_key=another-secret";
        let redacted = redact_sensitive(multiline_end);
        assert!(redacted.contains("[REDACTED PRIVATE KEY]"), "{redacted}");
        assert!(!redacted.contains("another-secret"), "{redacted}");

        let multiline_begin = "prefix -----BEGIN EC PRIVATE KEY----- payload-token=should-not-leak";
        let redacted = redact_sensitive(multiline_begin);
        assert!(
            redacted.contains("prefix [REDACTED PRIVATE KEY]"),
            "{redacted}"
        );
        assert!(!redacted.contains("payload-token"), "{redacted}");
        assert!(!redacted.contains("should-not-leak"), "{redacted}");

        let two_blocks = "-----BEGIN RSA PRIVATE KEY----- first-secret -----END RSA PRIVATE KEY----- \
             -----BEGIN EC PRIVATE KEY----- second-secret -----END EC PRIVATE KEY-----";
        let redacted = redact_sensitive(two_blocks);
        assert_eq!(
            redacted.matches("[REDACTED PRIVATE KEY]").count(),
            2,
            "{redacted}"
        );
        assert!(!redacted.contains("first-secret"), "{redacted}");
        assert!(!redacted.contains("second-secret"), "{redacted}");

        let nested_multiline = "-----BEGIN RSA PRIVATE KEY-----\nnested-secret=payload\n-----BEGIN EC PRIVATE KEY-----\nfinal-secret=payload\n-----END EC PRIVATE KEY-----\napi_key=suffix-secret";
        let redacted = redact_sensitive(nested_multiline);
        assert!(!redacted.contains("nested-secret"), "{redacted}");
        assert!(!redacted.contains("final-secret"), "{redacted}");
        assert!(redacted.contains("api_key=[REDACTED]"), "{redacted}");
    }

    #[test]
    fn redact_sensitive_scans_url_paths_and_queries() {
        let input = "curl https://example.test/?api_key=secret-value&mode=fast and https://example.test/tokens/ghp_abcdefghijklmnopqrstuvwxyz123456";
        let redacted = redact_sensitive(input);
        assert!(!redacted.contains("secret-value"), "{redacted}");
        assert!(
            !redacted.contains("ghp_abcdefghijklmnopqrstuvwxyz123456"),
            "{redacted}"
        );
        assert!(redacted.contains("api_key=[REDACTED]"), "{redacted}");
        assert!(redacted.contains("[REDACTED]"), "{redacted}");
    }

    #[test]
    fn sanitize_tool_text_truncates_with_marker_and_flag() {
        let input = format!("{}\n{}", "a".repeat(500), "z".repeat(500));
        let (bounded, truncated) = sanitize_tool_text(&input, 200);
        assert!(truncated);
        assert!(
            bounded.chars().count() <= 220,
            "{}",
            bounded.chars().count()
        );
        assert!(bounded.contains("characters omitted"), "{bounded}");
        assert!(bounded.starts_with("aaa"));
        assert!(bounded.ends_with("zzz"));

        let (kept, truncated) = sanitize_tool_text("short", 200);
        assert_eq!(kept, "short");
        assert!(!truncated);
    }
}
