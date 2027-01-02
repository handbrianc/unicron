//! Object-safe ports: mirrors of the core port traits the server wires
//! against.
//!
//! Core's port traits use `impl Future` returns (RPITIT) and are therefore
//! not dyn-compatible. The server needs trait objects (the wiring seam is one
//! constructor), so these object-safe ports mirror the core ones, with
//! blanket impls over any core port implementation: today the in-memory
//! stack, in the persistence change the Postgres stack — without touching
//! anything else.

use futures_util::future::BoxFuture;
use unicron_core::{
    Escalation, SessionHandle, SessionRequest, Ticket, TicketId, TranscriptEntry, WorkTrigger,
};

use crate::dto::QueueMetrics;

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

    /// Lightweight project-scoped maximum work-order rank. Defaults to a
    /// full list (for direct test doubles); the blanket implementation below
    /// forwards to the core repository's optimized query.
    fn max_work_order_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
    ) -> BoxFuture<'a, Result<u64, unicron_core::StorageError>> {
        Box::pin(async move {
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
        })
    }

    /// Lightweight project-scoped earliest unfinished ticket in deterministic
    /// execution order (rank with legacy rows first, creation time, id).
    /// Defaults to a full list for direct test doubles; the blanket
    /// implementation below forwards to the core repository's optimized
    /// `LIMIT 1` query, which loads only the selected aggregate.
    fn earliest_unfinished_ticket_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
    ) -> BoxFuture<'a, Result<Option<Ticket>, unicron_core::StorageError>> {
        Box::pin(async move {
            let tickets = self.list().await?;
            Ok(tickets
                .into_iter()
                .filter(|ticket| {
                    (ticket.project.as_deref() == Some(project)
                        || (include_unstamped && ticket.project.is_none()))
                        && ticket.status != unicron_core::Status::Done
                })
                .min_by_key(Ticket::execution_order_key))
        })
    }

    /// Lightweight project-scoped active-ticket window: the first `limit`
    /// unfinished, non-blocked ticket ids in deterministic execution order.
    /// Defaults to a full list for direct test doubles; the blanket
    /// implementation below forwards to the core repository's optimized
    /// project-scoped ordered id query.
    fn active_unfinished_ticket_ids_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<TicketId>, unicron_core::StorageError>> {
        Box::pin(async move {
            let mut tickets: Vec<Ticket> = self
                .list()
                .await?
                .into_iter()
                .filter(|ticket| {
                    (ticket.project.as_deref() == Some(project)
                        || (include_unstamped && ticket.project.is_none()))
                        && !matches!(
                            ticket.status,
                            unicron_core::Status::Done | unicron_core::Status::Blocked
                        )
                })
                .collect();
            tickets.sort_by_key(Ticket::execution_order_key);
            tickets.truncate(limit);
            Ok(tickets.into_iter().map(|ticket| ticket.id).collect())
        })
    }

    /// Lightweight project-scoped blocked-proposal-approval ticket ids.
    /// Defaults to a full list for direct test doubles; the blanket
    /// implementation below forwards to the core repository's optimized query.
    fn blocked_proposal_approval_ticket_ids_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
    ) -> BoxFuture<'a, Result<Vec<TicketId>, unicron_core::StorageError>> {
        Box::pin(async move {
            let tickets = self.list().await?;
            Ok(tickets
                .into_iter()
                .filter(|ticket| {
                    (ticket.project.as_deref() == Some(project)
                        || (include_unstamped && ticket.project.is_none()))
                        && ticket.status == unicron_core::Status::Blocked
                        && ticket.blocked.as_ref().is_some_and(|blocked| {
                            blocked.case == unicron_core::EscalationCase::ProposalApproval
                        })
                })
                .map(|ticket| ticket.id)
                .collect())
        })
    }

    /// Lightweight project-scoped linked change ids. Defaults to a full list
    /// for direct test doubles; the blanket implementation below forwards to
    /// the core repository's optimized query.
    fn linked_change_ids_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
    ) -> BoxFuture<'a, Result<Vec<String>, unicron_core::StorageError>> {
        Box::pin(async move {
            let tickets = self.list().await?;
            Ok(tickets
                .into_iter()
                .filter(|ticket| {
                    ticket.project.as_deref() == Some(project)
                        || (include_unstamped && ticket.project.is_none())
                })
                .filter_map(|ticket| ticket.openspec.map(|link| link.change_id))
                .collect())
        })
    }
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

    fn max_work_order_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
    ) -> BoxFuture<'a, Result<u64, unicron_core::StorageError>> {
        Box::pin(async move {
            unicron_core::TicketRepository::max_work_order_in_project(
                self,
                project,
                include_unstamped,
            )
            .await
        })
    }

    fn earliest_unfinished_ticket_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
    ) -> BoxFuture<'a, Result<Option<Ticket>, unicron_core::StorageError>> {
        Box::pin(async move {
            unicron_core::TicketRepository::earliest_unfinished_ticket_in_project(
                self,
                project,
                include_unstamped,
            )
            .await
        })
    }

    fn active_unfinished_ticket_ids_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<TicketId>, unicron_core::StorageError>> {
        Box::pin(async move {
            unicron_core::TicketRepository::active_unfinished_ticket_ids_in_project(
                self,
                project,
                include_unstamped,
                limit,
            )
            .await
        })
    }

    fn blocked_proposal_approval_ticket_ids_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
    ) -> BoxFuture<'a, Result<Vec<TicketId>, unicron_core::StorageError>> {
        Box::pin(async move {
            unicron_core::TicketRepository::blocked_proposal_approval_ticket_ids_in_project(
                self,
                project,
                include_unstamped,
            )
            .await
        })
    }

    fn linked_change_ids_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
    ) -> BoxFuture<'a, Result<Vec<String>, unicron_core::StorageError>> {
        Box::pin(async move {
            unicron_core::TicketRepository::linked_change_ids_in_project(
                self,
                project,
                include_unstamped,
            )
            .await
        })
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
    fn switch_agent<'a>(
        &'a self,
        session_id: &'a str,
        agent: &'a str,
    ) -> BoxFuture<'a, Result<(), unicron_core::GatewayError>> {
        let _ = (session_id, agent);
        Box::pin(async {
            Err(unicron_core::GatewayError::Backend(
                "agent switching is not supported by this gateway".to_string(),
            ))
        })
    }
    fn switch_model<'a>(
        &'a self,
        session_id: &'a str,
        model: &'a str,
    ) -> BoxFuture<'a, Result<(), unicron_core::GatewayError>> {
        let _ = (session_id, model);
        Box::pin(async {
            Err(unicron_core::GatewayError::Backend(
                "model switching is not supported by this gateway".to_string(),
            ))
        })
    }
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

    fn switch_agent<'a>(
        &'a self,
        session_id: &'a str,
        agent: &'a str,
    ) -> BoxFuture<'a, Result<(), unicron_core::GatewayError>> {
        Box::pin(unicron_core::SessionGateway::switch_agent(
            self, session_id, agent,
        ))
    }

    fn switch_model<'a>(
        &'a self,
        session_id: &'a str,
        model: &'a str,
    ) -> BoxFuture<'a, Result<(), unicron_core::GatewayError>> {
        Box::pin(unicron_core::SessionGateway::switch_model(
            self, session_id, model,
        ))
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
    fn append<'a>(
        &'a self,
        session_id: &'a str,
        entry: &'a TranscriptEntry,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>>;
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
    fn append<'a>(
        &'a self,
        session_id: &'a str,
        entry: &'a TranscriptEntry,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>> {
        Box::pin(unicron_core::TranscriptStore::append(
            self, session_id, entry,
        ))
    }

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

/// Factory state (mirrors [`unicron_core::ports::FactoryStateStore`]): the
/// single-row active-project binding (create-projects-on-volume D6) — which
/// factory project the instance was last bound to, persisted so a restart
/// re-binds it (design D2's `persisted` tier).
pub trait FactoryStateRecords: Send + Sync {
    /// The persisted active project path; `None` when unbound.
    fn get_active(&self) -> BoxFuture<'_, Result<Option<String>, unicron_core::StorageError>>;

    /// Persist (or clear) the active project path.
    fn set_active<'a>(
        &'a self,
        path: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>>;

    /// Whether proposal auto-approval is enabled; defaulted off so direct
    /// implementors (test doubles) keep compiling.
    fn get_auto_approve_proposals(
        &self,
    ) -> BoxFuture<'_, Result<bool, unicron_core::StorageError>> {
        Box::pin(async { Ok(false) })
    }

    /// Persist the proposal auto-approval setting; defaulted no-op so direct
    /// implementors keep compiling.
    fn set_auto_approve_proposals(
        &self,
        _enabled: bool,
    ) -> BoxFuture<'_, Result<(), unicron_core::StorageError>> {
        Box::pin(async { Ok(()) })
    }

    /// Whether the host terminal was opted out in persisted UI settings;
    /// defaulted off so direct implementors (test doubles) keep compiling.
    fn get_terminal_opt_out(&self) -> BoxFuture<'_, Result<bool, unicron_core::StorageError>> {
        Box::pin(async { Ok(false) })
    }

    /// Persist the host-terminal UI opt-out; defaulted no-op so direct
    /// implementors keep compiling.
    fn set_terminal_opt_out(
        &self,
        _opt_out: bool,
    ) -> BoxFuture<'_, Result<(), unicron_core::StorageError>> {
        Box::pin(async { Ok(()) })
    }
}

impl<S: unicron_core::ports::FactoryStateStore> FactoryStateRecords for S {
    fn get_active(&self) -> BoxFuture<'_, Result<Option<String>, unicron_core::StorageError>> {
        Box::pin(unicron_core::ports::FactoryStateStore::get_active(self))
    }

    fn set_active<'a>(
        &'a self,
        path: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>> {
        Box::pin(unicron_core::ports::FactoryStateStore::set_active(
            self, path,
        ))
    }

    fn get_auto_approve_proposals(
        &self,
    ) -> BoxFuture<'_, Result<bool, unicron_core::StorageError>> {
        Box::pin(unicron_core::ports::FactoryStateStore::get_auto_approve_proposals(self))
    }

    fn set_auto_approve_proposals(
        &self,
        enabled: bool,
    ) -> BoxFuture<'_, Result<(), unicron_core::StorageError>> {
        Box::pin(unicron_core::ports::FactoryStateStore::set_auto_approve_proposals(self, enabled))
    }

    fn get_terminal_opt_out(&self) -> BoxFuture<'_, Result<bool, unicron_core::StorageError>> {
        Box::pin(unicron_core::ports::FactoryStateStore::get_terminal_opt_out(self))
    }

    fn set_terminal_opt_out(
        &self,
        opt_out: bool,
    ) -> BoxFuture<'_, Result<(), unicron_core::StorageError>> {
        Box::pin(unicron_core::ports::FactoryStateStore::set_terminal_opt_out(self, opt_out))
    }
}

/// Work-trigger publisher: the seam between status changes and the
/// orchestrator's queue. The in-memory stack has no lane (`None`); the real
/// stack publishes into NATS JetStream. Fire-and-forget by design: triggers
/// are re-derivable from ticket status (design D8), so a lost trigger costs
/// latency, never correctness.
pub trait TriggerSink: Send + Sync {
    fn publish_trigger(&self, trigger: WorkTrigger);

    /// Optional broker queue metrics (stream and per-role consumer counters).
    /// Defaults to `None` for stacks without a queue lane.
    fn queue_metrics(&self) -> BoxFuture<'_, Result<Option<QueueMetrics>, String>> {
        Box::pin(async { Ok(None) })
    }
}
