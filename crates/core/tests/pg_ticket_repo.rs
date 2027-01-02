//! Task 4.2: the ticket aggregate repository against real Postgres — ticket
//! lifecycle through the gates, escalation records, and the audit trail.
//! Scratch databases only.

#![cfg(feature = "postgres")]

mod pg_common;

use chrono::SubsecRound;
use sqlx::Row;
use unicron_core::gate::RuleBasedGateDecider;
use unicron_core::pg::PgTicketRepository;
use unicron_core::ports::TicketRepository;
use unicron_core::test_support::{
    CHANGE_ID, PROPOSAL_TEXT, failing_intent_proof, passing_intent_proof, walk_to,
};
use unicron_core::ticket::{
    BrowserVerification, BrowserVerificationStatus, Intake, SuiteResult, TestResults,
};
use unicron_core::{
    ActionOutcome, Actor, ActorRole, DomainEvent, Escalation, EscalationCase, GateKind, Status,
    Ticket, TicketId, advance, escalate, record_failure, resume,
};

/// Postgres TIMESTAMPTZ keeps microseconds; normalize the fixture so a
/// loaded aggregate can be compared for equality with the in-memory one.
fn microsecond_precision(ticket: &mut Ticket) {
    ticket.created_at = ticket.created_at.trunc_subsecs(6);
    ticket.updated_at = ticket.updated_at.trunc_subsecs(6);
    if let Some(approval) = ticket.approval.as_mut() {
        approval.approved_at = approval.approved_at.trunc_subsecs(6);
    }
    if let Some(verdict) = ticket.atomicity.as_mut() {
        verdict.decided_at = verdict.decided_at.trunc_subsecs(6);
    }
    if let Some(verification) = ticket.browser_verification.as_mut() {
        verification.recorded_at = verification.recorded_at.trunc_subsecs(6);
    }
    if let Some(blocked) = ticket.blocked.as_mut() {
        blocked.blocked_at = blocked.blocked_at.trunc_subsecs(6);
    }
    for record in &mut ticket.failure_history {
        record.at = record.at.trunc_subsecs(6);
    }
    for result in &mut ticket.gate_results {
        result.at = result.at.trunc_subsecs(6);
    }
    for event in &mut ticket.events {
        event.at = event.at.trunc_subsecs(6);
    }
}

fn proposal_ticket(title: &str) -> Ticket {
    let mut ticket = Ticket::for_openspec_change(title, CHANGE_ID, PROPOSAL_TEXT);
    if let Some(link) = ticket.openspec.as_mut() {
        link.supplemental_docs = vec!["notes.md".to_string()];
    }
    ticket
}

fn dor_ready_ticket(title: &str) -> Ticket {
    let mut ticket = proposal_ticket(title);
    ticket.approve_proposal("alice");
    ticket.record_atomicity(
        true,
        "one independently deliverable outcome",
        Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
    );
    ticket.write_current_state_doc("current state: auth is hand-rolled per page");
    ticket.attach_verification_plan(unicron_core::test_support::passing_verification_plan(false));
    ticket.attach_environment_preflight(unicron_core::test_support::passing_preflight());
    ticket
}

fn verifying_ticket(title: &str) -> Ticket {
    let mut ticket = dor_ready_ticket(title);
    walk_to(&mut ticket, Status::Verifying);
    ticket
}

fn passing_results(dashboard_facing: bool) -> TestResults {
    let suite = |summary: &str| SuiteResult {
        passed: true,
        summary: summary.to_string(),
        output_ref: Some("openspec/changes/add-login/evidence/verification.log".to_string()),
        status: unicron_core::SuiteStatus::Executed,
        evidence: vec!["tests/verification.rs".to_string()],
        residual_risk: None,
        browser_engine: None,
        browser_runner_evidence: None,
    };
    TestResults {
        unit: Some(suite("12 passed")),
        integration: Some(suite("5 passed")),
        host_e2e: None,
        e2e: dashboard_facing.then(|| suite("3 scenarios passed")),
        residual_risk: None,
    }
}

async fn setup(label: &str) -> Option<(pg_common::ScratchDb, sqlx::PgPool, PgTicketRepository)> {
    let (db, pool) = pg_common::ScratchDb::create(label).await?;
    unicron_core::pg::run_migrations(&pool)
        .await
        .expect("embedded migrations run in the scratch database");
    let repo = PgTicketRepository::new(pool.clone());
    Some((db, pool, repo))
}

async fn event_row_count(pool: &sqlx::PgPool, ticket_id: TicketId) -> i64 {
    sqlx::query("SELECT COUNT(*) AS count FROM ticket_events WHERE ticket_id = $1")
        .bind(ticket_id)
        .fetch_one(pool)
        .await
        .expect("count ticket_events")
        .get("count")
}

#[tokio::test]
async fn saved_ticket_round_trips_every_field() {
    let Some((db, pool, repo)) = setup("ticket_roundtrip").await else {
        return;
    };

    let mut ticket = verifying_ticket("Ship cookie login");
    ticket.dashboard_facing = true;
    // The project stamp (design D4): set at creation by the server, it
    // persists with the aggregate.
    ticket.project = Some("/projects/cookie-shop".to_string());
    ticket.attach_test_results(TestResults {
        integration: Some(SuiteResult {
            passed: false,
            summary: "2 failed".to_string(),
            output_ref: Some("openspec/changes/add-login/evidence/integration.log".to_string()),
            status: unicron_core::SuiteStatus::Executed,
            evidence: vec!["tests/integration.rs".to_string()],
            residual_risk: None,
            browser_engine: None,
            browser_runner_evidence: None,
        }),
        ..passing_results(true)
    });
    ticket.record_browser_verification(
        "alice",
        BrowserVerification {
            status: BrowserVerificationStatus::ManualSmokePassed,
            actor: "alice".to_string(),
            recorded_at: chrono::Utc::now(),
            summary: "checked login flow in Chromium".to_string(),
            evidence_path: Some("openspec/changes/add-login/evidence/manual-smoke.md".to_string()),
            waiver_reason: None,
        },
    );
    ticket.record_lifecycle(unicron_core::test_support::passing_lifecycle(CHANGE_ID));
    ticket.attach_intent_proof(failing_intent_proof(CHANGE_ID, "unit suite failed"));
    ticket.record_agent_action(
        Actor::agent(ActorRole::Verifier, "verifier-session"),
        "run test suites",
        ActionOutcome::Failed,
    );
    record_failure(
        &mut ticket,
        "definition of done refused: integration tests fail",
        vec!["session:verifier-session".to_string()],
        Actor::agent(ActorRole::Verifier, "verifier-session"),
    )
    .unwrap();
    escalate(
        &mut ticket,
        Escalation::new(EscalationCase::FailingTests, "required suites fail")
            .with_evidence(vec!["run://42".to_string()]),
        Actor::agent(ActorRole::Verifier, "verifier-session"),
    )
    .unwrap();

    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();
    let loaded = repo.get(ticket.id).await.unwrap().expect("ticket found");
    assert_eq!(
        loaded, ticket,
        "every aggregate field survives the round trip"
    );

    // Resume, complete, and round-trip the un-blocked, done state too.
    let mut ticket = loaded;
    resume(&mut ticket, Actor::human("carol")).unwrap();
    ticket.attach_test_results(passing_results(true));
    ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
    walk_to(&mut ticket, Status::PrivacyComplianceEngineer);
    advance(
        &mut ticket,
        Status::Done,
        Actor::agent(ActorRole::PrivacyComplianceEngineer, "privacy-session"),
        &RuleBasedGateDecider,
    )
    .expect("definition of done is met");
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();
    let loaded = repo.get(ticket.id).await.unwrap().expect("ticket found");
    assert_eq!(loaded, ticket);
    assert_eq!(loaded.status, Status::Done);
    assert!(loaded.blocked.is_none());
    assert!(
        loaded
            .intent_proof
            .as_ref()
            .is_some_and(|proof| proof.verified)
    );

    db.dispose(pool).await;
}

/// Guided intake (design D1): the creator's details and context persist with
/// the ticket, and a ticket created without intake (the CLI path today)
/// loads with none.
#[tokio::test]
async fn intake_round_trips_with_and_without_a_value() {
    let Some((db, pool, repo)) = setup("ticket_intake").await else {
        return;
    };

    let mut guided = Ticket::new("Ship cookie login");
    guided.intake = Intake::from_parts(
        Some("ship the cookie login".to_string()),
        vec!["keep the old URL working".to_string(), "   ".to_string()],
        vec!["login survives a restart".to_string()],
    );
    microsecond_precision(&mut guided);
    repo.save(&mut guided).await.unwrap();
    let loaded = repo.get(guided.id).await.unwrap().expect("ticket found");
    assert_eq!(
        loaded.intake, guided.intake,
        "intake survives the round trip"
    );
    assert_eq!(loaded, guided, "every other aggregate field does too");

    let mut bare = Ticket::new("bare idea");
    microsecond_precision(&mut bare);
    repo.save(&mut bare).await.unwrap();
    let loaded = repo.get(bare.id).await.unwrap().expect("ticket found");
    assert!(loaded.intake.is_none(), "no intake in, no intake out");
    assert_eq!(loaded.environment_preflight, None);
    assert_eq!(loaded.browser_verification, None);
    assert_eq!(loaded, bare);

    db.dispose(pool).await;
}

#[tokio::test]
async fn save_appends_only_the_new_audit_events() {
    let Some((db, pool, repo)) = setup("ticket_events").await else {
        return;
    };

    let mut ticket = Ticket::new("audit trail");
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();
    assert_eq!(event_row_count(&pool, ticket.id).await, 1);

    ticket.record_agent_action(
        Actor::agent(ActorRole::Implementer, "impl-session"),
        "start implementation",
        ActionOutcome::Succeeded,
    );
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();
    assert_eq!(event_row_count(&pool, ticket.id).await, 2);

    // Saving again without new events must not duplicate anything.
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();
    assert_eq!(event_row_count(&pool, ticket.id).await, 2);

    let loaded = repo.get(ticket.id).await.unwrap().unwrap();
    let sequences: Vec<u64> = loaded.events.iter().map(|event| event.sequence).collect();
    assert_eq!(sequences, vec![1, 2], "sequences stay gap-free");
    assert_eq!(loaded.events[1].actor.role, ActorRole::Implementer);
    assert_eq!(loaded.events[1].actor.name, "impl-session");

    db.dispose(pool).await;
}

#[tokio::test]
async fn ticket_lifecycle_persists_through_the_pipeline() {
    let Some((db, pool, repo)) = setup("ticket_lifecycle").await else {
        return;
    };

    let mut ticket = Ticket::new("Ship cookie login");
    ticket.attach_openspec(CHANGE_ID, PROPOSAL_TEXT, Vec::new());
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();

    // idea -> ux_researcher: proposal gate; then the lifecycle statuses to
    // proposed, a human approval and the gatekeeper's DoR inputs; then the
    // lifecycle to verifying and finally done through privacy compliance.
    ticket.record_agent_action(
        Actor::agent(ActorRole::Planner, "planner-session"),
        "draft proposal",
        ActionOutcome::Succeeded,
    );
    advance(
        &mut ticket,
        Status::UxResearcher,
        Actor::agent(ActorRole::Planner, "planner-session"),
        &RuleBasedGateDecider,
    )
    .expect("proposal is linked");
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();
    assert_eq!(
        repo.get(ticket.id).await.unwrap().unwrap().status,
        Status::UxResearcher
    );
    walk_to(&mut ticket, Status::Proposed);

    ticket.approve_proposal("alice");
    ticket.record_atomicity(
        true,
        "one independently deliverable outcome",
        Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
    );
    ticket.write_current_state_doc("current state: auth is hand-rolled per page");
    ticket.attach_verification_plan(unicron_core::test_support::passing_verification_plan(false));
    ticket.attach_environment_preflight(unicron_core::test_support::passing_preflight());
    ticket.record_agent_action(
        Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
        "prepare definition of ready",
        ActionOutcome::Succeeded,
    );
    advance(
        &mut ticket,
        Status::Ready,
        Actor::human("alice"),
        &RuleBasedGateDecider,
    )
    .unwrap();
    advance(
        &mut ticket,
        Status::Implementing,
        Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
        &RuleBasedGateDecider,
    )
    .expect("definition of ready is met");
    ticket.record_agent_action(
        Actor::agent(ActorRole::Implementer, "implementer-session"),
        "start implementation",
        ActionOutcome::Succeeded,
    );
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();

    ticket.record_agent_action(
        Actor::agent(ActorRole::Implementer, "implementer-session"),
        "implement the change",
        ActionOutcome::Succeeded,
    );
    walk_to(&mut ticket, Status::Verifying);
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();

    ticket.attach_test_results(passing_results(false));
    ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
    ticket.record_lifecycle(unicron_core::test_support::passing_lifecycle(CHANGE_ID));
    ticket.record_agent_action(
        Actor::agent(ActorRole::Verifier, "verifier-session"),
        "run test suites",
        ActionOutcome::Succeeded,
    );
    walk_to(&mut ticket, Status::PrivacyComplianceEngineer);
    advance(
        &mut ticket,
        Status::Done,
        Actor::agent(ActorRole::PrivacyComplianceEngineer, "privacy-session"),
        &RuleBasedGateDecider,
    )
    .expect("definition of done is met");
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();

    let loaded = repo.get(ticket.id).await.unwrap().unwrap();
    assert_eq!(loaded, ticket);
    assert_eq!(loaded.status, Status::Done);

    // All three gates are recorded with their verdicts.
    let gates: Vec<(GateKind, bool)> = loaded
        .gate_results
        .iter()
        .map(|result| (result.gate, result.approved))
        .collect();
    assert_eq!(
        gates,
        vec![
            (GateKind::Proposal, true),
            (GateKind::DefinitionOfReady, true),
            (GateKind::DefinitionOfDone, true),
        ]
    );

    // Agent activity is auditable per ticket: roles in order, outcomes kept.
    let activity: Vec<&DomainEvent> = loaded.agent_activity().collect();
    let roles: Vec<ActorRole> = activity.iter().map(|event| event.actor.role).collect();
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

    // The audit table holds every event, and the extracted agent-action
    // columns answer the "who acted, when, with what result" query.
    assert_eq!(
        event_row_count(&pool, ticket.id).await,
        loaded.events.len() as i64
    );
    let agent_actions = sqlx::query(
        "SELECT role, action, outcome, sequence FROM ticket_events
         WHERE ticket_id = $1 AND event = 'agent_action' ORDER BY sequence",
    )
    .bind(ticket.id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(agent_actions.len(), 5);
    assert_eq!(agent_actions[0].get::<String, _>("role"), "planner");
    assert_eq!(
        agent_actions[0].get::<String, _>("action"),
        "draft proposal"
    );
    assert_eq!(agent_actions[0].get::<String, _>("outcome"), "succeeded");

    // Every event maps onto its NATS subject after the round trip.
    assert!(loaded.events.iter().all(|event| {
        event.subject() == format!("factory.ticket.{}.{}", ticket.id, event.kind.name())
    }));

    db.dispose(pool).await;
}

#[tokio::test]
async fn escalation_records_persist_across_resume() {
    let Some((db, pool, repo)) = setup("ticket_escalations").await else {
        return;
    };
    let escalations = unicron_core::pg::PgEscalationStore::new(pool.clone());
    use unicron_core::EscalationStore as _;

    let mut ticket = verifying_ticket("Ship cookie login");
    record_failure(
        &mut ticket,
        "implementer crashed",
        vec!["session:impl-1".to_string()],
        Actor::agent(ActorRole::Implementer, "impl-1"),
    )
    .unwrap();
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();

    // Escalate to blocked with case, reason, and evidence, then reload.
    escalate(
        &mut ticket,
        Escalation::new(EscalationCase::FailingTests, "integration suite fails")
            .with_evidence(vec!["run://42".to_string()]),
        Actor::agent(ActorRole::Verifier, "verifier-session"),
    )
    .unwrap();
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();

    let blocked = repo.get(ticket.id).await.unwrap().unwrap();
    assert_eq!(blocked.status, Status::Blocked);
    let info = blocked.blocked.as_ref().expect("block info persisted");
    assert_eq!(info.case, EscalationCase::FailingTests);
    assert_eq!(info.reason, "integration suite fails");
    assert_eq!(info.evidence, vec!["run://42".to_string()]);
    assert_eq!(info.prior_status, Status::Verifying);
    assert_eq!(blocked.consecutive_failures, 1);
    assert_eq!(blocked.failure_history.len(), 1);

    // The blocked case/reason are queryable from the extracted columns.
    let row = sqlx::query("SELECT blocked_case, blocked_reason FROM tickets WHERE id = $1")
        .bind(ticket.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row.get::<String, _>("blocked_case"), "failing_tests");
    assert_eq!(
        row.get::<String, _>("blocked_reason"),
        "integration suite fails"
    );

    // The escalation history is recorded separately and survives the resume.
    escalations
        .record(
            ticket.id,
            &Escalation::new(EscalationCase::FailingTests, "integration suite fails")
                .with_evidence(vec!["run://42".to_string()]),
        )
        .await
        .unwrap();
    let history = escalations.list_for_ticket(ticket.id).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].case, EscalationCase::FailingTests);
    assert_eq!(history[0].evidence, vec!["run://42".to_string()]);

    // A human resumes: prior status, counter reset, history kept.
    let mut ticket = blocked;
    resume(&mut ticket, Actor::human("carol")).unwrap();
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();
    let resumed = repo.get(ticket.id).await.unwrap().unwrap();
    assert_eq!(resumed.status, Status::Verifying);
    assert!(resumed.blocked.is_none());
    assert_eq!(resumed.consecutive_failures, 0);
    assert_eq!(resumed.failure_history.len(), 1);
    assert_eq!(
        escalations.list_for_ticket(ticket.id).await.unwrap().len(),
        1,
        "the escalation history outlives the resume"
    );

    // Recording an escalation for an unknown ticket is refused (foreign key).
    let result = escalations
        .record(
            Ticket::new("ghost").id,
            &Escalation::new(EscalationCase::FailingTests, "nobody home"),
        )
        .await;
    assert!(matches!(
        result,
        Err(unicron_core::StorageError::Backend(_))
    ));

    db.dispose(pool).await;
}

#[tokio::test]
async fn list_returns_tickets_ordered_by_id() {
    let Some((db, pool, repo)) = setup("ticket_list").await else {
        return;
    };

    let mut first = Ticket::new("first");
    let mut second = proposal_ticket("second");
    let mut third = verifying_ticket("third");
    for ticket in [&mut first, &mut second, &mut third] {
        repo.save(ticket).await.unwrap();
    }

    let listed = repo.list().await.unwrap();
    let mut ids: Vec<TicketId> = listed.iter().map(|ticket| ticket.id).collect();
    assert_eq!(ids.len(), 3);
    ids.sort();
    assert_eq!(
        listed.iter().map(|ticket| ticket.id).collect::<Vec<_>>(),
        ids,
        "board order is by id (uuid v7: creation order)"
    );
    assert_eq!(listed[0].title, "first");
    assert_eq!(listed[2].status, Status::Verifying);

    db.dispose(pool).await;
}

#[tokio::test]
async fn loading_an_unknown_ticket_is_none() {
    let Some((db, pool, repo)) = setup("ticket_missing").await else {
        return;
    };

    assert!(repo.get(Ticket::new("ghost").id).await.unwrap().is_none());
    assert!(repo.list().await.unwrap().is_empty());

    db.dispose(pool).await;
}

#[tokio::test]
async fn a_stale_writer_is_refused_and_reapplies_on_the_fresh_aggregate() {
    let Some((db, pool, repo)) = setup("ticket_cas").await else {
        return;
    };

    let mut ticket = Ticket::new("contended");
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();
    assert_eq!(ticket.version, 1, "the first save stores version 1");

    // A second writer loads the same aggregate...
    let mut stale = repo.get(ticket.id).await.unwrap().unwrap();
    assert_eq!(stale.version, 1);
    let stale_loaded_events = stale.events.len();
    // ...while the first writer appends an event and saves again.
    ticket.record_agent_action(
        Actor::agent(ActorRole::Implementer, "impl-session"),
        "implement change",
        ActionOutcome::Succeeded,
    );
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();
    assert_eq!(ticket.version, 2);

    // The stale writer appends its own event and saves: refused with a
    // conflict, nothing was overwritten (design D2).
    stale.record_agent_action(
        Actor::agent(ActorRole::Human, "human"),
        "block ticket",
        ActionOutcome::Succeeded,
    );
    let error = repo.save(&mut stale).await.expect_err("refused");
    assert!(
        matches!(error, unicron_core::StorageError::Conflict(_)),
        "{error:?}"
    );
    let loaded = repo.get(ticket.id).await.unwrap().unwrap();
    assert_eq!(loaded, ticket, "the concurrent save survived untouched");

    // Re-applying on the fresh aggregate (design D2): the stale writer's
    // new events append renumbered at the fresh sequence numbers.
    let mut fresh = repo.get(ticket.id).await.unwrap().unwrap();
    let replayed = stale.events[stale_loaded_events..].to_vec();
    fresh.append_replayed(replayed);
    microsecond_precision(&mut fresh);
    repo.save(&mut fresh).await.unwrap();

    let loaded = repo.get(ticket.id).await.unwrap().unwrap();
    let sequences: Vec<u64> = loaded.events.iter().map(|event| event.sequence).collect();
    let expected: Vec<u64> = (1..=loaded.events.len() as u64).collect();
    assert_eq!(sequences, expected, "the audit trail stays gap-free");
    assert_eq!(loaded.version, 3);
    assert_eq!(
        loaded.events.last().unwrap().actor.role,
        ActorRole::Human,
        "the re-applied event is recorded once"
    );
    assert_eq!(event_row_count(&pool, ticket.id).await, 3);

    db.dispose(pool).await;
}

#[tokio::test]
async fn a_stale_writer_cannot_overwrite_a_concurrent_block() {
    let Some((db, pool, repo)) = setup("ticket_midstep_block").await else {
        return;
    };

    let mut ticket = verifying_ticket("Ship cookie login");
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();

    // The runner's snapshot: loaded before the human acts.
    let mut snapshot = repo.get(ticket.id).await.unwrap().unwrap();

    // A human blocks the ticket while the step runs.
    let mut human_view = repo.get(ticket.id).await.unwrap().unwrap();
    escalate(
        &mut human_view,
        Escalation::new(EscalationCase::FailingTests, "human blocked the ticket")
            .with_evidence(vec!["board".to_string()]),
        Actor::human("carol"),
    )
    .unwrap();
    microsecond_precision(&mut human_view);
    repo.save(&mut human_view).await.unwrap();
    let human_events = human_view.events.len();

    // The runner's save must not overwrite the human's decision (design D2).
    snapshot.record_agent_action(
        Actor::agent(ActorRole::Implementer, "impl-session"),
        "implement change",
        ActionOutcome::Succeeded,
    );
    let error = repo.save(&mut snapshot).await.expect_err("refused");
    assert!(
        matches!(error, unicron_core::StorageError::Conflict(_)),
        "{error:?}"
    );

    let loaded = repo.get(ticket.id).await.unwrap().unwrap();
    assert_eq!(loaded.status, Status::Blocked, "the human block survives");
    assert!(loaded.blocked.is_some());
    assert_eq!(
        loaded.events.len(),
        human_events,
        "the refused save recorded nothing beyond the human's own events"
    );

    db.dispose(pool).await;
}

#[tokio::test]
async fn save_refuses_events_the_append_filter_would_drop() {
    let Some((db, pool, repo)) = setup("ticket_dropped_events").await else {
        return;
    };

    let mut ticket = Ticket::new("dropped");
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();

    // A row written outside the port (or by a writer that bypassed the
    // aggregate) puts the stored trail ahead of the incoming list.
    sqlx::query(
        "INSERT INTO ticket_events
            (ticket_id, sequence, ts, role, actor_name, event, action, outcome, payload)
         VALUES ($1, 2, $2, 'system', 'outside', 'agent_action', NULL, NULL, '{}')",
    )
    .bind(ticket.id)
    .bind(chrono::Utc::now())
    .execute(&pool)
    .await
    .expect("outside event inserted");

    let error = repo.save(&mut ticket).await.expect_err("refused");
    assert!(
        matches!(error, unicron_core::StorageError::Conflict(_)),
        "{error:?}"
    );
    assert!(
        error.to_string().contains("run ahead"),
        "the refusal names the divergence: {error}"
    );

    db.dispose(pool).await;
}

#[tokio::test]
async fn save_rejects_a_broken_audit_trail() {
    let Some((db, pool, repo)) = setup("ticket_gappy").await else {
        return;
    };

    let mut ticket = Ticket::new("gappy");
    ticket.record_agent_action(
        Actor::agent(ActorRole::Implementer, "impl-session"),
        "implement change",
        ActionOutcome::Succeeded,
    );
    // A renumbering bug (e.g. an unrenumbered re-apply) must be refused —
    // the append filter would silently drop the duplicate-sequence event.
    ticket.events[0].sequence = 9;
    let error = repo.save(&mut ticket).await.expect_err("refused");
    assert!(
        error.to_string().contains("gap-free"),
        "the refusal names the invariant: {error}"
    );

    db.dispose(pool).await;
}

/// `reassemble` asserts the loaded trail is gap-free and 1-based (design
/// D4); a trail corrupted outside the port must surface, not load.
#[cfg(debug_assertions)]
#[tokio::test]
async fn loading_a_corrupted_audit_trail_asserts() {
    let Some((db, pool, repo)) = setup("ticket_corrupted_trail").await else {
        return;
    };

    let mut ticket = Ticket::new("corrupted");
    microsecond_precision(&mut ticket);
    repo.save(&mut ticket).await.unwrap();
    // Corrupt the stored trail directly (the event payload carries the
    // sequence the aggregate reassembles from): it jumps to 5.
    sqlx::query("UPDATE ticket_events SET payload = jsonb_set(payload, '{sequence}', '5')")
        .execute(&pool)
        .await
        .expect("corrupted the trail");

    let result = tokio::spawn(async move { repo.get(ticket.id).await }).await;
    db.dispose(pool).await;

    let panic = result.expect_err("loading the corrupted trail must panic");
    let payload = panic.into_panic();
    let message = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("");
    assert!(message.contains("gap-free"), "unexpected panic: {message}");
}

/// Project-scoped rank and linked-change-id queries ignore other projects
/// and legacy rows unless `include_unstamped` asks for them.
#[tokio::test]
async fn project_scoped_rank_and_link_queries_filter_correctly() {
    let Some((db, _pool, repo)) = setup("ticket_scoped_reads").await else {
        return;
    };

    let mut project_a = proposal_ticket("project a ranked");
    project_a.project = Some("/projects/a".to_string());
    project_a.work_order = Some(7);
    microsecond_precision(&mut project_a);
    repo.save(&mut project_a).await.unwrap();

    let mut project_b = proposal_ticket("project b ranked");
    project_b.project = Some("/projects/b".to_string());
    project_b.work_order = Some(99);
    microsecond_precision(&mut project_b);
    repo.save(&mut project_b).await.unwrap();

    assert_eq!(
        repo.max_work_order_in_project("/projects/a", false)
            .await
            .unwrap(),
        7
    );
    assert_eq!(
        repo.max_work_order_in_project("/projects/missing", false)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        repo.linked_change_ids_in_project("/projects/a", false)
            .await
            .unwrap(),
        vec![CHANGE_ID.to_string()]
    );
    assert!(
        repo.linked_change_ids_in_project("/projects/missing", false)
            .await
            .unwrap()
            .is_empty()
    );

    db.dispose(_pool).await;
}

/// The earliest-unfinished query filters by project and unfinished status
/// (`Done` excluded, `Blocked` included), orders legacy NULL ranks before
/// ranked work and breaks ties by creation time then id, and loads the one
/// selected aggregate with its own events.
#[tokio::test]
async fn earliest_unfinished_ticket_in_project_orders_and_scopes_legacy_rows() {
    let Some((db, _pool, repo)) = setup("ticket_earliest_unfinished").await else {
        return;
    };
    let base = chrono::Utc::now().trunc_subsecs(6);
    let at = |seconds: i64| base - chrono::Duration::seconds(seconds);

    let save = |title: &str,
                project: Option<&str>,
                work_order: Option<u64>,
                status: Status,
                created_at: chrono::DateTime<chrono::Utc>|
     -> Ticket {
        let mut ticket = Ticket::new(title);
        ticket.project = project.map(str::to_string);
        ticket.work_order = work_order;
        ticket.status = status;
        ticket.created_at = created_at;
        ticket.updated_at = created_at;
        microsecond_precision(&mut ticket);
        ticket
    };

    // Project A: an older Done legacy row must not win; the blocked legacy row
    // stays unfinished; the newer legacy row loses to the earlier legacy row;
    // the earlier-created ranked row still follows both legacy rows.
    let mut done_legacy = save(
        "project a done legacy",
        Some("/projects/a"),
        None,
        Status::Done,
        at(30),
    );
    let mut legacy_earlier = save(
        "project a legacy earlier",
        Some("/projects/a"),
        None,
        Status::Idea,
        at(20),
    );
    let mut blocked_legacy = save(
        "project a blocked legacy",
        Some("/projects/a"),
        None,
        Status::Blocked,
        at(15),
    );
    let mut legacy_newer = save(
        "project a legacy newer",
        Some("/projects/a"),
        None,
        Status::Idea,
        at(10),
    );
    let mut ranked = save(
        "project a ranked",
        Some("/projects/a"),
        Some(2),
        Status::Idea,
        at(50),
    );
    let mut other_project = save(
        "project b legacy",
        Some("/projects/b"),
        None,
        Status::Idea,
        at(100),
    );
    let mut unstamped = save("unstamped legacy", None, None, Status::Idea, at(200));
    // Same project, same rank, same creation time: id ascending breaks the tie.
    let mut tie_a = save("tie a", Some("/projects/tie"), None, Status::Idea, at(5));
    let mut tie_b = save("tie b", Some("/projects/tie"), None, Status::Idea, at(5));
    let expected_tie = if tie_a.id < tie_b.id {
        tie_a.id
    } else {
        tie_b.id
    };

    for ticket in [
        &mut done_legacy,
        &mut legacy_earlier,
        &mut blocked_legacy,
        &mut legacy_newer,
        &mut ranked,
        &mut other_project,
        &mut unstamped,
        &mut tie_a,
        &mut tie_b,
    ] {
        repo.save(ticket).await.unwrap();
    }

    let earliest = repo
        .earliest_unfinished_ticket_in_project("/projects/a", false)
        .await
        .unwrap()
        .expect("project a has unfinished work");
    assert_eq!(
        earliest, legacy_earlier,
        "the selected aggregate round-trips with its own events only"
    );
    assert_eq!(
        repo.earliest_unfinished_ticket_in_project("/projects/a", true)
            .await
            .unwrap()
            .expect("unstamped legacy row belongs to the boot project")
            .id,
        unstamped.id
    );
    assert_eq!(
        repo.earliest_unfinished_ticket_in_project("/projects/b", false)
            .await
            .unwrap()
            .expect("project b has unfinished work")
            .id,
        other_project.id
    );
    assert_eq!(
        repo.earliest_unfinished_ticket_in_project("/projects/tie", false)
            .await
            .unwrap()
            .expect("tie project has unfinished work")
            .id,
        expected_tie
    );

    // Completing the earliest row advances to the next unfinished row, first
    // the Blocked legacy ticket and then the remaining legacy row.
    for (completed, expected_next) in [
        (legacy_earlier.id, blocked_legacy.id),
        (blocked_legacy.id, legacy_newer.id),
        (legacy_newer.id, ranked.id),
    ] {
        let mut ticket = repo.get(completed).await.unwrap().unwrap();
        ticket.status = Status::Done;
        repo.save(&mut ticket).await.unwrap();
        assert_eq!(
            repo.earliest_unfinished_ticket_in_project("/projects/a", false)
                .await
                .unwrap()
                .expect("next unfinished ticket remains")
                .id,
            expected_next
        );
    }

    // Once every ticket in the project is Done the query returns none.
    let mut ticket = repo.get(ranked.id).await.unwrap().unwrap();
    ticket.status = Status::Done;
    repo.save(&mut ticket).await.unwrap();
    assert!(
        repo.earliest_unfinished_ticket_in_project("/projects/a", false)
            .await
            .unwrap()
            .is_none(),
        "Done tickets are not unfinished"
    );

    db.dispose(_pool).await;
}

/// The active-ticket window selects only unfinished, non-blocked ticket ids
/// for one project, in deterministic execution order (legacy NULL ranks
/// before ranked work, then creation time and id), capped by the requested
/// limit, with `include_unstamped` controlling legacy rows that belong to the
/// boot project. Done and Blocked tickets never occupy window slots.
#[tokio::test]
async fn active_unfinished_window_excludes_done_and_blocked() {
    let Some((db, _pool, repo)) = setup("ticket_active_window").await else {
        return;
    };
    let base = chrono::Utc::now().trunc_subsecs(6);
    let at = |seconds: i64| base - chrono::Duration::seconds(seconds);

    let save = |title: &str,
                project: Option<&str>,
                work_order: Option<u64>,
                status: Status,
                created_at: chrono::DateTime<chrono::Utc>|
     -> Ticket {
        let mut ticket = Ticket::new(title);
        ticket.project = project.map(str::to_string);
        ticket.work_order = work_order;
        ticket.status = status;
        ticket.created_at = created_at;
        ticket.updated_at = created_at;
        microsecond_precision(&mut ticket);
        ticket
    };

    let mut done = save(
        "project a done",
        Some("/projects/a"),
        Some(0),
        Status::Done,
        at(60),
    );
    let mut blocked = save(
        "project a blocked",
        Some("/projects/a"),
        Some(1),
        Status::Blocked,
        at(55),
    );
    let mut legacy_earlier = save(
        "project a legacy earlier",
        Some("/projects/a"),
        None,
        Status::Idea,
        at(30),
    );
    let mut legacy_later = save(
        "project a legacy later",
        Some("/projects/a"),
        None,
        Status::Idea,
        at(20),
    );
    let mut blocked_legacy = save(
        "project a blocked legacy",
        Some("/projects/a"),
        None,
        Status::Blocked,
        at(10),
    );
    let mut ranked_two = save(
        "project a ranked two",
        Some("/projects/a"),
        Some(2),
        Status::Idea,
        at(40),
    );
    let mut ranked_three = save(
        "project a ranked three",
        Some("/projects/a"),
        Some(3),
        Status::UxResearcher,
        at(5),
    );
    let mut ranked_four = save(
        "project a ranked four",
        Some("/projects/a"),
        Some(4),
        Status::Proposed,
        at(4),
    );
    let mut other_project = save(
        "project b legacy",
        Some("/projects/b"),
        None,
        Status::Idea,
        at(2),
    );
    let mut unstamped = save("unstamped legacy", None, None, Status::Idea, at(100));

    for ticket in [
        &mut done,
        &mut blocked,
        &mut legacy_earlier,
        &mut legacy_later,
        &mut blocked_legacy,
        &mut ranked_two,
        &mut ranked_three,
        &mut ranked_four,
        &mut other_project,
        &mut unstamped,
    ] {
        repo.save(ticket).await.unwrap();
    }

    assert_eq!(
        repo.active_unfinished_ticket_ids_in_project("/projects/a", false, 3)
            .await
            .unwrap(),
        vec![legacy_earlier.id, legacy_later.id, ranked_two.id],
        "first three non-Done/non-Blocked tickets in work order"
    );
    assert_eq!(
        repo.active_unfinished_ticket_ids_in_project("/projects/a", false, 1)
            .await
            .unwrap(),
        vec![legacy_earlier.id],
        "limit truncates the ordered window"
    );
    assert_eq!(
        repo.active_unfinished_ticket_ids_in_project("/projects/a", false, 10)
            .await
            .unwrap(),
        vec![
            legacy_earlier.id,
            legacy_later.id,
            ranked_two.id,
            ranked_three.id,
            ranked_four.id,
        ],
        "Done and Blocked rows are excluded and blocked tickets do not stall later work"
    );
    assert_eq!(
        repo.active_unfinished_ticket_ids_in_project("/projects/a", true, 2)
            .await
            .unwrap(),
        vec![unstamped.id, legacy_earlier.id],
        "include_unstamped includes legacy NULL-project rows in work order"
    );
    assert_eq!(
        repo.active_unfinished_ticket_ids_in_project("/projects/b", false, 3)
            .await
            .unwrap(),
        vec![other_project.id],
        "the window is project-scoped"
    );
    assert!(
        repo.active_unfinished_ticket_ids_in_project("/projects/missing", false, 3)
            .await
            .unwrap()
            .is_empty(),
        "an empty project has an empty active window"
    );

    // Blocking a currently active ticket removes it from the window so the
    // next unfinished ticket moves into the slot.
    let mut later = repo.get(ranked_two.id).await.unwrap().unwrap();
    later.status = Status::Blocked;
    repo.save(&mut later).await.unwrap();
    assert_eq!(
        repo.active_unfinished_ticket_ids_in_project("/projects/a", false, 3)
            .await
            .unwrap(),
        vec![legacy_earlier.id, legacy_later.id, ranked_three.id],
        "a blocked active ticket frees its slot for the next unfinished ticket"
    );

    db.dispose(_pool).await;
}
