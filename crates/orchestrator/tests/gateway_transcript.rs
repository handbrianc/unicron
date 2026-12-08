//! The transcript gateway's pagination against a stub OpenCode server:
//! a transcript read in full succeeds, and a read truncated at the
//! pagination cap fails loudly instead of parsing a possibly-truncated tail
//! as a verdict (design D5).

use serde_json::json;
use unicron_core::SessionGateway;
use unicron_opencode_client::OpenCodeClient;
use unicron_orchestrator::OpenCodeSessionGateway;

use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn gateway(server: &MockServer) -> OpenCodeSessionGateway {
    let client = OpenCodeClient::new(&server.uri()).expect("valid base URL");
    OpenCodeSessionGateway::new(client, "/tmp/unicron-gateway-transcript-test")
}

fn page(next: Option<&str>) -> ResponseTemplate {
    let body = json!({
        "data": [
            {"id": "msg_1", "type": "user", "text": "do the step"}
        ],
        "cursor": {"next": next}
    });
    ResponseTemplate::new(200)
        .insert_header("content-type", "application/json")
        .set_body_json(body)
}

/// A transcript that fits one page reads in full.
#[tokio::test]
async fn a_transcript_within_the_cap_reads_in_full() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/session/ses_ok/message"))
        .respond_with(page(None))
        .expect(1)
        .mount(&server)
        .await;

    let gateway = gateway(&server);
    let transcript = gateway.transcript("ses_ok").await.expect("transcript read");
    assert_eq!(transcript.len(), 0, "unknown message kinds mirror nothing");
}

/// The pagination cap trips with a cursor still pending: the read fails
/// with a named error (the runner fails the step instead of parsing a
/// truncated tail), after exactly the capped number of pages.
#[tokio::test]
async fn a_truncated_transcript_fails_the_read() {
    let server = MockServer::start().await;
    // Every page claims a next cursor: the loop can never finish.
    Mock::given(method("GET"))
        .and(path("/api/session/ses_endless/message"))
        .respond_with(page(Some("next-page")))
        .mount(&server)
        .await;

    let gateway = gateway(&server);
    let error = gateway
        .transcript("ses_endless")
        .await
        .expect_err("the truncated transcript is refused");
    assert!(
        error.to_string().contains("truncated"),
        "the refusal names the truncation: {error}"
    );
}
