//! In-memory implementations of the ports: enough to run the whole domain
//! stack in-process (tests, and the wiring seam for the web server until the
//! sqlx/NATS lanes land).
//!
//! Guards are held only inside synchronous bodies with no `.await` points,
//! so the generated futures stay `Send`.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};

use uuid::Uuid;

use crate::escalation::Escalation;
use crate::event::ActorRole;
use crate::ports::{
    EscalationRecord, GatewayError, QueueError, SessionHandle, SessionRequest, SessionRoleStep,
    StorageError, TranscriptEntry, USER_SPEAKER, WorkTrigger,
};
use crate::ticket::{Ticket, TicketId};

/// Locks a std mutex, recovering the guarded data after a poison (design D2):
/// poisoning only happens after another panic already unwound through the
/// lock, and the guarded state here is individually small — recovering beats
/// panicking the caller.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// --- TicketRepository -------------------------------------------------------

#[derive(Default)]
pub struct InMemoryTicketRepository {
    tickets: Mutex<HashMap<TicketId, Ticket>>,
}

impl InMemoryTicketRepository {
    pub fn new() -> Self {
        Self::default()
    }
}

impl crate::ports::TicketRepository for InMemoryTicketRepository {
    async fn save(&self, ticket: &mut Ticket) -> Result<(), StorageError> {
        // The caller's event list must be the gap-free, 1-based audit trail
        // (design D4), and the save must compare-and-swap on the writer's
        // version (design D2) — the mirror of the sqlx implementation.
        ticket.check_audit_trail()?;
        let next_version = ticket
            .version
            .checked_add(1)
            .ok_or_else(|| StorageError::Backend("ticket version overflow".to_string()))?;
        let mut tickets = lock(&self.tickets);
        if let Some(stored) = tickets.get(&ticket.id) {
            if stored.version != ticket.version {
                return Err(StorageError::Conflict(format!(
                    "ticket {} was saved by another writer (expected version {})",
                    ticket.id, ticket.version
                )));
            }
            if stored
                .events
                .last()
                .map(|event| event.sequence)
                .unwrap_or(0)
                > ticket
                    .events
                    .last()
                    .map(|event| event.sequence)
                    .unwrap_or(0)
            {
                return Err(StorageError::Conflict(format!(
                    "the stored events of ticket {} run ahead of the incoming list",
                    ticket.id
                )));
            }
        }
        // The write stores the bumped version (the sqlx implementation's
        // CAS does the same), so the writer's view matches the stored row
        // and consecutive saves from this aggregate keep comparing
        // correctly.
        ticket.version = next_version;
        tickets.insert(ticket.id, ticket.clone());
        drop(tickets);
        Ok(())
    }

    async fn get(&self, id: TicketId) -> Result<Option<Ticket>, StorageError> {
        Ok(lock(&self.tickets).get(&id).cloned())
    }

    async fn list(&self) -> Result<Vec<Ticket>, StorageError> {
        let mut tickets: Vec<Ticket> = lock(&self.tickets).values().cloned().collect();
        tickets.sort_by_key(|ticket| ticket.id);
        Ok(tickets)
    }

    async fn earliest_unfinished_ticket_in_project(
        &self,
        project: &str,
        include_unstamped: bool,
    ) -> Result<Option<Ticket>, StorageError> {
        let tickets = lock(&self.tickets);
        Ok(tickets
            .values()
            .filter(|ticket| {
                (ticket.project.as_deref() == Some(project)
                    || (include_unstamped && ticket.project.is_none()))
                    && ticket.status != crate::status::Status::Done
            })
            .min_by_key(|ticket| ticket.execution_order_key())
            .cloned())
    }

    async fn active_unfinished_ticket_ids_in_project(
        &self,
        project: &str,
        include_unstamped: bool,
        limit: usize,
    ) -> Result<Vec<TicketId>, StorageError> {
        let tickets = lock(&self.tickets);
        let mut active: Vec<&Ticket> = tickets
            .values()
            .filter(|ticket| {
                (ticket.project.as_deref() == Some(project)
                    || (include_unstamped && ticket.project.is_none()))
                    && !matches!(
                        ticket.status,
                        crate::status::Status::Done | crate::status::Status::Blocked
                    )
            })
            .collect();
        active.sort_by_key(|ticket| ticket.execution_order_key());
        active.truncate(limit);
        Ok(active.into_iter().map(|ticket| ticket.id).collect())
    }

    async fn blocked_proposal_approval_ticket_ids_in_project(
        &self,
        project: &str,
        include_unstamped: bool,
    ) -> Result<Vec<TicketId>, StorageError> {
        let tickets = lock(&self.tickets);
        Ok(tickets
            .values()
            .filter(|ticket| {
                (ticket.project.as_deref() == Some(project)
                    || (include_unstamped && ticket.project.is_none()))
                    && ticket.status == crate::status::Status::Blocked
                    && ticket.blocked.as_ref().is_some_and(|blocked| {
                        blocked.case == crate::escalation::EscalationCase::ProposalApproval
                    })
            })
            .map(|ticket| ticket.id)
            .collect())
    }
}

// --- WorkQueue --------------------------------------------------------------

#[derive(Default)]
pub struct InMemoryWorkQueue {
    queue: Mutex<VecDeque<WorkTrigger>>,
}

impl InMemoryWorkQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of triggers waiting, for tests and assertions.
    pub fn len(&self) -> usize {
        lock(&self.queue).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl crate::ports::WorkQueue for InMemoryWorkQueue {
    async fn publish(&self, trigger: WorkTrigger) -> Result<(), QueueError> {
        lock(&self.queue).push_back(trigger);
        Ok(())
    }

    async fn receive(&self) -> Result<Option<WorkTrigger>, QueueError> {
        Ok(lock(&self.queue).pop_front())
    }
}

// --- SessionGateway ---------------------------------------------------------

struct SessionRecord {
    handle: SessionHandle,
    closed: bool,
    transcript: Vec<TranscriptEntry>,
    /// The agent currently driving the session (updated by `switch_agent`).
    agent: String,
}

#[derive(Default)]
pub struct InMemorySessionGateway {
    sessions: Mutex<HashMap<String, SessionRecord>>,
}

impl InMemorySessionGateway {
    pub fn new() -> Self {
        Self::default()
    }

    /// Handles of the sessions still open, oldest first.
    pub fn active_sessions(&self) -> Vec<SessionHandle> {
        let mut handles: Vec<SessionHandle> = lock(&self.sessions)
            .values()
            .filter(|record| !record.closed)
            .map(|record| record.handle.clone())
            .collect();
        handles.sort_by_key(|handle| handle.opened_at);
        handles
    }

    /// The model a session is currently configured to use.
    pub fn active_model(&self, session_id: &str) -> Option<String> {
        lock(&self.sessions)
            .get(session_id)
            .and_then(|record| record.handle.model.clone())
    }

    /// The agent currently driving the session.
    pub fn active_agent(&self, session_id: &str) -> Option<String> {
        lock(&self.sessions)
            .get(session_id)
            .map(|record| record.agent.clone())
    }
}

impl crate::ports::SessionGateway for InMemorySessionGateway {
    async fn open(&self, request: SessionRequest) -> Result<SessionHandle, GatewayError> {
        let handle = SessionHandle {
            session_id: Uuid::now_v7().to_string(),
            ticket_id: request.ticket_id,
            role: request.role,
            model: request.model,
            opened_at: crate::time::now(),
        };
        lock(&self.sessions).insert(
            handle.session_id.clone(),
            SessionRecord {
                handle: handle.clone(),
                closed: false,
                transcript: Vec::new(),
                agent: request.role.to_string(),
            },
        );
        Ok(handle)
    }

    async fn send_prompt(&self, session_id: &str, prompt: String) -> Result<(), GatewayError> {
        let mut sessions = lock(&self.sessions);
        let record = sessions
            .get_mut(session_id)
            .ok_or_else(|| GatewayError::SessionNotFound(session_id.to_string()))?;
        if record.closed {
            return Err(GatewayError::SessionClosed(session_id.to_string()));
        }
        record.transcript.push(TranscriptEntry {
            speaker: USER_SPEAKER.to_string(),
            content: prompt,
            at: crate::time::now(),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        });
        Ok(())
    }

    async fn switch_agent(&self, session_id: &str, agent: &str) -> Result<(), GatewayError> {
        let mut sessions = lock(&self.sessions);
        let record = sessions
            .get_mut(session_id)
            .ok_or_else(|| GatewayError::SessionNotFound(session_id.to_string()))?;
        if record.closed {
            return Err(GatewayError::SessionClosed(session_id.to_string()));
        }
        let previous = record.agent.clone();
        record.agent = agent.to_string();
        record.transcript.push(TranscriptEntry {
            speaker: "agent-switched".to_string(),
            content: format!("Agent changed from {previous} to {agent}"),
            at: crate::time::now(),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        });
        Ok(())
    }

    async fn switch_model(&self, session_id: &str, model: &str) -> Result<(), GatewayError> {
        let mut sessions = lock(&self.sessions);
        let record = sessions
            .get_mut(session_id)
            .ok_or_else(|| GatewayError::SessionNotFound(session_id.to_string()))?;
        if record.closed {
            return Err(GatewayError::SessionClosed(session_id.to_string()));
        }
        let previous = record.handle.model.clone();
        record.handle.model = Some(model.to_string());
        let content = match previous {
            Some(previous) => format!("Model changed from {previous} to {model}"),
            None => format!("Model set to {model}"),
        };
        record.transcript.push(TranscriptEntry {
            speaker: "model-switched".to_string(),
            content,
            at: crate::time::now(),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        });
        Ok(())
    }

    async fn transcript(&self, session_id: &str) -> Result<Vec<TranscriptEntry>, GatewayError> {
        let sessions = lock(&self.sessions);
        let record = sessions
            .get(session_id)
            .ok_or_else(|| GatewayError::SessionNotFound(session_id.to_string()))?;
        Ok(record.transcript.clone())
    }

    async fn close(&self, session_id: &str) -> Result<(), GatewayError> {
        let mut sessions = lock(&self.sessions);
        let record = sessions
            .get_mut(session_id)
            .ok_or_else(|| GatewayError::SessionNotFound(session_id.to_string()))?;
        record.closed = true;
        Ok(())
    }
}

// --- SessionStore -----------------------------------------------------------

/// Keeps the recorded handles keyed by session id together with their
/// persisted closure state, mirroring the Postgres `sessions` table.
#[derive(Default)]
pub struct InMemorySessionStore {
    sessions: Mutex<HashMap<String, crate::ports::StoredSession>>,
}

impl InMemorySessionStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl crate::ports::SessionStore for InMemorySessionStore {
    async fn record_opened(&self, handle: &SessionHandle) -> Result<(), StorageError> {
        self.record_opened_in(handle, None).await
    }

    async fn record_opened_in(
        &self,
        handle: &SessionHandle,
        directory: Option<&str>,
    ) -> Result<(), StorageError> {
        let mut sessions = lock(&self.sessions);
        match sessions.get_mut(&handle.session_id) {
            // Idempotent for an identical binding (the API and the
            // transcript mirror both record runner sessions), refused for
            // another ticket or another opening role — one contract with the
            // Postgres store (design D7).
            Some(existing)
                if existing.handle.ticket_id == handle.ticket_id
                    && existing.handle.role == handle.role =>
            {
                if existing.directory.is_none()
                    && let Some(directory) = directory
                {
                    existing.directory = Some(directory.to_string());
                }
            }
            Some(existing) => {
                if existing.handle.ticket_id != handle.ticket_id {
                    return Err(StorageError::Backend(format!(
                        "session {} is already bound to ticket {}, not ticket {}",
                        handle.session_id, existing.handle.ticket_id, handle.ticket_id
                    )));
                }
                return Err(StorageError::Backend(format!(
                    "session {} is already bound to the {} role, not the {} role",
                    handle.session_id, existing.handle.role, handle.role
                )));
            }
            None => {
                sessions.insert(
                    handle.session_id.clone(),
                    crate::ports::StoredSession {
                        handle: handle.clone(),
                        closed: false,
                        closed_at: None,
                        closing: false,
                        closing_phase: None,
                        last_step_at: None,
                        directory: directory.map(str::to_string),
                        current_role: Some(handle.role),
                        role_history: vec![SessionRoleStep {
                            role: handle.role,
                            model: handle.model.clone(),
                            switched_at: handle.opened_at,
                        }],
                    },
                );
            }
        }
        Ok(())
    }

    async fn record_switch(
        &self,
        session_id: &str,
        role: ActorRole,
        model: Option<&str>,
    ) -> Result<(), StorageError> {
        let mut sessions = lock(&self.sessions);
        let record = sessions
            .get_mut(session_id)
            .ok_or_else(|| StorageError::Backend(format!("session {session_id} not found")))?;
        if record.closed || record.closing {
            return Err(StorageError::Backend(format!(
                "session {session_id} is closing or already closed"
            )));
        }
        let previous_role = record.current_role();
        let previous_model = record.handle.model.clone();
        if previous_role == role && previous_model.as_deref() == model {
            return Ok(());
        }
        record.current_role = Some(role);
        record.handle.model = model.map(str::to_string);
        record.role_history.push(SessionRoleStep {
            role,
            model: model.map(str::to_string),
            switched_at: crate::time::now(),
        });
        Ok(())
    }

    async fn mark_closing(&self, session_id: &str) -> Result<(), StorageError> {
        let mut sessions = lock(&self.sessions);
        let record = sessions
            .get_mut(session_id)
            .ok_or_else(|| StorageError::Backend(format!("session {session_id} not found")))?;
        if record.closed {
            return Ok(());
        }
        record.closing = true;
        record.closing_phase = Some("snapshot_saved".to_string());
        Ok(())
    }

    async fn mark_remote_closed(&self, session_id: &str) -> Result<(), StorageError> {
        let mut sessions = lock(&self.sessions);
        let record = sessions
            .get_mut(session_id)
            .ok_or_else(|| StorageError::Backend(format!("session {session_id} not found")))?;
        record.closing = true;
        record.closing_phase = Some("remote_closed".to_string());
        Ok(())
    }

    async fn record_closed(&self, session_id: &str) -> Result<(), StorageError> {
        let mut sessions = lock(&self.sessions);
        let record = sessions
            .get_mut(session_id)
            .ok_or_else(|| StorageError::Backend(format!("session {session_id} not found")))?;
        record.closed = true;
        record.closing = false;
        record.closing_phase = None;
        if record.closed_at.is_none() {
            record.closed_at = Some(crate::time::now());
        }
        Ok(())
    }

    async fn list_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> Result<Vec<SessionHandle>, StorageError> {
        let mut handles: Vec<SessionHandle> = lock(&self.sessions)
            .values()
            .filter(|record| record.handle.ticket_id == ticket_id)
            .map(|record| record.handle.clone())
            .collect();
        handles.sort_by_key(|handle| handle.opened_at);
        Ok(handles)
    }

    async fn mark_step_started(
        &self,
        session_id: &str,
        at: chrono::DateTime<chrono::Utc>,
    ) -> Result<(), StorageError> {
        let mut sessions = lock(&self.sessions);
        let record = sessions
            .get_mut(session_id)
            .ok_or_else(|| StorageError::Backend(format!("session {session_id} not found")))?;
        if record.closed || record.closing {
            return Err(StorageError::Backend(format!(
                "session {session_id} is closing or already closed"
            )));
        }
        record.last_step_at = Some(at);
        Ok(())
    }

    async fn latest_open_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> Result<Option<crate::ports::StoredSession>, StorageError> {
        Ok(lock(&self.sessions)
            .values()
            .filter(|record| {
                record.handle.ticket_id == ticket_id && !record.closed && !record.closing
            })
            .max_by(|left, right| {
                (left.handle.opened_at, left.handle.session_id.as_str())
                    .cmp(&(right.handle.opened_at, right.handle.session_id.as_str()))
            })
            .cloned())
    }

    async fn latest_open_for_ticket_role(
        &self,
        ticket_id: TicketId,
        role: crate::event::ActorRole,
    ) -> Result<Option<crate::ports::StoredSession>, StorageError> {
        Ok(lock(&self.sessions)
            .values()
            .filter(|record| {
                record.handle.ticket_id == ticket_id
                    && record.handle.role == role
                    && !record.closed
                    && !record.closing
            })
            .max_by(|left, right| {
                (left.handle.opened_at, left.handle.session_id.as_str())
                    .cmp(&(right.handle.opened_at, right.handle.session_id.as_str()))
            })
            .cloned())
    }

    async fn list_session_records_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> Result<Vec<crate::ports::StoredSession>, StorageError> {
        let mut records: Vec<crate::ports::StoredSession> = lock(&self.sessions)
            .values()
            .filter(|record| record.handle.ticket_id == ticket_id)
            .cloned()
            .map(|mut record| {
                if record.role_history.is_empty() {
                    record.role_history.push(SessionRoleStep {
                        role: record.current_role(),
                        model: record.handle.model.clone(),
                        switched_at: record.handle.opened_at,
                    });
                }
                record
            })
            .collect();
        records.sort_by(|left, right| {
            (left.handle.opened_at, left.handle.session_id.as_str())
                .cmp(&(right.handle.opened_at, right.handle.session_id.as_str()))
        });
        Ok(records)
    }
}

// --- TranscriptStore --------------------------------------------------------

/// Appends to a per-session log. Unlike the Postgres impl it does not
/// require a recorded session: there is no composition with the session
/// store in memory (the session-id foreign key enforces that in Postgres).
#[derive(Default)]
pub struct InMemoryTranscriptStore {
    transcripts: Mutex<HashMap<String, Vec<TranscriptEntry>>>,
}

impl InMemoryTranscriptStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl crate::ports::TranscriptStore for InMemoryTranscriptStore {
    async fn append(&self, session_id: &str, entry: &TranscriptEntry) -> Result<(), StorageError> {
        lock(&self.transcripts)
            .entry(session_id.to_string())
            .or_default()
            .push(entry.clone());
        Ok(())
    }

    async fn replace(
        &self,
        session_id: &str,
        expected: &[TranscriptEntry],
        entries: &[TranscriptEntry],
    ) -> Result<bool, StorageError> {
        let mut transcripts = self.transcripts.lock().expect("transcript store poisoned");
        if transcripts.get(session_id).map_or(&[][..], Vec::as_slice) != expected {
            return Ok(false);
        }
        transcripts.insert(session_id.to_string(), entries.to_vec());
        Ok(true)
    }

    async fn read(&self, session_id: &str) -> Result<Vec<TranscriptEntry>, StorageError> {
        Ok(lock(&self.transcripts)
            .get(session_id)
            .cloned()
            .unwrap_or_default())
    }
}

// --- EscalationStore --------------------------------------------------------

#[derive(Default)]
pub struct InMemoryEscalationStore {
    escalations: Mutex<Vec<EscalationRecord>>,
}

impl InMemoryEscalationStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl crate::ports::EscalationStore for InMemoryEscalationStore {
    async fn record(
        &self,
        ticket_id: TicketId,
        escalation: &Escalation,
    ) -> Result<(), StorageError> {
        lock(&self.escalations).push(EscalationRecord {
            ticket_id,
            case: escalation.case,
            reason: escalation.reason.clone(),
            evidence: escalation.evidence.clone(),
            at: crate::time::now(),
        });
        Ok(())
    }

    async fn list_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> Result<Vec<EscalationRecord>, StorageError> {
        let mut records: Vec<EscalationRecord> = lock(&self.escalations)
            .iter()
            .filter(|record| record.ticket_id == ticket_id)
            .cloned()
            .collect();
        records.sort_by_key(|record| record.at);
        Ok(records)
    }
}

// --- FactoryStateStore ------------------------------------------------------

/// The single active project binding (design D6), guarded like the other
/// in-memory stores.
#[derive(Default)]
pub struct InMemoryFactoryStateStore {
    active_project: Mutex<Option<String>>,
    auto_approve_proposals: Mutex<bool>,
    terminal_opt_out: Mutex<bool>,
}

impl InMemoryFactoryStateStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl crate::ports::FactoryStateStore for InMemoryFactoryStateStore {
    async fn get_active(&self) -> Result<Option<String>, StorageError> {
        Ok(lock(&self.active_project).clone())
    }

    async fn set_active(&self, path: Option<&str>) -> Result<(), StorageError> {
        *lock(&self.active_project) = path.map(|path| path.to_string());
        Ok(())
    }

    async fn get_auto_approve_proposals(&self) -> Result<bool, StorageError> {
        Ok(*lock(&self.auto_approve_proposals))
    }

    async fn set_auto_approve_proposals(&self, enabled: bool) -> Result<(), StorageError> {
        *lock(&self.auto_approve_proposals) = enabled;
        Ok(())
    }

    async fn get_terminal_opt_out(&self) -> Result<bool, StorageError> {
        Ok(*lock(&self.terminal_opt_out))
    }

    async fn set_terminal_opt_out(&self, opt_out: bool) -> Result<(), StorageError> {
        *lock(&self.terminal_opt_out) = opt_out;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::escalation::{EscalationCase, escalate, failing_tests, record_failure, resume};
    use crate::event::{ActionOutcome, Actor, ActorRole, EventKind};
    use crate::gate::RuleBasedGateDecider;
    use crate::machine::advance;
    use crate::ports::{
        EscalationStore, FactoryStateStore, SessionGateway, SessionStore, TicketRepository,
        TranscriptStore, WorkQueue,
    };
    use crate::status::Status;
    use crate::test_support::{
        CHANGE_ID, PROPOSAL_TEXT, failing_suite, passing_intent_proof, passing_results,
        passing_suite,
    };
    use crate::ticket::TestResults;

    struct Stack {
        repo: InMemoryTicketRepository,
        queue: InMemoryWorkQueue,
        gateway: InMemorySessionGateway,
    }

    impl Stack {
        fn new() -> Self {
            Self {
                repo: InMemoryTicketRepository::new(),
                queue: InMemoryWorkQueue::new(),
                gateway: InMemorySessionGateway::new(),
            }
        }
    }

    /// Persist the ticket and publish a work trigger for the status it now
    /// occupies (statuses without a configured role get no trigger).
    async fn save_and_publish(stack: &Stack, ticket: &mut Ticket) {
        stack.repo.save(ticket).await.unwrap();
        if ticket.status.default_role().is_some() {
            stack
                .queue
                .publish(WorkTrigger::for_status(ticket.id, ticket.status))
                .await
                .unwrap();
        }
    }

    fn session_request(ticket_id: TicketId, role: ActorRole) -> SessionRequest {
        SessionRequest {
            ticket_id,
            role,
            model: Some("test-model".to_string()),
            directory: None,
        }
    }

    /// A miniature orchestrator: consume triggers until the queue drains,
    /// invoking the configured role per status and advancing through the
    /// gates. Returns the final ticket and the sessions it opened.
    async fn drive_to_done(stack: &Stack, ticket_id: TicketId) -> (Ticket, Vec<SessionHandle>) {
        let decider = RuleBasedGateDecider;
        let mut sessions = Vec::new();
        loop {
            let Some(trigger) = stack.queue.receive().await.unwrap() else {
                break;
            };
            let mut ticket = stack.repo.get(trigger.ticket_id).await.unwrap().unwrap();
            if ticket.status != trigger.status {
                continue; // stale trigger
            }
            match ticket.status {
                Status::Idea => {
                    let session = stack
                        .gateway
                        .open(session_request(ticket_id, ActorRole::Planner))
                        .await
                        .unwrap();
                    sessions.push(session.clone());
                    stack
                        .gateway
                        .send_prompt(&session.session_id, "draft the proposal".to_string())
                        .await
                        .unwrap();
                    ticket.attach_openspec("add-login", PROPOSAL_TEXT, Vec::new());
                    ticket.record_agent_action(
                        Actor::agent(ActorRole::Planner, &session.session_id),
                        "draft proposal",
                        ActionOutcome::Succeeded,
                    );
                    advance(
                        &mut ticket,
                        Status::UxResearcher,
                        Actor::agent(ActorRole::Planner, &session.session_id),
                        &decider,
                    )
                    .expect("planner links the proposal");
                    save_and_publish(stack, &mut ticket).await;
                }
                Status::Proposed => {
                    let session = stack
                        .gateway
                        .open(session_request(ticket_id, ActorRole::Gatekeeper))
                        .await
                        .unwrap();
                    sessions.push(session.clone());
                    // The gatekeeper prepares the DoR inputs; a human approves.
                    ticket.record_atomicity(
                        true,
                        "one independently deliverable outcome",
                        Actor::agent(ActorRole::Gatekeeper, &session.session_id),
                    );
                    ticket.write_current_state_doc("current state: auth is ad hoc");
                    ticket.attach_verification_plan(
                        crate::test_support::passing_verification_plan(false),
                    );
                    ticket.attach_environment_preflight(crate::test_support::passing_preflight());
                    ticket.approve_proposal("alice");
                    ticket.record_agent_action(
                        Actor::agent(ActorRole::Gatekeeper, &session.session_id),
                        "prepare definition of ready",
                        ActionOutcome::Succeeded,
                    );
                    advance(
                        &mut ticket,
                        Status::Ready,
                        Actor::agent(ActorRole::Gatekeeper, &session.session_id),
                        &decider,
                    )
                    .expect("ungated");
                    save_and_publish(stack, &mut ticket).await;
                }
                Status::Ready => {
                    let session = stack
                        .gateway
                        .open(session_request(ticket_id, ActorRole::Implementer))
                        .await
                        .unwrap();
                    sessions.push(session.clone());
                    ticket.record_agent_action(
                        Actor::agent(ActorRole::Implementer, &session.session_id),
                        "start implementation",
                        ActionOutcome::Succeeded,
                    );
                    advance(
                        &mut ticket,
                        Status::Implementing,
                        Actor::agent(ActorRole::Implementer, &session.session_id),
                        &decider,
                    )
                    .expect("definition of ready is met");
                    save_and_publish(stack, &mut ticket).await;
                }
                Status::Implementing => {
                    let session = stack
                        .gateway
                        .open(session_request(ticket_id, ActorRole::Implementer))
                        .await
                        .unwrap();
                    sessions.push(session.clone());
                    stack
                        .gateway
                        .send_prompt(&session.session_id, "implement the change".to_string())
                        .await
                        .unwrap();
                    ticket.record_agent_action(
                        Actor::agent(ActorRole::Implementer, &session.session_id),
                        "implement the change",
                        ActionOutcome::Succeeded,
                    );
                    advance(
                        &mut ticket,
                        Status::FrontendEngineer,
                        Actor::agent(ActorRole::Implementer, &session.session_id),
                        &decider,
                    )
                    .expect("ungated");
                    save_and_publish(stack, &mut ticket).await;
                }
                Status::Verifying => {
                    let session = stack
                        .gateway
                        .open(session_request(ticket_id, ActorRole::Verifier))
                        .await
                        .unwrap();
                    sessions.push(session.clone());
                    ticket.attach_test_results(passing_results(false));
                    ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
                    ticket.record_agent_action(
                        Actor::agent(ActorRole::Verifier, &session.session_id),
                        "run test suites",
                        ActionOutcome::Succeeded,
                    );
                    advance(
                        &mut ticket,
                        Status::DevopsReleaseEngineer,
                        Actor::agent(ActorRole::Verifier, &session.session_id),
                        &decider,
                    )
                    .expect("verifying to devops release is ungated");
                    save_and_publish(stack, &mut ticket).await;
                }
                other => {
                    let role = other
                        .default_role()
                        .unwrap_or_else(|| panic!("no work trigger is published for {trigger:?}"));
                    let session = stack
                        .gateway
                        .open(session_request(ticket_id, role))
                        .await
                        .unwrap();
                    sessions.push(session.clone());
                    stack
                        .gateway
                        .send_prompt(
                            &session.session_id,
                            format!("perform the {} role work", other),
                        )
                        .await
                        .unwrap();
                    if other == Status::PrivacyComplianceEngineer {
                        ticket.record_lifecycle(crate::test_support::passing_lifecycle(CHANGE_ID));
                    }
                    ticket.record_agent_action(
                        Actor::agent(role, &session.session_id),
                        "perform role work",
                        ActionOutcome::Succeeded,
                    );
                    let next = other.next_status().expect("non-terminal successor");
                    advance(
                        &mut ticket,
                        next,
                        Actor::agent(role, &session.session_id),
                        &decider,
                    )
                    .expect("gate satisfied for the lifecycle successor");
                    save_and_publish(stack, &mut ticket).await;
                }
            }
        }
        let ticket = stack.repo.get(ticket_id).await.unwrap().unwrap();
        (ticket, sessions)
    }

    #[tokio::test]
    async fn in_memory_stack_drives_a_ticket_from_idea_to_done() {
        let stack = Stack::new();
        let mut ticket = Ticket::new("Ship cookie login");
        let ticket_id = ticket.id;
        stack.repo.save(&mut ticket).await.unwrap();
        save_and_publish(&stack, &mut ticket).await; // idea trigger

        let (ticket, sessions) = drive_to_done(&stack, ticket_id).await;

        assert_eq!(ticket.status, Status::Done);
        assert!(stack.queue.is_empty(), "every trigger was consumed");

        // The board state survives the repository round trip.
        let reloaded = stack.repo.get(ticket_id).await.unwrap().unwrap();
        assert_eq!(reloaded, ticket);

        // Every agent invocation is auditable per ticket, in lifecycle order.
        let roles: Vec<ActorRole> = ticket.agent_activity().map(|e| e.actor.role).collect();
        assert_eq!(
            roles,
            vec![
                ActorRole::Planner,
                ActorRole::UxResearcher,
                ActorRole::ProductDesigner,
                ActorRole::Gatekeeper,
                ActorRole::Implementer,
                ActorRole::Implementer,
                ActorRole::FrontendEngineer,
                ActorRole::DataEngineer,
                ActorRole::AiMlEngineer,
                ActorRole::PlatformEngineer,
                ActorRole::SecurityEngineer,
                ActorRole::TechnicalWriter,
                ActorRole::Verifier,
                ActorRole::DevopsReleaseEngineer,
                ActorRole::SiteReliabilityEngineer,
                ActorRole::SupportEngineer,
                ActorRole::PrivacyComplianceEngineer,
            ]
        );
        assert!(ticket.agent_activity().all(|e| matches!(
            e.kind,
            EventKind::AgentAction {
                outcome: ActionOutcome::Succeeded,
                ..
            }
        )));

        // Event sequences are gap-free and each maps to its subject.
        for (index, event) in ticket.events.iter().enumerate() {
            assert_eq!(event.sequence, (index + 1) as u64);
            assert!(event.subject().starts_with("factory.ticket."));
        }

        // Sessions were opened per role with transcripts retained.
        assert_eq!(sessions.len(), 17);
        assert_eq!(stack.gateway.active_sessions().len(), 17);
        let planner_prompt = stack
            .gateway
            .transcript(&sessions[0].session_id)
            .await
            .unwrap();
        assert_eq!(planner_prompt.len(), 1);
        assert_eq!(planner_prompt[0].content, "draft the proposal");
        assert_eq!(sessions[0].role, ActorRole::Planner);
        assert_eq!(sessions[0].model.as_deref(), Some("test-model"));
    }

    #[tokio::test]
    async fn in_memory_stack_escalates_failing_tests_then_resumes_and_completes() {
        let stack = Stack::new();
        let mut ticket = crate::test_support::verifying_ticket();
        let ticket_id = ticket.id;
        stack.repo.save(&mut ticket).await.unwrap();

        // Verification runs failing suites: the failure is recorded and the
        // failing-tests escalation moves the ticket to blocked.
        ticket.attach_test_results(TestResults {
            unit: Some(passing_suite("12 passed")),
            integration: Some(failing_suite("2 failed", Some("run://42".to_string()))),
            host_e2e: None,
            e2e: None,
            residual_risk: None,
        });
        ticket.record_agent_action(
            Actor::agent(ActorRole::Verifier, "verifier-session"),
            "run test suites",
            ActionOutcome::Failed,
        );
        record_failure(
            &mut ticket,
            "failing tests: integration tests fail",
            vec!["session:verifier-session".to_string()],
            Actor::agent(ActorRole::Verifier, "verifier-session"),
        )
        .unwrap();
        let escalation = failing_tests(&ticket).expect("failing suites detected");
        assert_eq!(escalation.case, EscalationCase::FailingTests);
        escalate(
            &mut ticket,
            escalation,
            Actor::agent(ActorRole::Verifier, "verifier-session"),
        )
        .unwrap();
        stack.repo.save(&mut ticket).await.unwrap();
        assert!(ticket.is_blocked());
        assert_eq!(ticket.consecutive_failures, 1);

        // A human resolves the cause and resumes: prior status, counter reset.
        let reloaded = stack.repo.get(ticket_id).await.unwrap().unwrap();
        let mut ticket = reloaded;
        resume(&mut ticket, Actor::human("carol")).unwrap();
        assert_eq!(ticket.status, Status::Verifying);
        assert_eq!(ticket.consecutive_failures, 0);
        assert_eq!(ticket.failure_history.len(), 1);

        // The ticket walks the late lifecycle statuses; the DoD gate at the
        // final transition still refuses the failing results.
        crate::test_support::walk_to(&mut ticket, Status::PrivacyComplianceEngineer);
        let error = advance(
            &mut ticket,
            Status::Done,
            Actor::agent(ActorRole::PrivacyComplianceEngineer, "privacy-session"),
            &RuleBasedGateDecider,
        )
        .expect_err("definition of done is unmet");
        assert!(matches!(
            error,
            crate::machine::TransitionError::GateRefused { .. }
        ));
        assert_eq!(ticket.status, Status::PrivacyComplianceEngineer);

        // Re-verification passes and the ticket completes.
        ticket.attach_test_results(passing_results(false));
        ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        ticket.record_lifecycle(crate::test_support::passing_lifecycle(CHANGE_ID));
        advance(
            &mut ticket,
            Status::Done,
            Actor::agent(ActorRole::PrivacyComplianceEngineer, "privacy-session"),
            &RuleBasedGateDecider,
        )
        .expect("definition of done is met");
        stack.repo.save(&mut ticket).await.unwrap();

        let final_ticket = stack.repo.get(ticket_id).await.unwrap().unwrap();
        assert_eq!(final_ticket.status, Status::Done);
        let cases: Vec<&str> = final_ticket
            .events
            .iter()
            .map(|event| event.kind.name())
            .collect();
        assert!(cases.contains(&"gate_failed"));
        assert!(cases.contains(&"escalated"));
        assert!(cases.contains(&"escalation_resolved"));
        assert!(cases.contains(&"failure_recorded"));
        assert!(cases.contains(&"gate_approved"));
    }

    #[tokio::test]
    async fn work_queue_delivers_triggers_in_order() {
        let queue = InMemoryWorkQueue::new();
        let first = Ticket::new("first");
        let second = Ticket::new("second");
        queue
            .publish(WorkTrigger::for_status(first.id, Status::Idea))
            .await
            .unwrap();
        queue
            .publish(WorkTrigger::for_status(second.id, Status::Idea))
            .await
            .unwrap();
        assert_eq!(queue.len(), 2);

        let got = queue.receive().await.unwrap().expect("first trigger");
        assert_eq!(got.ticket_id, first.id);
        assert_eq!(got.role, Some(ActorRole::Planner));
        let got = queue.receive().await.unwrap().expect("second trigger");
        assert_eq!(got.ticket_id, second.id);
        assert!(queue.receive().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn session_gateway_tracks_sessions_transcripts_and_errors() {
        let gateway = InMemorySessionGateway::new();
        let ticket = Ticket::new("sessionful");
        let handle = gateway
            .open(session_request(ticket.id, ActorRole::Implementer))
            .await
            .unwrap();
        gateway
            .send_prompt(&handle.session_id, "hello agent".to_string())
            .await
            .unwrap();
        let transcript = gateway.transcript(&handle.session_id).await.unwrap();
        assert_eq!(transcript.len(), 1);
        assert_eq!(transcript[0].speaker, "user");
        assert_eq!(transcript[0].content, "hello agent");

        gateway.close(&handle.session_id).await.unwrap();
        assert!(gateway.active_sessions().is_empty());
        assert!(matches!(
            gateway
                .send_prompt(&handle.session_id, "again".to_string())
                .await,
            Err(GatewayError::SessionClosed(_))
        ));
        assert!(matches!(
            gateway.transcript("missing").await,
            Err(GatewayError::SessionNotFound(_))
        ));
    }

    #[tokio::test]
    async fn session_gateway_switches_and_tracks_the_active_model() {
        let gateway = InMemorySessionGateway::new();
        let ticket = Ticket::new("switchful");
        let handle = gateway
            .open(session_request(ticket.id, ActorRole::Implementer))
            .await
            .unwrap();
        assert_eq!(
            gateway.active_model(&handle.session_id).as_deref(),
            Some("test-model")
        );

        gateway
            .switch_model(&handle.session_id, "selection/model#low")
            .await
            .unwrap();
        assert_eq!(
            gateway.active_model(&handle.session_id).as_deref(),
            Some("selection/model#low")
        );
        assert!(matches!(
            gateway.switch_model("missing", "p/m").await,
            Err(GatewayError::SessionNotFound(_))
        ));

        gateway.close(&handle.session_id).await.unwrap();
        assert!(matches!(
            gateway.switch_model(&handle.session_id, "p/m").await,
            Err(GatewayError::SessionClosed(_))
        ));
    }

    #[tokio::test]
    async fn ticket_repository_round_trips_the_aggregate() {
        let repo = InMemoryTicketRepository::new();
        let mut ticket = crate::test_support::verifying_ticket();
        repo.save(&mut ticket).await.unwrap();
        ticket.attach_test_results(passing_results(false));
        repo.save(&mut ticket).await.unwrap();

        let loaded = repo.get(ticket.id).await.unwrap().unwrap();
        assert_eq!(loaded, ticket);
        assert!(
            loaded
                .test_results
                .as_ref()
                .unwrap()
                .unit
                .as_ref()
                .unwrap()
                .passed
        );

        let listed = repo.list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, ticket.id);

        assert!(repo.get(Ticket::new("absent").id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn active_window_query_excludes_done_and_blocked_and_orders_work_order() {
        let repo = InMemoryTicketRepository::new();
        let mut legacy = Ticket::new("legacy");
        legacy.project = Some("/projects/a".to_string());
        legacy.created_at = crate::time::now();
        legacy.updated_at = legacy.created_at;

        let mut ranked_one = Ticket::new("ranked one");
        ranked_one.project = Some("/projects/a".to_string());
        ranked_one.work_order = Some(1);

        let mut ranked_two = Ticket::new("ranked two");
        ranked_two.project = Some("/projects/a".to_string());
        ranked_two.work_order = Some(2);

        let mut done = Ticket::new("done");
        done.project = Some("/projects/a".to_string());
        done.work_order = Some(0);
        done.status = Status::Done;

        let mut blocked = Ticket::new("blocked");
        blocked.project = Some("/projects/a".to_string());
        blocked.work_order = Some(0);
        blocked.status = Status::Blocked;

        let mut other = Ticket::new("other project");
        other.project = Some("/projects/b".to_string());
        other.work_order = Some(0);

        let mut unstamped = Ticket::new("unstamped");
        unstamped.created_at = legacy.created_at - chrono::Duration::seconds(1);
        unstamped.updated_at = unstamped.created_at;

        for ticket in [
            &mut legacy,
            &mut ranked_one,
            &mut ranked_two,
            &mut done,
            &mut blocked,
            &mut other,
            &mut unstamped,
        ] {
            repo.save(ticket).await.unwrap();
        }

        assert_eq!(
            repo.active_unfinished_ticket_ids_in_project("/projects/a", false, 2)
                .await
                .unwrap(),
            vec![legacy.id, ranked_one.id],
            "legacy NULL rank sorts first, Done/Blocked are excluded, limit truncates"
        );
        assert_eq!(
            repo.active_unfinished_ticket_ids_in_project("/projects/a", false, 10)
                .await
                .unwrap(),
            vec![legacy.id, ranked_one.id, ranked_two.id]
        );
        assert_eq!(
            repo.active_unfinished_ticket_ids_in_project("/projects/a", true, 1)
                .await
                .unwrap(),
            vec![unstamped.id],
            "include_unstamped includes legacy NULL-project rows"
        );
        assert_eq!(
            repo.active_unfinished_ticket_ids_in_project("/projects/b", false, 10)
                .await
                .unwrap(),
            vec![other.id],
            "the active window is project-scoped"
        );
        assert!(
            repo.active_unfinished_ticket_ids_in_project("/projects/a", false, 0)
                .await
                .unwrap()
                .is_empty(),
            "a zero limit selects no tickets"
        );
    }

    #[tokio::test]
    async fn save_bumps_the_version_so_consecutive_saves_keep_comparing() {
        let repo = InMemoryTicketRepository::new();
        let mut ticket = Ticket::new("versioned");
        assert_eq!(ticket.version, 0, "a fresh aggregate starts at version 0");
        repo.save(&mut ticket).await.unwrap();
        assert_eq!(ticket.version, 1, "the first save stores version 1");
        ticket.record_agent_action(
            Actor::agent(ActorRole::Implementer, "impl"),
            "implement change",
            ActionOutcome::Succeeded,
        );
        repo.save(&mut ticket).await.unwrap();
        assert_eq!(ticket.version, 2);
        let loaded = repo.get(ticket.id).await.unwrap().unwrap();
        assert_eq!(loaded.version, 2, "the stored version is the writer's");
    }

    #[tokio::test]
    async fn a_stale_writer_is_refused_with_a_conflict() {
        let repo = InMemoryTicketRepository::new();
        let mut ticket = Ticket::new("contended");
        repo.save(&mut ticket).await.unwrap();

        // A second writer loads the same aggregate...
        let mut stale = repo.get(ticket.id).await.unwrap().unwrap();
        let stale_loaded_events = stale.events.len();
        // ...while the first writer saves again (e.g. an agent step lands).
        ticket.record_agent_action(
            Actor::agent(ActorRole::Implementer, "impl"),
            "implement change",
            ActionOutcome::Succeeded,
        );
        repo.save(&mut ticket).await.unwrap();

        // The stale writer's save is refused, nothing was overwritten.
        stale.record_agent_action(
            Actor::agent(ActorRole::Human, "human"),
            "block ticket",
            ActionOutcome::Succeeded,
        );
        let error = repo.save(&mut stale).await.expect_err("refused");
        assert!(matches!(error, StorageError::Conflict(_)), "{error:?}");
        let loaded = repo.get(ticket.id).await.unwrap().unwrap();
        assert_eq!(loaded, ticket, "the concurrent save survived");

        // Re-applying on the fresh aggregate (design D2) succeeds: the new
        // events renumber at the fresh sequence numbers and stay gap-free.
        let mut fresh = repo.get(ticket.id).await.unwrap().unwrap();
        let stale_events = stale.events[stale_loaded_events..].to_vec();
        fresh.append_replayed(stale_events);
        repo.save(&mut fresh).await.unwrap();
        let loaded = repo.get(ticket.id).await.unwrap().unwrap();
        let sequences: Vec<u64> = loaded.events.iter().map(|event| event.sequence).collect();
        let expected: Vec<u64> = (1..=loaded.events.len() as u64).collect();
        assert_eq!(sequences, expected, "the audit trail stays gap-free");
    }

    #[tokio::test]
    async fn save_refuses_a_broken_audit_trail() {
        let repo = InMemoryTicketRepository::new();
        let mut ticket = Ticket::new("gappy");
        ticket.record_agent_action(
            Actor::agent(ActorRole::Implementer, "impl"),
            "implement change",
            ActionOutcome::Succeeded,
        );
        // A renumbering bug producing a duplicate sequence must be refused,
        // not silently dropped by the append filter.
        ticket.events[0].sequence = 5;
        let error = repo.save(&mut ticket).await.expect_err("refused");
        assert!(
            error.to_string().contains("gap-free"),
            "the refusal names the invariant: {error}"
        );
    }

    #[tokio::test]
    async fn recording_twice_is_idempotent_but_rebinding_is_refused() {
        let store = InMemorySessionStore::new();
        let ticket = Ticket::new("sessionful");
        let handle = SessionHandle {
            session_id: "s-twice".to_string(),
            ticket_id: ticket.id,
            role: ActorRole::Planner,
            model: None,
            opened_at: crate::time::now(),
        };
        store.record_opened(&handle).await.unwrap();
        // The API and the transcript mirror both record runner sessions —
        // the second identical record is a no-op, matching the Postgres
        // store's idempotency.
        store.record_opened(&handle).await.unwrap();

        // Binding the same session to another ticket is refused.
        let hijack = SessionHandle {
            ticket_id: Ticket::new("other").id,
            ..handle
        };
        let error = store.record_opened(&hijack).await.expect_err("refused");
        assert!(matches!(error, StorageError::Backend(_)), "{error:?}");
        assert_eq!(store.list_for_ticket(ticket.id).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn session_store_lists_a_tickets_sessions_oldest_first() {
        let store = InMemorySessionStore::new();
        let ticket = Ticket::new("sessionful");
        let open = |role: ActorRole, id: &str| SessionHandle {
            session_id: id.to_string(),
            ticket_id: ticket.id,
            role,
            model: Some("test-model".to_string()),
            opened_at: crate::time::now(),
        };
        store
            .record_opened(&open(ActorRole::Planner, "s-2"))
            .await
            .unwrap();
        store
            .record_opened(&open(ActorRole::Verifier, "s-1"))
            .await
            .unwrap();

        let handles = store.list_for_ticket(ticket.id).await.unwrap();
        assert_eq!(handles.len(), 2);
        assert_eq!(handles[0].session_id, "s-2"); // opened first, regardless of id
        assert_eq!(handles[1].role, ActorRole::Verifier);
        assert!(
            store
                .list_for_ticket(Ticket::new("other").id)
                .await
                .unwrap()
                .is_empty()
        );

        // Closing is only permitted for recorded sessions.
        assert!(store.record_closed("s-1").await.is_ok());
        assert!(matches!(
            store.record_closed("missing").await,
            Err(StorageError::Backend(_))
        ));
    }

    #[tokio::test]
    async fn session_store_records_persisted_closure_state() {
        let store = InMemorySessionStore::new();
        let ticket = Ticket::new("persisted state");
        let handle = SessionHandle {
            session_id: "s-closed".to_string(),
            ticket_id: ticket.id,
            role: ActorRole::Implementer,
            model: Some("litellm/deepseek-ai/DeepSeek-V4-Flash#high".to_string()),
            opened_at: crate::time::now(),
        };
        store.record_opened(&handle).await.unwrap();

        let open_records = store
            .list_session_records_for_ticket(ticket.id)
            .await
            .unwrap();
        assert_eq!(open_records.len(), 1);
        assert_eq!(open_records[0].handle, handle);
        assert!(!open_records[0].closed);
        assert!(open_records[0].closed_at.is_none());

        store.record_closed("s-closed").await.unwrap();
        let closed_records = store
            .list_session_records_for_ticket(ticket.id)
            .await
            .unwrap();
        assert_eq!(closed_records.len(), 1);
        assert!(closed_records[0].closed);
        let closed_at = closed_records[0].closed_at.expect("closed_at recorded");
        assert!(closed_records[0].handle == handle);
        assert!(
            store
                .list_session_records_for_ticket(Ticket::new("other").id)
                .await
                .unwrap()
                .is_empty()
        );

        // Repeated closure keeps the first closure timestamp.
        store.record_closed("s-closed").await.unwrap();
        let again = store
            .list_session_records_for_ticket(ticket.id)
            .await
            .unwrap();
        assert_eq!(again[0].closed_at, Some(closed_at));
    }

    #[tokio::test]
    async fn session_store_tracks_step_marker_and_latest_open_per_role() {
        let store = InMemorySessionStore::new();
        let ticket = Ticket::new("step marker");
        let now = crate::time::now();
        let older = SessionHandle {
            session_id: "planner-old".to_string(),
            ticket_id: ticket.id,
            role: ActorRole::Planner,
            model: Some("m".to_string()),
            opened_at: now - chrono::Duration::seconds(30),
        };
        let newer = SessionHandle {
            session_id: "planner-new".to_string(),
            ticket_id: ticket.id,
            role: ActorRole::Planner,
            model: Some("m".to_string()),
            opened_at: now - chrono::Duration::seconds(10),
        };
        let verifier = SessionHandle {
            session_id: "verifier".to_string(),
            ticket_id: ticket.id,
            role: ActorRole::Verifier,
            model: Some("m".to_string()),
            opened_at: now - chrono::Duration::seconds(5),
        };
        store.record_opened(&older).await.unwrap();
        store.record_opened(&newer).await.unwrap();
        store.record_opened(&verifier).await.unwrap();

        let records = store
            .list_session_records_for_ticket(ticket.id)
            .await
            .unwrap();
        assert!(records.iter().all(|record| record.last_step_at.is_none()));
        assert_eq!(
            store
                .latest_open_for_ticket_role(ticket.id, ActorRole::Planner)
                .await
                .unwrap()
                .expect("latest planner")
                .handle
                .session_id,
            "planner-new"
        );

        let claimed_at = now + chrono::Duration::seconds(1);
        store
            .mark_step_started("planner-new", claimed_at)
            .await
            .unwrap();
        let updated = store
            .list_session_records_for_ticket(ticket.id)
            .await
            .unwrap()
            .into_iter()
            .find(|record| record.handle.session_id == "planner-new")
            .unwrap();
        assert_eq!(updated.last_step_at, Some(claimed_at));

        // Closed and closing sessions are never selected for reuse and cannot
        // claim a step marker.
        store.record_closed("planner-new").await.unwrap();
        assert_eq!(
            store
                .latest_open_for_ticket_role(ticket.id, ActorRole::Planner)
                .await
                .unwrap()
                .expect("older planner remains open")
                .handle
                .session_id,
            "planner-old"
        );
        assert!(
            store
                .mark_step_started("planner-new", claimed_at)
                .await
                .is_err()
        );
        store.mark_closing("planner-old").await.unwrap();
        assert!(
            store
                .latest_open_for_ticket_role(ticket.id, ActorRole::Planner)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .mark_step_started("planner-old", claimed_at)
                .await
                .is_err()
        );
        assert_eq!(
            store
                .latest_open_for_ticket_role(ticket.id, ActorRole::Verifier)
                .await
                .unwrap()
                .expect("verifier open")
                .handle
                .session_id,
            "verifier"
        );
    }

    #[tokio::test]
    async fn session_store_tracks_ticket_scope_directory_and_switch_history() {
        let store = InMemorySessionStore::new();
        let ticket = Ticket::new("ticket scope");
        let opened_at = crate::time::now();
        let handle = SessionHandle {
            session_id: "shared".to_string(),
            ticket_id: ticket.id,
            role: ActorRole::Planner,
            model: Some("p/planner".to_string()),
            opened_at,
        };
        store
            .record_opened_in(&handle, Some("/projects/a"))
            .await
            .unwrap();
        // Re-recording the same opening binding fills a missing directory
        // without duplicating or refusing.
        let latest = store
            .latest_open_for_ticket(ticket.id)
            .await
            .unwrap()
            .expect("open shared session");
        assert_eq!(latest.handle.session_id, "shared");
        assert_eq!(latest.directory.as_deref(), Some("/projects/a"));
        assert_eq!(latest.current_role(), ActorRole::Planner);
        assert_eq!(latest.role_history.len(), 1);

        store
            .record_switch("shared", ActorRole::Implementer, Some("p/impl"))
            .await
            .unwrap();
        let switched = store
            .latest_open_for_ticket(ticket.id)
            .await
            .unwrap()
            .expect("shared session");
        assert_eq!(
            switched.handle.role,
            ActorRole::Planner,
            "opening role stays"
        );
        assert_eq!(switched.current_role(), ActorRole::Implementer);
        assert_eq!(switched.handle.model.as_deref(), Some("p/impl"));
        let roles: Vec<ActorRole> = switched.role_history.iter().map(|s| s.role).collect();
        assert_eq!(roles, vec![ActorRole::Planner, ActorRole::Implementer]);
        assert_eq!(switched.role_history[1].model.as_deref(), Some("p/impl"));

        // Identical repeated switches do not append duplicate history.
        store
            .record_switch("shared", ActorRole::Implementer, Some("p/impl"))
            .await
            .unwrap();
        let same = store
            .latest_open_for_ticket(ticket.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(same.role_history.len(), 2);

        // A verifier session is not selected ticket-wide when the only open
        // session is closing/closed; while open it would be selected.
        store.mark_closing("shared").await.unwrap();
        assert!(
            store
                .latest_open_for_ticket(ticket.id)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .record_switch("shared", ActorRole::Verifier, None)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn session_gateway_switches_agent_and_model() {
        let gateway = InMemorySessionGateway::new();
        let ticket = Ticket::new("agent switch");
        let handle = gateway
            .open(session_request(ticket.id, ActorRole::Planner))
            .await
            .unwrap();
        assert_eq!(
            gateway.active_agent(&handle.session_id).as_deref(),
            Some("planner")
        );
        gateway
            .switch_agent(&handle.session_id, "verifier")
            .await
            .unwrap();
        assert_eq!(
            gateway.active_agent(&handle.session_id).as_deref(),
            Some("verifier")
        );
        assert!(matches!(
            gateway.switch_agent("missing", "verifier").await,
            Err(GatewayError::SessionNotFound(_))
        ));
        let transcript = gateway.transcript(&handle.session_id).await.unwrap();
        assert_eq!(transcript.len(), 1);
        assert_eq!(transcript[0].speaker, "agent-switched");
        assert!(transcript[0].content.contains("planner"));
        assert!(transcript[0].content.contains("verifier"));
    }

    #[tokio::test]
    async fn transcript_store_appends_in_order() {
        let store = InMemoryTranscriptStore::new();
        let entry = |speaker: &str, content: &str| TranscriptEntry {
            speaker: speaker.to_string(),
            content: content.to_string(),
            at: crate::time::now(),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        };
        store.append("s-1", &entry("user", "first")).await.unwrap();
        store
            .append("s-1", &entry("assistant", "second"))
            .await
            .unwrap();
        store
            .append("s-2", &entry("user", "other session"))
            .await
            .unwrap();

        let transcript = store.read("s-1").await.unwrap();
        assert_eq!(transcript.len(), 2);
        assert_eq!(transcript[0].content, "first");
        assert_eq!(transcript[1].speaker, "assistant");
        assert!(store.read("absent").await.unwrap().is_empty());

        let snapshot = vec![entry("user", "prompt"), entry("assistant", "reply")];
        assert!(store.replace("s-1", &transcript, &snapshot).await.unwrap());
        assert!(!store.replace("s-1", &transcript, &[]).await.unwrap());
        assert_eq!(store.read("s-1").await.unwrap(), snapshot);
        assert_eq!(store.read("s-2").await.unwrap().len(), 1);
        assert!(store.replace("s-1", &snapshot, &[]).await.unwrap());
        assert!(store.read("s-1").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn escalation_store_records_and_lists_per_ticket() {
        let store = InMemoryEscalationStore::new();
        let first = Ticket::new("first");
        let second = Ticket::new("second");
        store
            .record(
                first.id,
                &Escalation::new(EscalationCase::FailingTests, "suites fail"),
            )
            .await
            .unwrap();
        store
            .record(
                second.id,
                &Escalation::new(EscalationCase::HighRiskPullRequest, "risky PR")
                    .with_evidence(vec!["pr:42".to_string()]),
            )
            .await
            .unwrap();
        store
            .record(
                first.id,
                &Escalation::new(EscalationCase::FailingTests, "again"),
            )
            .await
            .unwrap();

        let records = store.list_for_ticket(first.id).await.unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].case, EscalationCase::FailingTests);
        assert_eq!(records[1].reason, "again");
        assert!(matches!(records[0].case, EscalationCase::FailingTests));
        assert_eq!(store.list_for_ticket(second.id).await.unwrap().len(), 1);
        assert_eq!(
            store
                .list_for_ticket(Ticket::new("other").id)
                .await
                .unwrap()
                .len(),
            0
        );
    }

    /// The active project binding (design D6) round-trips, starts unbound,
    /// and clearing (`set_active(None)`) unbinds.
    #[tokio::test]
    async fn factory_state_store_round_trips_the_active_project() {
        let store = InMemoryFactoryStateStore::new();
        assert_eq!(store.get_active().await.unwrap(), None);

        store
            .set_active(Some("/projects/cookie-shop"))
            .await
            .unwrap();
        assert_eq!(
            store.get_active().await.unwrap().as_deref(),
            Some("/projects/cookie-shop")
        );

        store.set_active(None).await.unwrap();
        assert_eq!(store.get_active().await.unwrap(), None);
    }

    /// The proposal auto-approval setting defaults off and round-trips
    /// independently of the active project binding (design D1).
    #[tokio::test]
    async fn factory_state_store_round_trips_auto_approve_proposals() {
        let store = InMemoryFactoryStateStore::new();
        assert!(!store.get_auto_approve_proposals().await.unwrap());

        store
            .set_active(Some("/projects/cookie-shop"))
            .await
            .unwrap();
        store.set_auto_approve_proposals(true).await.unwrap();
        assert!(store.get_auto_approve_proposals().await.unwrap());
        assert_eq!(
            store.get_active().await.unwrap().as_deref(),
            Some("/projects/cookie-shop"),
            "changing the setting preserves the active project"
        );

        store.set_auto_approve_proposals(false).await.unwrap();
        assert!(!store.get_auto_approve_proposals().await.unwrap());
    }

    /// The host-terminal UI opt-out defaults off (terminal enabled by
    /// default) and round-trips independently of the active project binding.
    #[tokio::test]
    async fn factory_state_store_round_trips_terminal_opt_out() {
        let store = InMemoryFactoryStateStore::new();
        assert!(!store.get_terminal_opt_out().await.unwrap());

        store
            .set_active(Some("/projects/cookie-shop"))
            .await
            .unwrap();
        store.set_terminal_opt_out(true).await.unwrap();
        assert!(store.get_terminal_opt_out().await.unwrap());
        assert_eq!(
            store.get_active().await.unwrap().as_deref(),
            Some("/projects/cookie-shop"),
            "changing the setting preserves the active project"
        );

        store.set_terminal_opt_out(false).await.unwrap();
        assert!(!store.get_terminal_opt_out().await.unwrap());
    }
}
