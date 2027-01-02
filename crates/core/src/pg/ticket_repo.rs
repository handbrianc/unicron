//! The [`TicketRepository`] port over Postgres (design D8).
//!
//! `save` persists with optimistic concurrency (design D2): the row is
//! written through a compare-and-swap on the writer's `version` — refused
//! with [`StorageError::Conflict`] when another writer saved first — and
//! appends its new audit events in the same transaction (only events with
//! sequence numbers greater than what is already stored; an incoming list
//! that breaks the gap-free 1-based invariant is refused instead of silently
//! losing events). `get`/`list` reassemble the aggregate from the row plus
//! its events in sequence order. Structural domain objects (gate inputs,
//! block info) ride in JSONB columns; extracted text columns
//! (`openspec_change`, `blocked_case`, `blocked_reason`) exist for querying
//! and are derived at save time.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::event::{DomainEvent, EventKind};
use crate::gate::GateResult;
use crate::intent_proof::IntentProofResult;
use crate::pg::{
    case_name, from_json, outcome_name, role_name, status_from_str, status_name, storage_error,
    to_json,
};
use crate::ports::{StorageError, TicketRepository};
use crate::preflight::EnvironmentPreflight;
use crate::status::Status;
use crate::ticket::{
    AtomicityVerdict, BlockInfo, FailureRecord, HumanApproval, Intake, OpenSpecLink, TestResults,
    Ticket, TicketId, check_event_sequences,
};
use crate::ticket::{BrowserVerification, LifecycleReport, VerificationPlan};

/// The ticket aggregate repository over `tickets` + `ticket_events`.
#[derive(Debug, Clone)]
pub struct PgTicketRepository {
    pool: PgPool,
}

impl PgTicketRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl TicketRepository for PgTicketRepository {
    async fn save(&self, ticket: &mut Ticket) -> Result<(), StorageError> {
        // The caller's event list must be the gap-free, 1-based audit trail
        // (design D4): a broken list would corrupt it silently — the append
        // filter below only keeps sequences above what is stored.
        check_event_sequences(&ticket.events)?;
        let expected_version = i64::try_from(ticket.version).map_err(|_| {
            StorageError::Backend(format!(
                "ticket version {} does not fit the version column",
                ticket.version
            ))
        })?;
        let next_version = expected_version
            .checked_add(1)
            .ok_or_else(|| StorageError::Backend("ticket version overflow".to_string()))?;
        let consecutive_failures = i32::try_from(ticket.consecutive_failures).map_err(|_| {
            StorageError::Backend(format!(
                "consecutive_failures {} does not fit i32",
                ticket.consecutive_failures
            ))
        })?;

        let openspec = ticket
            .openspec
            .as_ref()
            .map(|link| to_json(link, "openspec"))
            .transpose()?;
        let openspec_change = ticket.openspec.as_ref().map(|link| link.change_id.clone());
        let approval = optional_json(ticket.approval.as_ref(), "approval")?;
        let atomicity = optional_json(ticket.atomicity.as_ref(), "atomicity")?;
        let intake = optional_json(ticket.intake.as_ref(), "intake")?;
        let test_results = optional_json(ticket.test_results.as_ref(), "test_results")?;
        let intent_proof = optional_json(ticket.intent_proof.as_ref(), "intent_proof")?;
        let verification_plan =
            optional_json(ticket.verification_plan.as_ref(), "verification_plan")?;
        let environment_preflight = optional_json(
            ticket.environment_preflight.as_ref(),
            "environment_preflight",
        )?;
        let browser_verification =
            optional_json(ticket.browser_verification.as_ref(), "browser_verification")?;
        let lifecycle = optional_json(ticket.lifecycle.as_ref(), "lifecycle")?;
        let (blocked, blocked_case, blocked_reason) = match &ticket.blocked {
            Some(info) => (
                Some(to_json(info, "blocked")?),
                Some(case_name(info.case).to_string()),
                Some(info.reason.clone()),
            ),
            None => (None, None, None),
        };
        let failure_history = to_json(&ticket.failure_history, "failure_history")?;
        let gate_results = to_json(&ticket.gate_results, "gate_results")?;

        let work_order = ticket
            .work_order
            .map(|rank| {
                i64::try_from(rank).map_err(|_| {
                    StorageError::Backend(format!(
                        "ticket work_order {rank} does not fit the BIGINT column"
                    ))
                })
            })
            .transpose()?;

        let mut tx = self.pool.begin().await.map_err(storage_error)?;

        // Compare-and-swap on the writer's version (design D2): the write
        // only lands when the stored row still carries the version this
        // writer read; on success the row's version moves past it. A row
        // that is gone (no delete path exists today) would be recreated —
        // the write itself carries the full aggregate.
        //
        // The binds follow the column list: $6 is the expected version (the
        // WHERE clause) and $26 the bumped version (the VALUES list) — they
        // sit out of line so every other bind matches its column position.
        // `project`, `intent_proof`, `verification_plan`,
        // `environment_preflight`, `browser_verification`, `lifecycle`,
        // `environment_preflight_error`, and `work_order` are the trailing
        // columns ($21–$25, $27–$29), appended so the pre-existing binds keep
        // their positions.
        let result = sqlx::query(
            r#"
            INSERT INTO tickets (
                id, title, status, created_at, updated_at, version,
                openspec, openspec_change, approval, atomicity,
                current_state_doc, intake, dashboard_facing, test_results,
                blocked, blocked_case, blocked_reason, consecutive_failures,
                failure_history, gate_results, project, intent_proof,
                verification_plan, environment_preflight, browser_verification,
                lifecycle, environment_preflight_error, work_order
            ) VALUES ($1, $2, $3, $4, $5, $26, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $27, $28, $29)
            ON CONFLICT (id) DO UPDATE SET
                title = EXCLUDED.title,
                status = EXCLUDED.status,
                updated_at = EXCLUDED.updated_at,
                openspec = EXCLUDED.openspec,
                openspec_change = EXCLUDED.openspec_change,
                approval = EXCLUDED.approval,
                atomicity = EXCLUDED.atomicity,
                current_state_doc = EXCLUDED.current_state_doc,
                intake = EXCLUDED.intake,
                dashboard_facing = EXCLUDED.dashboard_facing,
                test_results = EXCLUDED.test_results,
                blocked = EXCLUDED.blocked,
                blocked_case = EXCLUDED.blocked_case,
                blocked_reason = EXCLUDED.blocked_reason,
                consecutive_failures = EXCLUDED.consecutive_failures,
                failure_history = EXCLUDED.failure_history,
                gate_results = EXCLUDED.gate_results,
                project = EXCLUDED.project,
                intent_proof = EXCLUDED.intent_proof,
                verification_plan = EXCLUDED.verification_plan,
                environment_preflight = EXCLUDED.environment_preflight,
                browser_verification = EXCLUDED.browser_verification,
                lifecycle = EXCLUDED.lifecycle,
                environment_preflight_error = EXCLUDED.environment_preflight_error,
                work_order = EXCLUDED.work_order,
                version = tickets.version + 1
            WHERE tickets.version = $6
            "#,
        )
        .bind(ticket.id)
        .bind(&ticket.title)
        .bind(status_name(ticket.status))
        .bind(ticket.created_at)
        .bind(ticket.updated_at)
        .bind(expected_version)
        .bind(&openspec)
        .bind(&openspec_change)
        .bind(&approval)
        .bind(&atomicity)
        .bind(&ticket.current_state_doc)
        .bind(&intake)
        .bind(ticket.dashboard_facing)
        .bind(&test_results)
        .bind(&blocked)
        .bind(&blocked_case)
        .bind(&blocked_reason)
        .bind(consecutive_failures)
        .bind(&failure_history)
        .bind(&gate_results)
        .bind(&ticket.project)
        .bind(&intent_proof)
        .bind(&verification_plan)
        .bind(&environment_preflight)
        .bind(&browser_verification)
        .bind(next_version)
        .bind(&lifecycle)
        .bind(ticket.environment_preflight_error.as_deref())
        .bind(work_order)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;
        if result.rows_affected() == 0 {
            // The stored row's version moved past this writer's view: the
            // save was refused, nothing was overwritten.
            return Err(StorageError::Conflict(format!(
                "ticket {} was saved by another writer (expected version {expected_version})",
                ticket.id
            )));
        }

        // Append only the events the database does not have yet (the port
        // contract; sequences are per-ticket, gap-free, 1-based).
        let stored_max = sqlx::query!(
            "SELECT COALESCE(MAX(sequence), 0) AS \"max_sequence!\"
             FROM ticket_events WHERE ticket_id = $1",
            ticket.id,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(storage_error)?
        .max_sequence;
        let stored_max = u64::try_from(stored_max).map_err(|_| {
            StorageError::Backend(format!(
                "stored event sequence {stored_max} does not fit u64"
            ))
        })?;
        let max_incoming = ticket
            .events
            .last()
            .map(|event| event.sequence)
            .unwrap_or(0);
        if stored_max > max_incoming {
            // The append filter would drop every incoming event: this
            // writer's view is behind the store and must reload, not save.
            return Err(StorageError::Conflict(format!(
                "the stored events of ticket {} run ahead of the incoming list \
                 (stored up to {stored_max}, incoming up to {max_incoming})",
                ticket.id
            )));
        }

        for event in ticket
            .events
            .iter()
            .filter(|event| event.sequence > stored_max)
        {
            let payload = to_json(event, "event payload")?;
            let (action, outcome) = match &event.kind {
                EventKind::AgentAction { action, outcome } => (
                    Some(action.clone()),
                    Some(outcome_name(*outcome).to_string()),
                ),
                _ => (None, None),
            };
            let sequence = i64::try_from(event.sequence).map_err(|_| {
                StorageError::Backend(format!(
                    "event sequence {} does not fit i64",
                    event.sequence
                ))
            })?;
            sqlx::query!(
                "INSERT INTO ticket_events
                    (ticket_id, sequence, ts, role, actor_name, event, action, outcome, payload)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
                event.ticket_id,
                sequence,
                event.at,
                role_name(event.actor.role),
                event.actor.name,
                event.kind.name(),
                action,
                outcome,
                payload,
            )
            .execute(&mut *tx)
            .await
            .map_err(storage_error)?;
        }

        tx.commit().await.map_err(storage_error)?;

        // The writer's view now matches the stored row: consecutive saves
        // from this aggregate compare against the bumped version.
        ticket.version = u64::try_from(next_version).map_err(|_| {
            StorageError::Backend("stored ticket version does not fit u64".to_string())
        })?;
        Ok(())
    }

    async fn get(&self, id: TicketId) -> Result<Option<Ticket>, StorageError> {
        let Some(row) = sqlx::query_as::<_, TicketRow>(
            r#"
            SELECT id, title, status, created_at, updated_at, version,
                   openspec, openspec_change, approval, atomicity,
                   current_state_doc, project, intake, dashboard_facing, test_results,
                   intent_proof, verification_plan, environment_preflight,
                   browser_verification, lifecycle, environment_preflight_error,
                   blocked, blocked_case, blocked_reason, consecutive_failures,
                   failure_history, gate_results, work_order
            FROM tickets WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage_error)?
        else {
            return Ok(None);
        };

        let events = self.load_events(id).await?;
        Ok(Some(row.into_ticket(events)?))
    }

    async fn list(&self) -> Result<Vec<Ticket>, StorageError> {
        let rows = sqlx::query_as::<_, TicketRow>(
            r#"
            SELECT id, title, status, created_at, updated_at, version,
                   openspec, openspec_change, approval, atomicity,
                   current_state_doc, project, intake, dashboard_facing, test_results,
                   intent_proof, verification_plan, environment_preflight,
                   browser_verification, lifecycle, environment_preflight_error,
                   blocked, blocked_case, blocked_reason, consecutive_failures,
                   failure_history, gate_results, work_order
            FROM tickets ORDER BY id
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        // One events query for the whole board instead of per-ticket loads.
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let event_rows = sqlx::query_as!(
            EventRow,
            "SELECT ticket_id, payload FROM ticket_events
             WHERE ticket_id = ANY($1) ORDER BY ticket_id, sequence",
            &ids,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        let mut events_by_ticket: HashMap<Uuid, Vec<DomainEvent>> = HashMap::new();
        for row in event_rows {
            let event: DomainEvent = from_json(row.payload, "event payload")?;
            events_by_ticket
                .entry(row.ticket_id)
                .or_default()
                .push(event);
        }

        rows.into_iter()
            .map(|row| {
                let events = events_by_ticket.remove(&row.id).unwrap_or_default();
                row.into_ticket(events)
            })
            .collect()
    }

    async fn max_work_order_in_project(
        &self,
        project: &str,
        include_unstamped: bool,
    ) -> Result<u64, StorageError> {
        // Project-scoped aggregate only: never materialize ticket rows or
        // their event histories just to allocate the next rank. NULL ranks
        // (legacy rows) are ignored by MAX, so COALESCE keeps the baseline 0.
        let max = sqlx::query_scalar::<_, Option<i64>>(
            "SELECT MAX(work_order) FROM tickets
             WHERE project = $1 OR ($2::bool AND project IS NULL)",
        )
        .bind(project)
        .bind(include_unstamped)
        .fetch_one(&self.pool)
        .await
        .map_err(storage_error)?;
        match max {
            None => Ok(0),
            Some(rank) => u64::try_from(rank).map_err(|_| {
                StorageError::Backend(format!("stored max work_order {rank} does not fit u64"))
            }),
        }
    }

    async fn earliest_unfinished_ticket_in_project(
        &self,
        project: &str,
        include_unstamped: bool,
    ) -> Result<Option<Ticket>, StorageError> {
        // Project-scoped, unfinished-only `LIMIT 1` id lookup: only the one
        // selected aggregate's row and events are loaded, never the board or
        // historical event trails. `COALESCE(work_order, 0)` mirrors
        // `Ticket::execution_order_key`, so legacy NULL ranks sort before
        // ranked work, then creation time and id break ties.
        let id = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM tickets
             WHERE status <> $3
               AND (project = $1 OR ($2::bool AND project IS NULL))
             ORDER BY COALESCE(work_order, 0) ASC, created_at ASC, id ASC
             LIMIT 1",
        )
        .bind(project)
        .bind(include_unstamped)
        .bind(status_name(Status::Done))
        .fetch_optional(&self.pool)
        .await
        .map_err(storage_error)?;
        match id {
            None => Ok(None),
            Some(id) => self.get(id).await,
        }
    }

    async fn active_unfinished_ticket_ids_in_project(
        &self,
        project: &str,
        include_unstamped: bool,
        limit: usize,
    ) -> Result<Vec<TicketId>, StorageError> {
        // Project-scoped ordered id window: only ids are selected, never the
        // board or any event histories. `COALESCE(work_order, 0)` mirrors
        // `Ticket::execution_order_key`, so legacy NULL ranks sort before
        // ranked work, then creation time and id break ties. `Done` and
        // `Blocked` are excluded so blocked tickets do not stall later work.
        let limit = i64::try_from(limit).map_err(|_| {
            StorageError::Backend(format!("active ticket limit {limit} does not fit i64"))
        })?;
        let ids = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM tickets
             WHERE status <> $3
               AND status <> $4
               AND (project = $1 OR ($2::bool AND project IS NULL))
             ORDER BY COALESCE(work_order, 0) ASC, created_at ASC, id ASC
             LIMIT $5",
        )
        .bind(project)
        .bind(include_unstamped)
        .bind(status_name(Status::Done))
        .bind(status_name(Status::Blocked))
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;
        Ok(ids)
    }

    async fn blocked_proposal_approval_ticket_ids_in_project(
        &self,
        project: &str,
        include_unstamped: bool,
    ) -> Result<Vec<TicketId>, StorageError> {
        let ids = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM tickets
             WHERE status = $3
               AND blocked_case = $4
               AND (project = $1 OR ($2::bool AND project IS NULL))
             ORDER BY COALESCE(work_order, 0) ASC, created_at ASC, id ASC",
        )
        .bind(project)
        .bind(include_unstamped)
        .bind(status_name(Status::Blocked))
        .bind(case_name(
            crate::escalation::EscalationCase::ProposalApproval,
        ))
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;
        Ok(ids)
    }

    async fn linked_change_ids_in_project(
        &self,
        project: &str,
        include_unstamped: bool,
    ) -> Result<Vec<String>, StorageError> {
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT openspec_change FROM tickets
             WHERE (project = $1 OR ($2::bool AND project IS NULL))
               AND openspec_change IS NOT NULL",
        )
        .bind(project)
        .bind(include_unstamped)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;
        Ok(rows)
    }
}

impl PgTicketRepository {
    async fn load_events(&self, ticket_id: TicketId) -> Result<Vec<DomainEvent>, StorageError> {
        let rows = sqlx::query_as!(
            EventRow,
            "SELECT ticket_id, payload FROM ticket_events
             WHERE ticket_id = $1 ORDER BY sequence",
            ticket_id,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        rows.into_iter()
            .map(|row| from_json(row.payload, "event payload"))
            .collect()
    }
}

#[derive(sqlx::FromRow)]
struct TicketRow {
    id: Uuid,
    title: String,
    status: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    version: i64,
    openspec: Option<Value>,
    openspec_change: Option<String>,
    approval: Option<Value>,
    atomicity: Option<Value>,
    current_state_doc: Option<String>,
    project: Option<String>,
    intake: Option<Value>,
    dashboard_facing: bool,
    test_results: Option<Value>,
    intent_proof: Option<Value>,
    verification_plan: Option<Value>,
    environment_preflight: Option<Value>,
    environment_preflight_error: Option<String>,
    browser_verification: Option<Value>,
    lifecycle: Option<Value>,
    blocked: Option<Value>,
    blocked_case: Option<String>,
    blocked_reason: Option<String>,
    consecutive_failures: i32,
    failure_history: Value,
    gate_results: Value,
    work_order: Option<i64>,
}

struct EventRow {
    ticket_id: Uuid,
    payload: Value,
}

impl TicketRow {
    fn into_ticket(self, events: Vec<DomainEvent>) -> Result<Ticket, StorageError> {
        let status = status_from_str(&self.status)?;
        let openspec: Option<OpenSpecLink> = from_optional_json(self.openspec, "openspec")?;
        extracted_matches(
            openspec.as_ref().map(|link| link.change_id.as_str()),
            self.openspec_change.as_deref(),
        )?;
        let approval: Option<HumanApproval> = from_optional_json(self.approval, "approval")?;
        let atomicity: Option<AtomicityVerdict> = from_optional_json(self.atomicity, "atomicity")?;
        let intake: Option<Intake> = from_optional_json(self.intake, "intake")?;
        let test_results: Option<TestResults> =
            from_optional_json(self.test_results, "test_results")?;
        let intent_proof: Option<IntentProofResult> =
            from_optional_json(self.intent_proof, "intent_proof")?;
        let verification_plan: Option<VerificationPlan> =
            from_optional_json(self.verification_plan, "verification_plan")?;
        let environment_preflight: Option<EnvironmentPreflight> =
            from_optional_json(self.environment_preflight, "environment_preflight")?;
        let browser_verification: Option<BrowserVerification> =
            from_optional_json(self.browser_verification, "browser_verification")?;
        let lifecycle: Option<LifecycleReport> = from_optional_json(self.lifecycle, "lifecycle")?;
        let blocked: Option<BlockInfo> = from_optional_json(self.blocked, "blocked")?;
        let blocked_case_reason = blocked
            .as_ref()
            .map(|info| (case_name(info.case), info.reason.as_str()));
        extracted_matches(
            blocked_case_reason.as_ref().map(|(case, _)| *case),
            self.blocked_case.as_deref(),
        )?;
        extracted_matches(
            blocked_case_reason.as_ref().map(|(_, reason)| *reason),
            self.blocked_reason.as_deref(),
        )?;
        let failure_history: Vec<FailureRecord> =
            from_json(self.failure_history, "failure_history")?;
        let gate_results: Vec<GateResult> = from_json(self.gate_results, "gate_results")?;

        let version = u64::try_from(self.version).map_err(|_| {
            StorageError::Backend(format!(
                "stored ticket version {} does not fit u64",
                self.version
            ))
        })?;
        Ok(Ticket::reassemble(
            self.id,
            self.title,
            status,
            self.created_at,
            self.updated_at,
            openspec,
            approval,
            atomicity,
            self.current_state_doc,
            self.project,
            self.work_order
                .map(|rank| {
                    u64::try_from(rank).map_err(|_| {
                        StorageError::Backend(format!(
                            "stored ticket work_order {rank} does not fit u64"
                        ))
                    })
                })
                .transpose()?,
            intake,
            self.dashboard_facing,
            test_results,
            intent_proof,
            verification_plan,
            environment_preflight,
            self.environment_preflight_error,
            browser_verification,
            lifecycle,
            blocked,
            u32::try_from(self.consecutive_failures).map_err(|_| {
                StorageError::Backend(format!(
                    "stored consecutive_failures {} does not fit u32",
                    self.consecutive_failures
                ))
            })?,
            version,
            failure_history,
            gate_results,
            events,
        ))
    }
}

/// The extracted columns are derived from their JSONB object at save time; a
/// disagreement means the row was written by something else and must not
/// surface as domain data.
fn extracted_matches(json: Option<&str>, column: Option<&str>) -> Result<(), StorageError> {
    if json == column {
        Ok(())
    } else {
        Err(StorageError::Serde(
            "extracted column disagrees with its JSONB object".to_string(),
        ))
    }
}

fn optional_json<T: Serialize>(
    value: Option<&T>,
    field: &'static str,
) -> Result<Option<Value>, StorageError> {
    value.map(|value| to_json(value, field)).transpose()
}

fn from_optional_json<T: DeserializeOwned>(
    value: Option<Value>,
    field: &'static str,
) -> Result<Option<T>, StorageError> {
    value.map(|value| from_json(value, field)).transpose()
}
