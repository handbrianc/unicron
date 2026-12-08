//! Application state: the core ports plus the board's shared domain actions.
//!
//! The server is wired against the **in-memory** ports behind the trait
//! objects here (the real Postgres stack arrives with the persistence change);
//! swapping backends is a one-constructor change in
//! [`AppServices::in_memory`].

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use unicron_config::Config;
use unicron_core::memory::{
    InMemoryEscalationStore, InMemorySessionGateway, InMemorySessionStore,
    InMemoryTicketRepository, InMemoryTranscriptStore,
};
use unicron_core::{
    Actor, ActorRole, BlockInfo, Escalation, EscalationCase, GateKind, RuleBasedGateDecider,
    SessionHandle, SessionRequest, Status, Ticket, TicketId, TranscriptEntry, WorkTrigger, advance,
    escalate, resume,
};
use unicron_opencode_client::types::message::{
    AssistantContent, KnownContent, KnownMessage, SessionMessage, ToolState,
};
use unicron_opencode_client::{MessageListQuery, OpenCodeClient};

use crate::dto::{
    BlockedInfo, BoardData, BoardEvent, Doc, MutationError, SessionInfo, TicketDetail,
    TicketSummary, TranscriptData, TranscriptMessage,
};
use crate::events::EventFanout;
use crate::events::InMemoryFanout;

// --- object-safe ports -------------------------------------------------------
//
// Core's port traits use `impl Future` returns (RPITIT) and are therefore not
// dyn-compatible. The server needs trait objects (the wiring seam is one
// constructor), so these object-safe ports mirror the core ones, with blanket
// impls over any core port implementation: today the in-memory stack, in the
// persistence change the Postgres stack — without touching anything else.

/// Tickets (mirrors [`unicron_core::TicketRepository`]).
pub trait BoardTickets: Send + Sync {
    fn save<'a>(
        &'a self,
        ticket: &'a mut Ticket,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>>;
    fn get(
        &self,
        id: TicketId,
    ) -> BoxFuture<'_, Result<Option<Ticket>, unicron_core::StorageError>>;
    fn list(&self) -> BoxFuture<'_, Result<Vec<Ticket>, unicron_core::StorageError>>;
}

impl<R: unicron_core::TicketRepository> BoardTickets for R {
    fn save<'a>(
        &'a self,
        ticket: &'a mut Ticket,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>> {
        Box::pin(unicron_core::TicketRepository::save(self, ticket))
    }

    fn get(
        &self,
        id: TicketId,
    ) -> BoxFuture<'_, Result<Option<Ticket>, unicron_core::StorageError>> {
        Box::pin(unicron_core::TicketRepository::get(self, id))
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<Ticket>, unicron_core::StorageError>> {
        Box::pin(unicron_core::TicketRepository::list(self))
    }
}

/// Agent sessions (mirrors [`unicron_core::SessionGateway`]).
pub trait AgentSessions: Send + Sync {
    fn open(
        &self,
        request: SessionRequest,
    ) -> BoxFuture<'_, Result<SessionHandle, unicron_core::GatewayError>>;
    fn send_prompt<'a>(
        &'a self,
        session_id: &'a str,
        prompt: String,
    ) -> BoxFuture<'a, Result<(), unicron_core::GatewayError>>;
    fn close<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<(), unicron_core::GatewayError>>;
}

impl<G: unicron_core::SessionGateway> AgentSessions for G {
    fn open(
        &self,
        request: SessionRequest,
    ) -> BoxFuture<'_, Result<SessionHandle, unicron_core::GatewayError>> {
        Box::pin(unicron_core::SessionGateway::open(self, request))
    }

    fn send_prompt<'a>(
        &'a self,
        session_id: &'a str,
        prompt: String,
    ) -> BoxFuture<'a, Result<(), unicron_core::GatewayError>> {
        Box::pin(unicron_core::SessionGateway::send_prompt(
            self, session_id, prompt,
        ))
    }

    fn close<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<(), unicron_core::GatewayError>> {
        Box::pin(unicron_core::SessionGateway::close(self, session_id))
    }
}

/// Recorded sessions (mirrors [`unicron_core::SessionStore`]).
pub trait SessionRecords: Send + Sync {
    fn record_opened<'a>(
        &'a self,
        handle: &'a SessionHandle,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>>;
    fn record_closed<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>>;
    fn list_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> BoxFuture<'_, Result<Vec<SessionHandle>, unicron_core::StorageError>>;
}

impl<S: unicron_core::SessionStore> SessionRecords for S {
    fn record_opened<'a>(
        &'a self,
        handle: &'a SessionHandle,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>> {
        Box::pin(unicron_core::SessionStore::record_opened(self, handle))
    }

    fn record_closed<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>> {
        Box::pin(unicron_core::SessionStore::record_closed(self, session_id))
    }

    fn list_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> BoxFuture<'_, Result<Vec<SessionHandle>, unicron_core::StorageError>> {
        Box::pin(unicron_core::SessionStore::list_for_ticket(self, ticket_id))
    }
}

/// Mirrored transcripts (mirrors [`unicron_core::TranscriptStore`]).
pub trait TranscriptRecords: Send + Sync {
    fn replace<'a>(
        &'a self,
        session_id: &'a str,
        expected: &'a [TranscriptEntry],
        entries: &'a [TranscriptEntry],
    ) -> BoxFuture<'a, Result<bool, unicron_core::StorageError>>;
    fn read<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<TranscriptEntry>, unicron_core::StorageError>>;
}

impl<T: unicron_core::TranscriptStore> TranscriptRecords for T {
    fn replace<'a>(
        &'a self,
        session_id: &'a str,
        expected: &'a [TranscriptEntry],
        entries: &'a [TranscriptEntry],
    ) -> BoxFuture<'a, Result<bool, unicron_core::StorageError>> {
        Box::pin(unicron_core::TranscriptStore::replace(
            self, session_id, expected, entries,
        ))
    }

    fn read<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<TranscriptEntry>, unicron_core::StorageError>> {
        Box::pin(unicron_core::TranscriptStore::read(self, session_id))
    }
}

/// Escalation history (mirrors [`unicron_core::EscalationStore`]).
pub trait EscalationRecords: Send + Sync {
    fn record<'a>(
        &'a self,
        ticket_id: TicketId,
        escalation: &'a Escalation,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>>;
}

impl<E: unicron_core::EscalationStore> EscalationRecords for E {
    fn record<'a>(
        &'a self,
        ticket_id: TicketId,
        escalation: &'a Escalation,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>> {
        Box::pin(unicron_core::EscalationStore::record(
            self, ticket_id, escalation,
        ))
    }
}

/// Work-trigger publisher: the seam between status changes and the
/// orchestrator's queue. The in-memory stack has no lane (`None`); the real
/// stack publishes into NATS JetStream. Fire-and-forget by design: triggers
/// are re-derivable from ticket status (design D8), so a lost trigger costs
/// latency, never correctness.
pub trait TriggerSink: Send + Sync {
    fn publish_trigger(&self, trigger: WorkTrigger);
}

/// Everything the board needs, behind ports. Cloned freely.
#[derive(Clone)]
pub struct AppServices {
    pub tickets: Arc<dyn BoardTickets>,
    pub sessions: Arc<dyn AgentSessions>,
    pub session_store: Arc<dyn SessionRecords>,
    pub transcripts: Arc<dyn TranscriptRecords>,
    pub escalations: Arc<dyn EscalationRecords>,
    pub fanout: Arc<dyn EventFanout>,
    pub client: Arc<OpenCodeClient>,
    pub registry: SessionRegistry,
    /// The factory project directory (OpenSpec docs are read from here).
    pub project_path: PathBuf,
    /// OpenChamber base URL when configured.
    pub openchamber: Option<String>,
    /// The orchestrator's trigger sink (`None` on the in-memory stack).
    pub triggers: Option<Arc<dyn TriggerSink>>,
}

impl AppServices {
    /// The test harness: every port in memory, no infrastructure to run —
    /// the workspace tests construct this directly, while `serve` runs the
    /// persisted stack ([`crate::real::start`]). `opencode_password` is the
    /// password of the OpenCode server unicron talks to — the spawned
    /// instance's, when serve started one; `None` falls back to the
    /// environment's `OPENCODE_PASSWORD`/`OPENCODE_SERVER_PASSWORD`.
    pub fn in_memory(
        config: &Config,
        opencode_password: Option<&str>,
    ) -> Result<Self, unicron_opencode_client::ClientError> {
        let client = OpenCodeClient::new(config.opencode_base_url())?;
        Ok(Self {
            tickets: Arc::new(InMemoryTicketRepository::new()),
            sessions: Arc::new(InMemorySessionGateway::new()),
            session_store: Arc::new(InMemorySessionStore::new()),
            transcripts: Arc::new(InMemoryTranscriptStore::new()),
            escalations: Arc::new(InMemoryEscalationStore::new()),
            fanout: InMemoryFanout::shared(256),
            client: Arc::new(apply_opencode_auth(client, opencode_password)),
            registry: SessionRegistry::new(),
            project_path: config.project_path(),
            openchamber: config.openchamber_url().map(str::to_string),
            triggers: None,
        })
    }

    // --- reads --------------------------------------------------------------

    /// The whole board.
    pub async fn board(&self) -> Result<BoardData, MutationError> {
        let tickets = self
            .tickets
            .list()
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?;
        let mut summaries: Vec<TicketSummary> =
            tickets.iter().map(|ticket| self.summary(ticket)).collect();
        summaries.sort_by(|a, b| a.updated_at.cmp(&b.updated_at).then(a.id.cmp(&b.id)));
        Ok(BoardData { tickets: summaries })
    }

    /// Drill-down data for one ticket: proposal and supplemental docs are
    /// read from disk at request time (the OpenSpec change is the source of
    /// truth), with the stored proposal as fallback.
    pub async fn ticket_detail(&self, id: TicketId) -> Result<TicketDetail, MutationError> {
        let ticket = self
            .tickets
            .get(id)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?
            .ok_or_else(|| {
                MutationError::new("ticket_not_found", format!("ticket {id} not found"))
            })?;

        // Live sessions (the registry) plus the persisted history (the
        // session store — sessions the orchestrator's runners opened are
        // bound there by the transcript mirror), deduplicated by id.
        let mut entries = self.registry.list_for_ticket(&id);
        let known: std::collections::HashSet<String> = entries
            .iter()
            .map(|entry| entry.session_id.clone())
            .collect();
        for handle in self
            .session_store
            .list_for_ticket(id)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?
        {
            if !known.contains(&handle.session_id) {
                entries.push(SessionEntry {
                    session_id: handle.session_id,
                    ticket_id: handle.ticket_id,
                    role: handle.role,
                    model: handle.model,
                    opened_at: handle.opened_at,
                    active: false,
                    closed: false,
                });
            }
        }
        entries.sort_by_key(|entry| entry.opened_at);
        let sessions = entries
            .into_iter()
            .map(|entry| SessionInfo {
                session_id: entry.session_id.clone(),
                ticket_id: entry.ticket_id.to_string(),
                role: role_slug(entry.role).to_string(),
                model: entry.model.clone(),
                opened_at: entry.opened_at.to_rfc3339(),
                active: entry.active,
                closed: entry.closed,
            })
            .collect();

        let change_id = ticket.openspec.as_ref().map(|o| o.change_id.clone());
        let (proposal, supplemental_docs) = match &change_id {
            Some(change_id) => {
                let dir = self.change_dir(change_id);
                let proposal = match self.read_change_doc(&dir, "proposal.md") {
                    Some(doc) => Some(doc),
                    None => ticket.openspec.as_ref().and_then(|o| {
                        o.proposal.as_ref().map(|text| Doc {
                            name: "proposal.md".to_string(),
                            content: text.clone(),
                        })
                    }),
                };
                let docs = match &ticket.openspec {
                    Some(link) => link
                        .supplemental_docs
                        .iter()
                        .filter_map(|name| self.read_change_doc(&dir, name))
                        .collect(),
                    None => Vec::new(),
                };
                (proposal, docs)
            }
            None => {
                let proposal = ticket.openspec.as_ref().and_then(|o| {
                    o.proposal.as_ref().map(|text| Doc {
                        name: "proposal.md".to_string(),
                        content: text.clone(),
                    })
                });
                (proposal, Vec::new())
            }
        };
        let proposal_missing = proposal.is_none();

        Ok(TicketDetail {
            id: ticket.id.to_string(),
            title: ticket.title.clone(),
            status: ticket.status.to_string(),
            created_at: ticket.created_at.to_rfc3339(),
            updated_at: ticket.updated_at.to_rfc3339(),
            change_id,
            dashboard_facing: ticket.dashboard_facing,
            blocked: ticket.blocked.as_ref().map(blocked_info),
            approved: ticket.approval.is_some(),
            proposal,
            supplemental_docs,
            proposal_missing,
            project: self.project_path.display().to_string(),
            sessions,
            openchamber: self.openchamber.clone(),
            opencode_base: self.client.base_url().to_string(),
        })
    }

    /// The transcript of a linked session, read passively from OpenCode
    /// (`list_messages`); closed or unreachable sessions fall back to the
    /// mirrored transcript store.
    pub async fn transcript(
        &self,
        ticket_id: TicketId,
        session_id: &str,
    ) -> Result<TranscriptData, MutationError> {
        // The session must be linked to the ticket (passive viewing only).
        let linked = self
            .registry
            .list_for_ticket(&ticket_id)
            .iter()
            .any(|entry| entry.session_id == session_id)
            || self
                .session_store
                .list_for_ticket(ticket_id)
                .await
                .map_err(|e| MutationError::new("storage", e.to_string()))?
                .iter()
                .any(|handle| handle.session_id == session_id);
        if !linked {
            return Err(MutationError::new(
                "ticket_not_found",
                format!("session {session_id} is not linked to ticket {ticket_id}"),
            ));
        }

        let generating = self.registry.is_generating(session_id);

        // Passive read from OpenCode; closed or unreachable sessions fall
        // back to the mirrored transcript store.
        let messages = match self
            .client
            .list_messages(session_id, &Default::default())
            .await
        {
            Ok(response) => response
                .data
                .iter()
                .map(transcript_message)
                .collect::<Vec<_>>(),
            Err(error) => {
                return match self.transcripts.read(session_id).await {
                    Ok(entries) if !entries.is_empty() => Ok(TranscriptData {
                        session_id: session_id.to_string(),
                        messages: entries
                            .iter()
                            .map(|entry| TranscriptMessage {
                                id: None,
                                role: entry.speaker.clone(),
                                text: entry.content.clone(),
                                at: Some(entry.at.to_rfc3339()),
                            })
                            .collect(),
                        generating,
                        error: None,
                    }),
                    Ok(_) => Ok(TranscriptData {
                        session_id: session_id.to_string(),
                        messages: Vec::new(),
                        generating,
                        error: Some(format!("transcript unavailable: {error}")),
                    }),
                    Err(e) => Ok(TranscriptData {
                        session_id: session_id.to_string(),
                        messages: Vec::new(),
                        generating,
                        error: Some(format!("transcript unavailable: {error}; store: {e}")),
                    }),
                };
            }
        };

        Ok(TranscriptData {
            session_id: session_id.to_string(),
            messages,
            generating,
            error: None,
        })
    }

    // --- mutations ----------------------------------------------------------

    /// Create a ticket: an existing OpenSpec change (proposal on disk) starts
    /// in `proposed`; a raw idea or a change without a proposal starts in
    /// `idea` with the missing-proposal drill-down state.
    pub async fn create_ticket(
        &self,
        title: &str,
        change_id: Option<&str>,
    ) -> Result<TicketSummary, MutationError> {
        let title = title.trim();
        if title.is_empty() {
            return Err(MutationError::new(
                "invalid_input",
                "ticket title must not be empty",
            ));
        }
        let change_id = change_id.map(str::trim).filter(|id| !id.is_empty());
        let change_id = change_id.map(valid_change_id).transpose()?;

        let mut ticket = match &change_id {
            Some(change_id) => {
                let dir = self.change_dir(change_id);
                match std::fs::read_to_string(dir.join("proposal.md")) {
                    Ok(proposal) => {
                        let mut ticket = Ticket::for_openspec_change(title, change_id, proposal);
                        ticket.openspec = Some(unicron_core::OpenSpecLink {
                            change_id: change_id.clone(),
                            proposal: ticket.openspec.as_ref().and_then(|o| o.proposal.clone()),
                            supplemental_docs: supplemental_doc_names(&dir),
                        });
                        ticket
                    }
                    Err(_) => {
                        let mut ticket = Ticket::new(title);
                        ticket.openspec = Some(unicron_core::OpenSpecLink {
                            change_id: change_id.clone(),
                            proposal: None,
                            supplemental_docs: Vec::new(),
                        });
                        ticket
                    }
                }
            }
            None => Ticket::new(title),
        };

        // Derive the Definition-of-Ready inputs from the linked change at
        // creation (resolved ambiguity R1): the board reads the change's
        // checklist and design docs once, here — the gate consults the
        // recorded verdicts, the human only approves.
        if ticket
            .openspec
            .as_ref()
            .is_some_and(|o| o.proposal.is_some())
        {
            self.derive_ready_inputs(&mut ticket);
        }

        self.tickets
            .save(&mut ticket)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?;
        self.fanout.publish(BoardEvent::TicketCreated {
            ticket_id: ticket.id.to_string(),
            status: ticket.status.to_string(),
        });
        // Delegate to the status's role (a proposed ticket's gatekeeper
        // review starts without a human nudge).
        self.publish_status_trigger(&ticket);
        Ok(self.summary(&ticket))
    }

    /// Advance a ticket along the pipeline. Gate refusals are recorded on the
    /// ticket and returned as errors (the API maps them to 409 payloads).
    pub async fn advance(&self, id: TicketId, to: Status) -> Result<TicketSummary, MutationError> {
        let mut ticket = self.ticket(id).await?;
        match advance(
            &mut ticket,
            to,
            Actor::human("dashboard"),
            &RuleBasedGateDecider,
        ) {
            Ok(_) => {}
            Err(unicron_core::TransitionError::GateRefused {
                gate,
                unmet_criteria,
            }) => {
                // The refusal (gate result) is recorded on the ticket — keep it.
                self.save_and_publish(&mut ticket).await?;
                return Err(MutationError::new(
                    "gate_refused",
                    format!("{gate} refused the transition to {to}"),
                )
                .with_gate(gate_slug(gate))
                .with_unmet_criteria(unmet_criteria));
            }
            Err(unicron_core::TransitionError::IllegalTransition { from, to, allowed }) => {
                return Err(MutationError::new(
                    "illegal_transition",
                    format!("illegal transition from {from} to {to}"),
                )
                .with_transition(
                    from.to_string(),
                    to.to_string(),
                    allowed.iter().map(|s| s.to_string()).collect(),
                ));
            }
            Err(unicron_core::TransitionError::InvalidState(message)) => {
                return Err(MutationError::new("invalid_state", message));
            }
        }
        self.save_and_publish(&mut ticket).await?;
        Ok(self.summary(&ticket))
    }

    /// Escalate a ticket to blocked (human-in-the-loop case) and record the
    /// escalation in the history.
    pub async fn escalate(
        &self,
        id: TicketId,
        escalation: Escalation,
    ) -> Result<TicketSummary, MutationError> {
        let mut ticket = self.ticket(id).await?;
        match escalate(&mut ticket, escalation.clone(), Actor::human("dashboard")) {
            Ok(_) => {}
            Err(unicron_core::TransitionError::InvalidState(message)) => {
                return Err(MutationError::new("invalid_state", message));
            }
            Err(other) => return Err(MutationError::new("invalid_state", other.to_string())),
        }
        self.escalations
            .record(id, &escalation)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?;
        self.save_and_publish(&mut ticket).await?;
        Ok(self.summary(&ticket))
    }

    /// Resume a blocked ticket back to its prior pipeline status.
    pub async fn resume(&self, id: TicketId) -> Result<TicketSummary, MutationError> {
        let mut ticket = self.ticket(id).await?;
        match resume(&mut ticket, Actor::human("dashboard")) {
            Ok(_) => {}
            Err(unicron_core::TransitionError::InvalidState(message)) => {
                return Err(MutationError::new("invalid_state", message));
            }
            Err(other) => return Err(MutationError::new("invalid_state", other.to_string())),
        }
        self.save_and_publish(&mut ticket).await?;
        Ok(self.summary(&ticket))
    }

    /// Record the human approval of a ticket's proposal — the DoR gate's
    /// approval criterion. No pipeline status change: the board prompts a
    /// human to review the proposal, the gate consults the recorded approval
    /// the next time the ticket tries to advance.
    pub async fn approve(
        &self,
        id: TicketId,
        approved_by: &str,
    ) -> Result<TicketSummary, MutationError> {
        let mut ticket = self.ticket(id).await?;
        ticket.approve_proposal(approved_by);
        self.save_and_publish(&mut ticket).await?;
        Ok(self.summary(&ticket))
    }

    /// Open an agent session for a ticket (bound + recorded + announced).
    pub async fn open_session(
        &self,
        id: TicketId,
        role: Option<ActorRole>,
        model: Option<String>,
    ) -> Result<SessionInfo, MutationError> {
        let ticket = self.ticket(id).await?;
        let role = role.or_else(|| ticket.status.default_role());
        let Some(role) = role else {
            return Err(MutationError::new(
                "invalid_state",
                format!("status {} invokes no agent role", ticket.status),
            ));
        };
        let handle = self
            .sessions
            .open(SessionRequest {
                ticket_id: id,
                role,
                model,
                instructions: None,
            })
            .await
            .map_err(|e| MutationError::new("gateway", e.to_string()))?;
        self.registry.insert(handle.clone());
        if let Err(e) = self.session_store.record_opened(&handle).await {
            tracing::warn!(session = %handle.session_id, "recording opened session failed: {e}");
        }
        self.fanout.publish(BoardEvent::SessionActivity {
            ticket_id: id.to_string(),
            session_id: handle.session_id.clone(),
            generating: false,
        });
        Ok(SessionInfo {
            session_id: handle.session_id,
            ticket_id: handle.ticket_id.to_string(),
            role: role_slug(handle.role).to_string(),
            model: handle.model,
            opened_at: handle.opened_at.to_rfc3339(),
            active: false,
            closed: false,
        })
    }

    /// Stop every open session linked to a blocked ticket: snapshot the
    /// transcripts, close the sessions, keep the ticket blocked.
    pub async fn stop_sessions(&self, id: TicketId) -> Result<u32, MutationError> {
        let open = self.registry.open_for_ticket(&id);
        let mut closed = 0u32;
        for entry in open {
            // Snapshot first: closing a real OpenCode session discards it.
            if let Err(e) = self.snapshot_transcript(&entry.session_id).await {
                tracing::warn!(session = %entry.session_id, "saving transcript snapshot failed: {e}");
            }
            if let Err(e) = self.sessions.close(&entry.session_id).await {
                tracing::warn!(session = %entry.session_id, "closing session failed: {e}");
            }
            if let Err(e) = self.session_store.record_closed(&entry.session_id).await {
                tracing::warn!(session = %entry.session_id, "recording closed session failed: {e}");
            }
            self.registry.mark_closed(&entry.session_id);
            closed += 1;
        }
        if closed > 0 {
            self.fanout.publish(BoardEvent::SessionActivity {
                ticket_id: id.to_string(),
                session_id: String::new(),
                generating: false,
            });
            let ticket = self.ticket(id).await?;
            self.fanout.publish(BoardEvent::TicketUpdated {
                ticket_id: id.to_string(),
                status: ticket.status.to_string(),
            });
        }
        Ok(closed)
    }

    async fn snapshot_transcript(&self, session_id: &str) -> Result<(), String> {
        for _ in 0..3 {
            let expected = self
                .transcripts
                .read(session_id)
                .await
                .map_err(|e| e.to_string())?;
            let mut query = MessageListQuery::default();
            let mut snapshot = Vec::new();
            for page in 0..50 {
                match self.client.list_messages(session_id, &query).await {
                    Ok(response) => {
                        snapshot.extend(response.data.iter().filter_map(store_entry));
                        match response.cursor.next {
                            Some(cursor) if page < 49 => query.cursor = Some(cursor),
                            Some(_) => {
                                return Err("transcript snapshot truncated at the pagination cap"
                                    .to_string());
                            }
                            None => {
                                if self
                                    .transcripts
                                    .replace(session_id, &expected, &snapshot)
                                    .await
                                    .map_err(|e| e.to_string())?
                                {
                                    return Ok(());
                                }
                                break;
                            }
                        }
                    }
                    Err(e) => {
                        return Err(e.to_string());
                    }
                }
            }
        }
        Err("transcript changed during snapshot".to_string())
    }

    // --- helpers ------------------------------------------------------------

    async fn ticket(&self, id: TicketId) -> Result<Ticket, MutationError> {
        self.tickets
            .get(id)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?
            .ok_or_else(|| MutationError::new("ticket_not_found", format!("ticket {id} not found")))
    }

    async fn save_and_publish(&self, ticket: &mut Ticket) -> Result<(), MutationError> {
        // The prior status decides whether the change delegates to an agent:
        // triggers publish only on status changes (a repeated trigger would
        // run the same step twice). A failed prior read is a real storage
        // problem — refusing the save beats guessing at the trigger (bug 2).
        let prior_status = match self.tickets.get(ticket.id).await {
            Ok(stored) => stored.map(|stored| stored.status),
            Err(error) => return Err(MutationError::new("storage", error.to_string())),
        };
        self.tickets
            .save(ticket)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?;
        self.fanout.publish(BoardEvent::TicketUpdated {
            ticket_id: ticket.id.to_string(),
            status: ticket.status.to_string(),
        });
        // A fresh ticket has no prior status: its trigger is published
        // directly by `create_ticket`. A repeated trigger for an unchanged
        // status would run the same step twice.
        if prior_status.is_some() && prior_status != Some(ticket.status) {
            self.publish_status_trigger(ticket);
        }
        Ok(())
    }

    /// Delegates a status to the orchestrator lane: publishes the work
    /// trigger for the status's configured role. No-op without a trigger
    /// sink (the in-memory stack has no lane) and for statuses that invoke
    /// no agent role (idea delegates to the planner, done/blocked to nobody).
    pub fn publish_status_trigger(&self, ticket: &Ticket) {
        let Some(sink) = &self.triggers else {
            return;
        };
        if ticket.status.default_role().is_none() {
            return;
        }
        sink.publish_trigger(WorkTrigger::for_status(ticket.id, ticket.status));
    }

    fn summary(&self, ticket: &Ticket) -> TicketSummary {
        let sessions = self.registry.list_for_ticket(&ticket.id);
        TicketSummary {
            id: ticket.id.to_string(),
            title: ticket.title.clone(),
            status: ticket.status.to_string(),
            change_id: ticket.openspec.as_ref().map(|o| o.change_id.clone()),
            has_proposal: ticket
                .openspec
                .as_ref()
                .map(|o| o.proposal.is_some())
                .unwrap_or(false),
            dashboard_facing: ticket.dashboard_facing,
            blocked: ticket.blocked.as_ref().map(blocked_info),
            active: sessions.iter().any(|entry| entry.active && !entry.closed),
            session_count: sessions.len() as u32,
            updated_at: ticket.updated_at.to_rfc3339(),
        }
    }

    fn change_dir(&self, change_id: &str) -> PathBuf {
        self.project_path
            .join("openspec")
            .join("changes")
            .join(change_id)
    }

    /// Derives the Definition-of-Ready gate inputs from the OpenSpec change
    /// on disk (resolved ambiguity R1): the atomicity review reads the
    /// change's `checklist.md` — its presence is the breakdown evidence —
    /// and the current-state doc is seeded from `design.md`. A change
    /// without those docs skips the input; the gate then reports it as an
    /// unmet criterion instead of guessing.
    fn derive_ready_inputs(&self, ticket: &mut Ticket) {
        let Some(change_id) = ticket.openspec.as_ref().map(|link| link.change_id.clone()) else {
            return;
        };
        let dir = self.change_dir(&change_id);
        if let Some(checklist) = self.read_change_doc(&dir, "checklist.md") {
            let lines = checklist.content.lines().count();
            ticket.record_atomicity(
                true,
                format!("the change's checklist.md is present ({lines} lines of task breakdown)"),
                Actor::system(),
            );
        }
        if let Some(design) = self.read_change_doc(&dir, "design.md") {
            ticket.write_current_state_doc(design.content);
        }
    }

    fn read_change_doc(&self, dir: &Path, name: &str) -> Option<Doc> {
        let content = std::fs::read_to_string(dir.join(name)).ok()?;
        Some(Doc {
            name: name.to_string(),
            content,
        })
    }
}

/// One linked session's live state (the in-memory session store cannot carry
/// the generating flag or list closed sessions, so the server keeps this).
#[derive(Debug, Clone)]
pub struct SessionEntry {
    pub session_id: String,
    pub ticket_id: TicketId,
    pub role: ActorRole,
    pub model: Option<String>,
    pub opened_at: chrono::DateTime<chrono::Utc>,
    /// The session is currently generating (OpenCode reported activity).
    pub active: bool,
    /// Closed by a human stop action.
    pub closed: bool,
}

/// Live session registry (shared mutable state, mutex-guarded).
#[derive(Debug, Default, Clone)]
pub struct SessionRegistry {
    entries: Arc<std::sync::Mutex<Vec<SessionEntry>>>,
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, handle: SessionHandle) {
        let mut entries = self.entries.lock().expect("session registry poisoned");
        if entries
            .iter()
            .any(|entry| entry.session_id == handle.session_id)
        {
            return;
        }
        entries.push(SessionEntry {
            session_id: handle.session_id,
            ticket_id: handle.ticket_id,
            role: handle.role,
            model: handle.model,
            opened_at: handle.opened_at,
            active: false,
            closed: false,
        });
    }

    /// Update the generating flag; returns whether the state changed (so the
    /// relay only announces real transitions).
    pub fn set_generating(&self, session_id: &str, active: bool) -> bool {
        let mut entries = self.entries.lock().expect("session registry poisoned");
        let Some(entry) = entries.iter_mut().find(|e| e.session_id == session_id) else {
            return false;
        };
        if entry.active == active {
            return false;
        }
        entry.active = active;
        true
    }

    pub fn is_generating(&self, session_id: &str) -> bool {
        self.entries
            .lock()
            .expect("session registry poisoned")
            .iter()
            .any(|e| e.session_id == session_id && e.active && !e.closed)
    }

    pub fn mark_closed(&self, session_id: &str) {
        if let Some(entry) = self
            .entries
            .lock()
            .expect("session registry poisoned")
            .iter_mut()
            .find(|e| e.session_id == session_id)
        {
            entry.closed = true;
            entry.active = false;
        }
    }

    pub fn ticket_of(&self, session_id: &str) -> Option<TicketId> {
        self.entries
            .lock()
            .expect("session registry poisoned")
            .iter()
            .find(|e| e.session_id == session_id)
            .map(|e| e.ticket_id)
    }

    pub fn list_for_ticket(&self, ticket_id: &TicketId) -> Vec<SessionEntry> {
        let entries = self.entries.lock().expect("session registry poisoned");
        let mut list: Vec<SessionEntry> = entries
            .iter()
            .filter(|e| &e.ticket_id == ticket_id)
            .cloned()
            .collect();
        list.sort_by_key(|entry| entry.opened_at);
        list
    }

    pub fn open_for_ticket(&self, ticket_id: &TicketId) -> Vec<SessionEntry> {
        self.list_for_ticket(ticket_id)
            .into_iter()
            .filter(|e| !e.closed)
            .collect()
    }
}

// --- OpenCode auth ----------------------------------------------------------

/// Basic-auth username and password environment variables for an
/// already-running OpenCode server. OpenCode v2 always answers behind basic
/// auth: the username is `opencode` unless `OPENCODE_USERNAME` says
/// otherwise, and the password comes from `OPENCODE_PASSWORD` (or its legacy
/// alias) unless the caller hands one over — a spawned instance's generated
/// password, which no environment ever carries.
pub const ENV_OPENCODE_USERNAME: &str = "OPENCODE_USERNAME";
pub const ENV_OPENCODE_PASSWORD: &str = "OPENCODE_PASSWORD";
pub const ENV_OPENCODE_SERVER_PASSWORD: &str = "OPENCODE_SERVER_PASSWORD";

/// Attaches basic auth to the client: the caller's password when it has one
/// (a spawned instance's), the environment's otherwise. Without either, the
/// client stays unauthenticated — right for passwordless servers (the stub),
/// and 401s from a passworded one surface loudly where sessions are opened.
pub fn apply_opencode_auth(client: OpenCodeClient, password: Option<&str>) -> OpenCodeClient {
    let resolved = password
        .map(str::to_string)
        .or_else(|| std::env::var(ENV_OPENCODE_PASSWORD).ok())
        .or_else(|| std::env::var(ENV_OPENCODE_SERVER_PASSWORD).ok())
        .filter(|value| !value.is_empty());
    match resolved {
        Some(password) => {
            let username =
                std::env::var(ENV_OPENCODE_USERNAME).unwrap_or_else(|_| "opencode".into());
            client.with_basic_auth(username, password)
        }
        None => client,
    }
}

// --- mapping helpers --------------------------------------------------------

fn blocked_info(blocked: &BlockInfo) -> BlockedInfo {
    BlockedInfo {
        case: case_slug(blocked.case).to_string(),
        case_label: blocked.case.label().to_string(),
        reason: blocked.reason.clone(),
        evidence: blocked.evidence.clone(),
        prior_status: blocked.prior_status.to_string(),
        blocked_at: blocked.blocked_at.to_rfc3339(),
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

/// Slug of an agent role (serde's snake_case names).
pub fn role_slug(role: ActorRole) -> &'static str {
    match role {
        ActorRole::Planner => "planner",
        ActorRole::Implementer => "implementer",
        ActorRole::Verifier => "verifier",
        ActorRole::Gatekeeper => "gatekeeper",
        ActorRole::Human => "human",
        ActorRole::System => "system",
    }
}

/// Parse a role slug (inverse of [`role_slug`]).
pub fn parse_role(slug: &str) -> Option<ActorRole> {
    let role = match slug {
        "planner" => ActorRole::Planner,
        "implementer" => ActorRole::Implementer,
        "verifier" => ActorRole::Verifier,
        "gatekeeper" => ActorRole::Gatekeeper,
        "human" => ActorRole::Human,
        "system" => ActorRole::System,
        _ => return None,
    };
    Some(role)
}

/// Parse a status slug (`proposed`, `ready`, …) into a pipeline status.
pub fn parse_status_slug(slug: &str) -> Option<Status> {
    serde_json::from_value(serde_json::Value::String(slug.to_string())).ok()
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
fn valid_change_id(id: &str) -> Result<String, MutationError> {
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
fn supplemental_doc_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            (name.ends_with(".md") && name != "proposal.md").then_some(name)
        })
        .collect();
    names.sort();
    names
}

/// Map one OpenCode message into a transcript entry.
fn transcript_message(message: &SessionMessage) -> TranscriptMessage {
    match message {
        SessionMessage::Known(KnownMessage::User(user)) => TranscriptMessage {
            id: Some(user.id.clone()),
            role: "user".to_string(),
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
fn store_entry(message: &SessionMessage) -> Option<TranscriptEntry> {
    let (speaker, content) = match message {
        SessionMessage::Known(KnownMessage::User(user)) => ("user", user.text.clone()),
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

/// Reconnect backoff for the OpenCode relay.
pub const RELAY_BACKOFF: Duration = Duration::from_secs(5);
