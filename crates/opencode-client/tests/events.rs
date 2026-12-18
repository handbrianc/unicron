//! Event stream tests: SSE parsing (buffered and incrementally streamed),
//! long-lived connections, clean shutdown, and error surfacing.

use std::time::Duration;

use futures_util::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use unicron_opencode_client::{ClientError, Event, OpenCodeClient};

const TIMEOUT: Duration = Duration::from_secs(5);

async fn next_event(stream: &mut unicron_opencode_client::EventStream) -> Event {
    let item = tokio::time::timeout(TIMEOUT, stream.next())
        .await
        .expect("event within timeout");
    item.expect("stream still open").expect("event decodes")
}

#[tokio::test]
async fn subscribe_parses_sse_frames_and_ignores_heartbeats() {
    let server = MockServer::start().await;
    // Frame shapes captured from the live server: server.connected has no
    // `created`; reasoning.delta carries created/location; a heartbeat comment
    // sits between frames.
    let body = concat!(
        "data: {\"id\":\"evt_1\",\"type\":\"server.connected\",\"data\":{\"stream\":\"abc\"}}\n\n",
        ": heartbeat\n\n",
        "data: {\"id\":\"evt_2\",\"created\":1796462399842.0,\"type\":\"session.reasoning.delta\",",
        "\"location\":{\"directory\":\"/w\"},\"data\":{\"sessionID\":\"ses_a\",",
        "\"assistantMessageID\":\"msg_1\",\"ordinal\":0,\"delta\":\"hi\"}}\n\n",
    );
    Mock::given(method("GET"))
        .and(path("/api/event"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .mount(&server)
        .await;

    let client = OpenCodeClient::new(&server.uri()).unwrap();
    let mut stream = client.subscribe().await.expect("subscribe");

    let first = next_event(&mut stream).await;
    assert_eq!(first.kind(), "server.connected");
    assert!(first.session_id().is_none());
    match &first {
        Event::Known(unicron_opencode_client::KnownEvent::ServerConnected(e)) => {
            assert_eq!(e.data.stream.as_deref(), Some("abc"));
        }
        other => panic!("expected typed server.connected, got {other:?}"),
    }

    let second = next_event(&mut stream).await;
    assert_eq!(second.kind(), "session.reasoning.delta");
    assert_eq!(second.session_id(), Some("ses_a"));
    match &second {
        Event::Known(unicron_opencode_client::KnownEvent::SessionReasoningDelta(e)) => {
            assert_eq!(e.data.delta, "hi");
            assert_eq!(e.envelope.created, Some(1796462399842.0));
            assert_eq!(
                e.envelope.location.as_ref().map(|l| l.directory.as_str()),
                Some("/w")
            );
        }
        other => panic!("expected typed reasoning delta, got {other:?}"),
    }

    // The heartbeat comment produced no item; the buffered body is exhausted,
    // so the server closing the stream ends it cleanly.
    let done = tokio::time::timeout(TIMEOUT, stream.next())
        .await
        .expect("stream end");
    assert!(done.is_none(), "stream should end after body: {done:?}");
}

#[tokio::test]
async fn decodes_tool_streaming_content_and_job_events() {
    use serde_json::json;
    use unicron_opencode_client::{Event, KnownEvent};

    let delta = Event::from(json!({
        "id": "evt_delta",
        "type": "session.tool.input.delta",
        "data": {"sessionID": "ses_a", "assistantMessageID": "msg_1", "id": "call_1", "delta": "{\"cmd\":"}
    }));
    assert_eq!(delta.kind(), "session.tool.input.delta");
    assert_eq!(delta.session_id(), Some("ses_a"));
    match delta {
        Event::Known(KnownEvent::SessionToolInputDelta(e)) => {
            assert_eq!(e.data.delta, "{\"cmd\":");
            assert_eq!(e.data.assistant_message_id, "msg_1");
            assert_eq!(e.data.id, "call_1");
        }
        other => panic!("expected typed tool input delta, got {other:?}"),
    }

    let durable = Event::from(json!({
        "id": "evt_durable",
        "type": "session.tool.durable",
        "data": {"sessionID": "ses_a", "assistantMessageID": "msg_1", "id": "call_1", "data": {"k": 1}}
    }));
    assert_eq!(durable.kind(), "session.tool.durable");
    assert_eq!(durable.session_id(), Some("ses_a"));
    assert!(matches!(
        durable,
        Event::Known(KnownEvent::SessionToolDurable(_))
    ));

    let content = Event::from(json!({
        "id": "evt_content",
        "type": "session.message.content.updated",
        "data": {
            "sessionID": "ses_a",
            "messageID": "msg_1",
            "content": [{"type": "text", "text": "hi"}, {"type": "future-part", "x": 1}]
        }
    }));
    assert_eq!(content.kind(), "session.message.content.updated");
    assert_eq!(content.session_id(), Some("ses_a"));
    match content {
        Event::Known(KnownEvent::SessionMessageContentUpdated(e)) => {
            assert_eq!(e.data.message_id, "msg_1");
            assert_eq!(e.data.content.len(), 2);
        }
        other => panic!("expected typed content update, got {other:?}"),
    }

    let job = Event::from(json!({
        "id": "evt_job",
        "type": "experimental.job.updated",
        "data": {
            "info": {
                "kind": "subagent",
                "id": "ses_child",
                "sessionID": "ses_parent",
                "status": "running",
                "childSessionID": "ses_child",
                "agent": "General",
                "description": "run child shell loop",
                "time": {"started": 1.0}
            }
        }
    }));
    assert_eq!(job.kind(), "experimental.job.updated");
    assert_eq!(job.session_id(), Some("ses_parent"));
    match job {
        Event::Known(KnownEvent::ExperimentalJobUpdated(e)) => {
            assert_eq!(e.data.info.kind, "subagent");
            assert_eq!(e.data.info.child_session_id.as_deref(), Some("ses_child"));
            assert_eq!(e.data.info.status, "running");
        }
        other => panic!("expected typed job update, got {other:?}"),
    }
}

#[tokio::test]
async fn subscribe_passes_unknown_event_kinds_through() {
    let server = MockServer::start().await;
    let body = "data: {\"id\":\"evt_9\",\"created\":1.0,\"type\":\"brand-new-future-kind\",\"data\":{\"sessionID\":\"ses_z\"}}\n\n";
    Mock::given(method("GET"))
        .and(path("/api/event"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .mount(&server)
        .await;

    let client = OpenCodeClient::new(&server.uri()).unwrap();
    let mut stream = client.subscribe().await.unwrap();
    let event = next_event(&mut stream).await;
    assert_eq!(event.kind(), "brand-new-future-kind");
    assert_eq!(event.session_id(), Some("ses_z"));
    assert!(matches!(event, Event::Unknown(_)));
}

#[tokio::test]
async fn subscribe_yields_error_item_for_malformed_frame_without_ending_stream() {
    let server = MockServer::start().await;
    let body = concat!(
        "data: {not json at all\n\n",
        "data: {\"id\":\"evt_ok\",\"type\":\"session.idle\",\"data\":{\"sessionID\":\"ses_a\"}}\n\n",
    );
    Mock::given(method("GET"))
        .and(path("/api/event"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .mount(&server)
        .await;

    let client = OpenCodeClient::new(&server.uri()).unwrap();
    let mut stream = client.subscribe().await.unwrap();

    let err = tokio::time::timeout(TIMEOUT, stream.next())
        .await
        .expect("malformed frame within timeout")
        .expect("stream open");
    assert!(
        matches!(err, Err(ClientError::Decode { .. })),
        "got {err:?}"
    );

    let good = next_event(&mut stream).await;
    assert_eq!(good.kind(), "session.idle");
}

#[tokio::test]
async fn subscribe_maps_non_200_to_status_error() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/event"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;

    let client = OpenCodeClient::new(&server.uri()).unwrap();
    let err = match client.subscribe().await {
        Ok(_) => panic!("500 on subscribe must error"),
        Err(err) => err,
    };
    assert_eq!(err.status(), Some(500));
}

/// Incrementally-streamed, long-lived SSE over a raw TCP socket; proves the
/// stream delivers frames as they arrive and shuts down cleanly on drop.
#[tokio::test]
async fn long_lived_stream_and_clean_shutdown_on_drop() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.expect("accept");
        // Read the request head.
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            let n = sock.read(&mut byte).await.expect("read request");
            assert!(n > 0, "client closed before sending request");
            head.push(byte[0]);
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        sock.write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n",
        )
        .await
        .expect("write response head");

        async fn write_chunk(
            sock: &mut tokio::net::TcpStream,
            frame: &[u8],
        ) -> std::io::Result<()> {
            sock.write_all(format!("{:x}\r\n", frame.len()).as_bytes())
                .await?;
            sock.write_all(frame).await?;
            sock.write_all(b"\r\n").await?;
            sock.flush().await
        }

        let frame_1 = b"data: {\"id\":\"evt_1\",\"type\":\"session.created\",\"data\":{\"sessionID\":\"ses_x\",\"projectID\":\"p\",\"location\":{\"directory\":\"/w\"},\"slug\":\"s\",\"version\":\"1\"}}\n\n";
        let frame_2 = b"data: {\"id\":\"evt_2\",\"type\":\"session.tool.called\",\"data\":{\"sessionID\":\"ses_x\",\"assistantMessageID\":\"msg_1\",\"id\":\"tool_1\",\"input\":{\"cmd\":\"ls\"},\"executed\":true}}\n\n";

        write_chunk(&mut sock, frame_1).await.expect("chunk 1");
        tokio::time::sleep(Duration::from_millis(50)).await;
        write_chunk(&mut sock, frame_2).await.expect("chunk 2");

        // Give the client time to receive both frames, then wait for it to
        // drop the stream: the connection must close (EOF or reset).
        tokio::time::sleep(Duration::from_millis(150)).await;
        let mut buf = [0u8; 64];
        match sock.read(&mut buf).await {
            Ok(0) => {} // clean FIN
            Ok(_) => panic!("unexpected data after shutdown"),
            Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset),
        }
    });

    let client = OpenCodeClient::new(&format!("http://{addr}")).unwrap();
    let mut stream = client.subscribe().await.expect("subscribe");

    let first = next_event(&mut stream).await;
    assert_eq!(first.kind(), "session.created");
    assert_eq!(first.session_id(), Some("ses_x"));

    let second = next_event(&mut stream).await;
    assert_eq!(second.kind(), "session.tool.called");
    match &second {
        Event::Known(unicron_opencode_client::KnownEvent::SessionToolCalled(e)) => {
            assert_eq!(e.data.id, "tool_1");
            assert!(e.data.executed);
        }
        other => panic!("expected typed tool.called, got {other:?}"),
    }

    // Clean shutdown: dropping the stream closes the HTTP connection.
    drop(stream);
    server.await.expect("server task asserts");
}

#[tokio::test]
async fn known_events_round_trip_through_serde() {
    // The envelope is flattened next to `data`; ensure serialize/decode agree.
    let event = Event::decode(concat!(
        "{\"id\":\"evt_1\",\"created\":10.0,\"type\":\"session.created\",\"durable\":",
        "{\"aggregateID\":\"ses_x\",\"seq\":1,\"version\":1},",
        "\"data\":{\"sessionID\":\"ses_x\",\"projectID\":\"p\",\"location\":{\"directory\":\"/w\"},",
        "\"slug\":\"s\",\"version\":\"1\",\"title\":\"t\",\"agent\":\"planner\"}}"
    ))
    .expect("decodes");
    let encoded = serde_json::to_string(&event).unwrap();
    let reparsed = Event::decode(&encoded).unwrap();
    assert_eq!(reparsed.kind(), "session.created");
    assert_eq!(reparsed.session_id(), Some("ses_x"));
    match &reparsed {
        Event::Known(unicron_opencode_client::KnownEvent::SessionCreated(e)) => {
            assert_eq!(e.envelope.id, "evt_1");
            assert_eq!(e.envelope.created, Some(10.0));
            assert_eq!(e.envelope.durable.as_ref().map(|d| d.seq), Some(1));
            assert_eq!(e.data.agent.as_deref(), Some("planner"));
        }
        other => panic!("expected session.created, got {other:?}"),
    }
}

#[tokio::test]
async fn session_status_retry_event_decodes() {
    let event = Event::decode(concat!(
        "{\"id\":\"evt_2\",\"created\":20.0,\"type\":\"session.status\",",
        "\"data\":{\"sessionID\":\"ses_x\",\"status\":{\"type\":\"retry\",\"attempt\":2,",
        "\"message\":\"rate limited\",\"next\":30.0}}}"
    ))
    .expect("decodes");
    match &event {
        Event::Known(unicron_opencode_client::KnownEvent::SessionStatus(e)) => {
            assert_eq!(e.data.session_id, "ses_x");
            match &e.data.status {
                unicron_opencode_client::SessionStatus::Retry {
                    attempt, message, ..
                } => {
                    assert_eq!(*attempt, 2);
                    assert_eq!(message, "rate limited");
                }
                other => panic!("expected retry status, got {other:?}"),
            }
        }
        other => panic!("expected session.status, got {other:?}"),
    }
}
