//! Orchestrator end-to-end integration tests over a live NATS JetStream:
//! escalation driven through the queue (task 6.3) and board event fan-out
//! observed by a plain NATS subscriber (task 6.4).
//!
//! The runner runs against the real queue (NATS JetStream durable pull
//! consumer) but the in-memory ticket repository and a stub session gateway —
//! no real LLM sessions are driven here.

mod common;

use common::{nats_available, nats_url, until};
use futures_util::StreamExt;
use unicron_config::{DefaultsConfig, ProjectConfig, RolesConfig};
use unicron_core::{
    Actor, ActorRole, DomainEvent, EscalationCase, EventKind, Status, Ticket, TicketRepository,
    WorkQueue, WorkTrigger,
};
use unicron_orchestrator::{
    CollectorFanout, NatsEventFanout, NatsWorkQueue, RoleRunner, RunnerOptions, STREAM_NAME,
    StubSessionGateway, VERDICT_PREFIX,
};

fn models() -> unicron_orchestrator::RoleModels {
    let config = unicron_config::Config {
        project: ProjectConfig {
            path: Some("/tmp/factory".into()),
        },
        defaults: DefaultsConfig {
            model: Some("test-provider/test-model".into()),
            selection_model: None,
        },
        roles: RolesConfig::default(),
        ..unicron_config::Config::default()
    };
    unicron_orchestrator::RoleModels::from_config(&config).expect("models resolve")
}

/// A fixture ticket at `implementing` (DoR met, current-state doc written).
fn implementing_ticket() -> Ticket {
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
    ticket.attach_verification_plan(unicron_core::test_support::passing_verification_plan(false));
    ticket.attach_environment_preflight(unicron_core::test_support::passing_preflight());
    let mut status = ticket.status;
    while status != Status::Implementing {
        let next = status.next_status().expect("fixture pipeline");
        unicron_core::advance(
            &mut ticket,
            next,
            Actor::system(),
            &unicron_core::RuleBasedGateDecider,
        )
        .expect("fixture passes every gate");
        status = next;
    }
    ticket
}

fn assistant_verdict(verdict: &str) -> unicron_core::TranscriptEntry {
    unicron_core::TranscriptEntry {
        speaker: "assistant".to_string(),
        content: format!("{VERDICT_PREFIX} {verdict}"),
        at: unicron_core::time::now(),
        model: None,
        previous_model: None,
        tools: Vec::new(),
    }
}

#[tokio::test]
async fn escalation_over_the_queue_reaches_blocked() {
    if !nats_available().await {
        return;
    }
    let repo = unicron_core::memory::InMemoryTicketRepository::new();
    let mut ticket = implementing_ticket();
    let ticket_id = ticket.id;
    repo.save(&mut ticket).await.expect("save");

    let durable = format!("test-escalate-{}", common::unique_suffix());
    let queue = NatsWorkQueue::connect_scoped(
        &nats_url(),
        STREAM_NAME,
        &durable,
        &format!("factory.ticket.{ticket_id}.trigger.implementer"),
    )
    .await
    .expect("queue connects");

    let gateway = StubSessionGateway::new();
    gateway.set_transcript(vec![assistant_verdict("failed: build broke on step 2")]);
    let fanout = CollectorFanout::new();

    let runner = RoleRunner::new(
        queue,
        repo,
        gateway,
        fanout,
        models(),
        RunnerOptions {
            failure_threshold: 2,
            ..RunnerOptions::default()
        },
    );

    // threshold + 1 failing triggers: two failures stay unescalated, the
    // third crosses the repeatedly-failing-loop threshold.
    for _ in 0..3 {
        runner
            .queue()
            .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
            .await
            .expect("publish");
    }
    let processed = runner.run_until_idle(10).await.expect("run");
    assert_eq!(processed, 3, "every trigger was consumed");

    let saved = runner
        .repo()
        .get(ticket_id)
        .await
        .expect("get")
        .expect("ticket");
    assert_eq!(saved.status, Status::Blocked);
    let blocked = saved.blocked.as_ref().expect("escalated");
    assert_eq!(blocked.case, EscalationCase::RepeatedlyFailingLoop);
    assert!(
        blocked.reason.contains("3 consecutive"),
        "{}",
        blocked.reason
    );
    assert_eq!(saved.consecutive_failures, 3);
    assert!(
        saved.failure_history.iter().all(|record| record
            .evidence
            .iter()
            .any(|link| link.starts_with("session:"))),
        "every failure links its session: {:?}",
        saved.failure_history
    );

    // The queue is drained and a blocked ticket delegates nothing.
    assert!(runner.queue().receive().await.expect("drained").is_none());
    // The escalation reached the fan-out collector too.
    assert!(runner.fanout().events().iter().any(|event| matches!(
        event.kind,
        EventKind::Escalated {
            case: EscalationCase::RepeatedlyFailingLoop,
            ..
        }
    )));
}

#[tokio::test]
async fn status_changes_fan_out_to_a_plain_nats_subscriber() {
    if !nats_available().await {
        return;
    }
    let repo = unicron_core::memory::InMemoryTicketRepository::new();
    let mut ticket = implementing_ticket();
    let ticket_id = ticket.id;
    repo.save(&mut ticket).await.expect("save");

    let queue = NatsWorkQueue::connect_scoped(
        &nats_url(),
        STREAM_NAME,
        &format!("test-fanout-{}", common::unique_suffix()),
        &format!("factory.ticket.{ticket_id}.trigger.implementer"),
    )
    .await
    .expect("implementer queue");
    let next_queue = NatsWorkQueue::connect_scoped(
        &nats_url(),
        STREAM_NAME,
        &format!("test-fanout-v-{}", common::unique_suffix()),
        &format!("factory.ticket.{ticket_id}.trigger.frontend_engineer"),
    )
    .await
    .expect("frontend engineer queue");

    // The board-side observer: a PLAIN NATS subscriber (no JetStream).
    let observer = async_nats::connect(&nats_url())
        .await
        .expect("observer connect");
    let mut events = observer
        .subscribe(format!("factory.ticket.{ticket_id}.>"))
        .await
        .expect("subscribe");

    let runner = RoleRunner::new(
        queue,
        repo,
        StubSessionGateway::new(), // no transcript -> verdict Completed
        NatsEventFanout::connect(&nats_url())
            .await
            .expect("fanout connect"),
        models(),
        RunnerOptions::default(),
    );
    runner
        .queue()
        .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
        .await
        .expect("publish");
    runner.run_until_idle(4).await.expect("run");

    // The step completed: the board advanced to the next lifecycle status
    // and the frontend engineer was delegated a fresh trigger on the queue.
    let saved = runner
        .repo()
        .get(ticket_id)
        .await
        .expect("get")
        .expect("ticket");
    assert_eq!(saved.status, Status::FrontendEngineer);
    let delegated = next_queue
        .receive()
        .await
        .expect("fetch")
        .expect("delegated trigger");
    assert_eq!(delegated.ticket_id, ticket_id);
    assert_eq!(delegated.status, Status::FrontendEngineer);
    assert_eq!(delegated.role, Some(ActorRole::FrontendEngineer));

    // The observer sees the status change on its design-D2 subject, payload
    // = the domain event (trigger messages on the same wildcard are skipped).
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "status_changed never reached the plain subscriber"
        );
        let message = tokio::time::timeout(std::time::Duration::from_secs(2), events.next())
            .await
            .expect("event within timeout")
            .expect("stream open");
        let Ok(event) = serde_json::from_slice::<DomainEvent>(&message.payload) else {
            continue; // a work trigger, not a domain event
        };
        if matches!(
            event.kind,
            EventKind::StatusChanged {
                from: Status::Implementing,
                to: Status::FrontendEngineer,
            }
        ) {
            assert_eq!(
                event.subject(),
                format!("factory.ticket.{ticket_id}.status_changed")
            );
            break;
        }
    }
}

#[tokio::test]
async fn a_completed_step_delegates_and_fans_out_over_the_queue() {
    if !nats_available().await {
        return;
    }
    let repo = unicron_core::memory::InMemoryTicketRepository::new();
    let mut ticket = implementing_ticket();
    let ticket_id = ticket.id;
    repo.save(&mut ticket).await.expect("save");

    let queue = NatsWorkQueue::connect_scoped(
        &nats_url(),
        STREAM_NAME,
        &format!("test-delegate-{}", common::unique_suffix()),
        &format!("factory.ticket.{ticket_id}.trigger.implementer"),
    )
    .await
    .expect("queue connects");
    // DeliverPolicy::New consumers only see messages published after their
    // creation, so the next role's consumer is up before the run delegates.
    let next_role = NatsWorkQueue::connect_scoped(
        &nats_url(),
        STREAM_NAME,
        &format!("test-delegate-v-{}", common::unique_suffix()),
        &format!("factory.ticket.{ticket_id}.trigger.frontend_engineer"),
    )
    .await
    .expect("frontend engineer queue");

    let runner = RoleRunner::new(
        queue,
        repo,
        StubSessionGateway::new(),
        CollectorFanout::new(),
        models(),
        RunnerOptions::default(),
    );
    runner
        .queue()
        .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
        .await
        .expect("publish");
    runner.run_until_idle(4).await.expect("run");

    // The delegation trigger went through the real JetStream subject scheme:
    // it is durably captured in the stream (retrievable through a consumer
    // for the frontend engineer role) — the broker-side proof of "agents
    // delegate".
    until(|| async { next_role.consumer_info().await.expect("info").num_pending == 1 }).await;
    let delegated = next_role
        .receive()
        .await
        .expect("fetch")
        .expect("delegated");
    assert_eq!(delegated.status, Status::FrontendEngineer);
    assert_eq!(delegated.role, Some(ActorRole::FrontendEngineer));

    // The step's audit trail was fanned out event by event.
    let names: Vec<_> = runner
        .fanout()
        .events()
        .iter()
        .map(|event| event.kind.name())
        .collect();
    assert!(names.contains(&"agent_action"), "{names:?}");
    assert!(names.contains(&"status_changed"), "{names:?}");
}
