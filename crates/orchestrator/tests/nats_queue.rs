//! Work-queue integration tests against a live NATS JetStream (task 6.1).
//!
//! The tests share one broker, so each scopes its consumer to a unique
//! durable name and an exact ticket filter (`factory.ticket.<uuid>.trigger.<role>`)
//! instead of purging the stream — consumers are independent cursors, so
//! acks never interfere across tests or runs.

mod common;

use common::{nats_available, nats_url, until};
use unicron_core::{ActorRole, Status, WorkQueue, WorkTrigger};
use unicron_orchestrator::{NatsWorkQueue, STREAM_NAME, trigger_subject};

fn planner_trigger(ticket_id: unicron_core::TicketId) -> WorkTrigger {
    WorkTrigger::for_status(ticket_id, Status::Idea)
}

#[tokio::test]
async fn delivers_and_acks_triggers() {
    if !nats_available().await {
        return;
    }
    let ticket_id = uuid::Uuid::new_v4();
    let durable = format!("test-delivery-{}", common::unique_suffix());
    let queue = NatsWorkQueue::connect_scoped(
        &nats_url(),
        STREAM_NAME,
        &durable,
        &format!("factory.ticket.{ticket_id}.trigger.planner"),
    )
    .await
    .expect("queue connects");

    // An empty consumer polls to an immediate, clean `None`.
    assert!(queue.receive().await.expect("empty poll").is_none());

    let trigger = planner_trigger(ticket_id);
    queue
        .publish(trigger)
        .await
        .expect("publish is acked by the server");

    let received = queue
        .receive()
        .await
        .expect("fetch")
        .expect("trigger delivered");
    assert_eq!(received.ticket_id, ticket_id);
    assert_eq!(received.status, Status::Idea);
    assert_eq!(received.role, Some(ActorRole::Planner));

    // Receive transfers ownership (the port's pop semantics): the trigger is
    // acked, nothing is pending, and nothing is redelivered.
    until(|| async {
        let info = queue.consumer_info().await.expect("consumer info");
        info.num_pending == 0 && info.num_ack_pending == 0
    })
    .await;
    assert!(queue.receive().await.expect("drained").is_none());
}

#[tokio::test]
async fn malformed_payloads_are_terminated_not_redelivered() {
    if !nats_available().await {
        return;
    }
    let ticket_id = uuid::Uuid::new_v4();
    let subject = format!("factory.ticket.{ticket_id}.trigger.planner");
    let durable = format!("test-poison-{}", common::unique_suffix());
    let queue = NatsWorkQueue::connect_scoped(&nats_url(), STREAM_NAME, &durable, &subject)
        .await
        .expect("queue connects");

    // Publish a poison pill straight onto the trigger subject.
    let client = async_nats::connect(&nats_url())
        .await
        .expect("plain connect");
    let jetstream = async_nats::jetstream::new(client);
    jetstream
        .publish(subject.clone(), "{not a trigger".into())
        .await
        .expect("publish")
        .await
        .expect("publish ack");

    // The malformed payload is quarantined (terminated), not redelivered:
    // the poll stays empty and the consumer drains.
    assert!(queue.receive().await.expect("poll").is_none());
    until(|| async {
        let info = queue.consumer_info().await.expect("consumer info");
        info.num_pending == 0 && info.num_ack_pending == 0
    })
    .await;
    assert!(queue.receive().await.expect("still drained").is_none());
}

#[tokio::test]
async fn durable_consumer_resumes_after_reconnect() {
    if !nats_available().await {
        return;
    }
    let ticket_id = uuid::Uuid::new_v4();
    let durable = format!("test-resume-{}", common::unique_suffix());
    let filter = format!("factory.ticket.{ticket_id}.trigger.implementer");

    let queue = NatsWorkQueue::connect_scoped(&nats_url(), STREAM_NAME, &durable, &filter)
        .await
        .expect("queue connects");
    queue
        .publish(WorkTrigger::for_status(ticket_id, Status::Implementing))
        .await
        .expect("publish");
    drop(queue); // the orchestrator "crashes"

    // The durable cursor survives the reconnect: the undelivered trigger is
    // still waiting (durable resume, spec).
    let revived = NatsWorkQueue::connect_scoped(&nats_url(), STREAM_NAME, &durable, &filter)
        .await
        .expect("reconnect");
    until(|| async {
        revived
            .consumer_info()
            .await
            .expect("consumer info")
            .num_pending
            == 1
    })
    .await;
    let received = revived
        .receive()
        .await
        .expect("fetch")
        .expect("resumed trigger");
    assert_eq!(received.ticket_id, ticket_id);
    assert_eq!(received.status, Status::Implementing);
    assert!(revived.receive().await.expect("drained").is_none());
}

#[tokio::test]
async fn roles_only_receive_their_own_triggers() {
    if !nats_available().await {
        return;
    }
    // Keep test consumers isolated from production durable cursors.
    let planner_ticket = uuid::Uuid::new_v4();
    let planner = NatsWorkQueue::connect_scoped(
        &nats_url(),
        STREAM_NAME,
        &format!("test-planner-{}", common::unique_suffix()),
        &format!("factory.ticket.{planner_ticket}.trigger.planner"),
    )
    .await
    .expect("planner queue");
    let implementer_ticket = uuid::Uuid::new_v4();
    let implementer = NatsWorkQueue::connect_scoped(
        &nats_url(),
        STREAM_NAME,
        &format!("test-implementer-{}", common::unique_suffix()),
        &format!("factory.ticket.{implementer_ticket}.trigger.implementer"),
    )
    .await
    .expect("implementer queue");

    planner
        .publish(planner_trigger(planner_ticket))
        .await
        .expect("planner publish");
    implementer
        .publish(WorkTrigger::for_status(
            implementer_ticket,
            Status::Implementing,
        ))
        .await
        .expect("implementer publish");

    // Drain the shared durables: everything either role receives must be
    // addressed to it, and each must find its own trigger. Leftovers from
    // earlier runs (or other tests' messages matching the wildcard) may sit
    // ahead of ours, so keep polling until the deadline.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut planner_received = Vec::new();
    while !planner_received.contains(&planner_ticket) && tokio::time::Instant::now() < deadline {
        match planner.receive().await.expect("planner fetch") {
            Some(trigger) => {
                assert_eq!(
                    trigger.role,
                    Some(ActorRole::Planner),
                    "planner received a foreign trigger: {trigger:?}"
                );
                planner_received.push(trigger.ticket_id);
            }
            None => break,
        }
    }
    assert!(
        planner_received.contains(&planner_ticket),
        "planner never received its trigger; got {planner_received:?}"
    );

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut implementer_received = Vec::new();
    while !implementer_received.contains(&implementer_ticket)
        && tokio::time::Instant::now() < deadline
    {
        match implementer.receive().await.expect("implementer fetch") {
            Some(trigger) => {
                assert_eq!(
                    trigger.role,
                    Some(ActorRole::Implementer),
                    "implementer received a foreign trigger: {trigger:?}"
                );
                implementer_received.push(trigger.ticket_id);
            }
            None => break,
        }
    }
    assert!(
        implementer_received.contains(&implementer_ticket),
        "implementer never received its trigger; got {implementer_received:?}"
    );
}

#[tokio::test]
async fn trigger_subjects_reach_their_role_filter() {
    if !nats_available().await {
        return;
    }
    // End-to-end through the real subject scheme: a trigger published on
    // `factory.ticket.<id>.trigger.<role>` lands in the role's consumer.
    let ticket_id = uuid::Uuid::new_v4();
    let verifier = NatsWorkQueue::connect_scoped(
        &nats_url(),
        STREAM_NAME,
        &format!("test-verifier-{}", common::unique_suffix()),
        &format!("factory.ticket.{ticket_id}.trigger.verifier"),
    )
    .await
    .expect("verifier queue");
    let subject = trigger_subject(&WorkTrigger::for_status(ticket_id, Status::Verifying));
    assert_eq!(
        subject,
        format!("factory.ticket.{ticket_id}.trigger.verifier")
    );

    let client = async_nats::connect(&nats_url())
        .await
        .expect("plain connect");
    let jetstream = async_nats::jetstream::new(client);
    let trigger = WorkTrigger::for_status(ticket_id, Status::Verifying);
    jetstream
        .publish(
            subject,
            serde_json::to_vec(&trigger).expect("serialize").into(),
        )
        .await
        .expect("publish")
        .await
        .expect("publish ack");

    let received = verifier.receive().await.expect("fetch").expect("trigger");
    assert_eq!(received.ticket_id, ticket_id);
    assert_eq!(received.role, Some(ActorRole::Verifier));
}
