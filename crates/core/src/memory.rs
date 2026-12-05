//! In-memory implementations of the ports: enough to run the whole domain
//! stack in-process (tests, and the wiring seam for the web server until the
//! sqlx/NATS lanes land).
//!
//! Guards are held only inside synchronous bodies with no `.await` points,
//! so the generated futures stay `Send`.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use chrono::Utc;
use uuid::Uuid;

use crate::ports::{
    GatewayError, QueueError, SessionHandle, SessionRequest, StorageError, TranscriptEntry,
    WorkTrigger,
};
use crate::ticket::{Ticket, TicketId};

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
    async fn save(&self, ticket: &Ticket) -> Result<(), StorageError> {
        self.tickets
            .lock()
            .expect("ticket repository poisoned")
            .insert(ticket.id, ticket.clone());
        Ok(())
    }

    async fn get(&self, id: TicketId) -> Result<Option<Ticket>, StorageError> {
        Ok(self
            .tickets
            .lock()
            .expect("ticket repository poisoned")
            .get(&id)
            .cloned())
    }

    async fn list(&self) -> Result<Vec<Ticket>, StorageError> {
        let mut tickets: Vec<Ticket> = self
            .tickets
            .lock()
            .expect("ticket repository poisoned")
            .values()
            .cloned()
            .collect();
        tickets.sort_by_key(|ticket| ticket.id);
        Ok(tickets)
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
        self.queue.lock().expect("work queue poisoned").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl crate::ports::WorkQueue for InMemoryWorkQueue {
    async fn publish(&self, trigger: WorkTrigger) -> Result<(), QueueError> {
        self.queue
            .lock()
            .expect("work queue poisoned")
            .push_back(trigger);
        Ok(())
    }

    async fn receive(&self) -> Result<Option<WorkTrigger>, QueueError> {
        Ok(self.queue.lock().expect("work queue poisoned").pop_front())
    }
}

// --- SessionGateway ---------------------------------------------------------

struct SessionRecord {
    handle: SessionHandle,
    closed: bool,
    transcript: Vec<TranscriptEntry>,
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
        let mut handles: Vec<SessionHandle> = self
            .sessions
            .lock()
            .expect("session gateway poisoned")
            .values()
            .filter(|record| !record.closed)
            .map(|record| record.handle.clone())
            .collect();
        handles.sort_by_key(|handle| handle.opened_at);
        handles
    }
}

impl crate::ports::SessionGateway for InMemorySessionGateway {
    async fn open(&self, request: SessionRequest) -> Result<SessionHandle, GatewayError> {
        let handle = SessionHandle {
            session_id: Uuid::now_v7().to_string(),
            ticket_id: request.ticket_id,
            role: request.role,
            model: request.model,
            opened_at: Utc::now(),
        };
        self.sessions
            .lock()
            .expect("session gateway poisoned")
            .insert(
                handle.session_id.clone(),
                SessionRecord {
                    handle: handle.clone(),
                    closed: false,
                    transcript: Vec::new(),
                },
            );
        Ok(handle)
    }

    async fn send_prompt(&self, session_id: &str, prompt: String) -> Result<(), GatewayError> {
        let mut sessions = self.sessions.lock().expect("session gateway poisoned");
        let record = sessions
            .get_mut(session_id)
            .ok_or_else(|| GatewayError::SessionNotFound(session_id.to_string()))?;
        if record.closed {
            return Err(GatewayError::SessionClosed(session_id.to_string()));
        }
        record.transcript.push(TranscriptEntry {
            speaker: "user".to_string(),
            content: prompt,
            at: Utc::now(),
        });
        Ok(())
    }

    async fn transcript(&self, session_id: &str) -> Result<Vec<TranscriptEntry>, GatewayError> {
        let sessions = self.sessions.lock().expect("session gateway poisoned");
        let record = sessions
            .get(session_id)
            .ok_or_else(|| GatewayError::SessionNotFound(session_id.to_string()))?;
        Ok(record.transcript.clone())
    }

    async fn close(&self, session_id: &str) -> Result<(), GatewayError> {
        let mut sessions = self.sessions.lock().expect("session gateway poisoned");
        let record = sessions
            .get_mut(session_id)
            .ok_or_else(|| GatewayError::SessionNotFound(session_id.to_string()))?;
        record.closed = true;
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
    use crate::ports::{SessionGateway, TicketRepository, WorkQueue};
    use crate::status::Status;
    use crate::test_support::{PROPOSAL_TEXT, failing_suite, passing_results, passing_suite};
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
    async fn save_and_publish(stack: &Stack, ticket: &Ticket) {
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
            instructions: None,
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
                        Status::Proposed,
                        Actor::agent(ActorRole::Planner, &session.session_id),
                        &decider,
                    )
                    .expect("planner links the proposal");
                    save_and_publish(stack, &ticket).await;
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
                    save_and_publish(stack, &ticket).await;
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
                    save_and_publish(stack, &ticket).await;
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
                        Status::Verifying,
                        Actor::agent(ActorRole::Implementer, &session.session_id),
                        &decider,
                    )
                    .expect("ungated");
                    save_and_publish(stack, &ticket).await;
                }
                Status::Verifying => {
                    let session = stack
                        .gateway
                        .open(session_request(ticket_id, ActorRole::Verifier))
                        .await
                        .unwrap();
                    sessions.push(session.clone());
                    ticket.attach_test_results(passing_results(false));
                    ticket.record_agent_action(
                        Actor::agent(ActorRole::Verifier, &session.session_id),
                        "run test suites",
                        ActionOutcome::Succeeded,
                    );
                    advance(
                        &mut ticket,
                        Status::Done,
                        Actor::agent(ActorRole::Verifier, &session.session_id),
                        &decider,
                    )
                    .expect("definition of done is met");
                    save_and_publish(stack, &ticket).await;
                }
                Status::Done | Status::Blocked => {
                    panic!("no work trigger is published for {trigger:?}");
                }
            }
        }
        let ticket = stack.repo.get(ticket_id).await.unwrap().unwrap();
        (ticket, sessions)
    }

    #[tokio::test]
    async fn in_memory_stack_drives_a_ticket_from_idea_to_done() {
        let stack = Stack::new();
        let ticket = Ticket::new("Ship cookie login");
        let ticket_id = ticket.id;
        stack.repo.save(&ticket).await.unwrap();
        save_and_publish(&stack, &ticket).await; // idea trigger

        let (ticket, sessions) = drive_to_done(&stack, ticket_id).await;

        assert_eq!(ticket.status, Status::Done);
        assert!(stack.queue.is_empty(), "every trigger was consumed");

        // The board state survives the repository round trip.
        let reloaded = stack.repo.get(ticket_id).await.unwrap().unwrap();
        assert_eq!(reloaded, ticket);

        // Every agent invocation is auditable per ticket, in order.
        let roles: Vec<ActorRole> = ticket.agent_activity().map(|e| e.actor.role).collect();
        assert_eq!(
            roles,
            vec![
                ActorRole::Planner,
                ActorRole::Gatekeeper,
                ActorRole::Implementer,
                ActorRole::Implementer,
                ActorRole::Verifier,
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
        assert_eq!(sessions.len(), 5);
        assert_eq!(stack.gateway.active_sessions().len(), 5);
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
        stack.repo.save(&ticket).await.unwrap();

        // Verification runs failing suites: the DoD gate refuses ...
        ticket.attach_test_results(TestResults {
            unit: Some(passing_suite("12 passed")),
            integration: Some(failing_suite("2 failed", Some("run://42".to_string()))),
            e2e: None,
        });
        ticket.record_agent_action(
            Actor::agent(ActorRole::Verifier, "verifier-session"),
            "run test suites",
            ActionOutcome::Failed,
        );
        let error = advance(
            &mut ticket,
            Status::Done,
            Actor::agent(ActorRole::Verifier, "verifier-session"),
            &RuleBasedGateDecider,
        )
        .expect_err("definition of done is unmet");
        assert!(matches!(
            error,
            crate::machine::TransitionError::GateRefused { .. }
        ));
        stack.repo.save(&ticket).await.unwrap();

        // ... the failure is recorded, and the failing-tests escalation
        // moves the ticket to blocked.
        record_failure(
            &mut ticket,
            "definition of done refused: integration tests fail",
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
        stack.repo.save(&ticket).await.unwrap();
        assert!(ticket.is_blocked());
        assert_eq!(ticket.consecutive_failures, 1);

        // A human resolves the cause and resumes: prior status, counter reset.
        let reloaded = stack.repo.get(ticket_id).await.unwrap().unwrap();
        let mut ticket = reloaded;
        resume(&mut ticket, Actor::human("carol")).unwrap();
        assert_eq!(ticket.status, Status::Verifying);
        assert_eq!(ticket.consecutive_failures, 0);
        assert_eq!(ticket.failure_history.len(), 1);

        // Re-verification passes and the ticket completes.
        ticket.attach_test_results(passing_results(false));
        advance(
            &mut ticket,
            Status::Done,
            Actor::agent(ActorRole::Verifier, "verifier-session"),
            &RuleBasedGateDecider,
        )
        .expect("definition of done is met");
        stack.repo.save(&ticket).await.unwrap();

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
    async fn ticket_repository_round_trips_the_aggregate() {
        let repo = InMemoryTicketRepository::new();
        let mut ticket = crate::test_support::verifying_ticket();
        repo.save(&ticket).await.unwrap();
        ticket.attach_test_results(passing_results(false));
        repo.save(&ticket).await.unwrap();

        let loaded = repo.get(ticket.id).await.unwrap().unwrap();
        assert_eq!(loaded, ticket);
        assert_eq!(
            loaded
                .test_results
                .as_ref()
                .unwrap()
                .unit
                .as_ref()
                .unwrap()
                .passed,
            true
        );

        let listed = repo.list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, ticket.id);

        assert!(repo.get(Ticket::new("absent").id).await.unwrap().is_none());
    }
}
