//! Live session-gateway smoke test against a real OpenCode server (task 6.2).
//!
//! Ignored by default so CI and parallel lanes never drive real sessions:
//!
//! ```text
//! cargo test -p unicron-orchestrator --test live_gateway -- --ignored --nocapture
//! ```
//!
//! Budget: creates exactly ONE clearly-named session and deletes it before
//! asserting, mirroring the client crate's live smoke hygiene. Requires the
//! unicron role agents (`unicron init`) to exist on the live server, since
//! the gateway applies the role's agent definition at session creation.
//!
//! Configuration (all optional):
//! - `OPENCODE_BASE_URL` — server base URL (default `http://localhost:4096`)
//! - `OPENCODE_USERNAME` — basic-auth user (default `opencode`)
//! - `OPENCODE_SERVER_PASSWORD` / `OPENCODE_PASSWORD` — basic-auth password

use std::time::Duration;

use unicron_core::{ActorRole, GatewayError, SessionGateway, SessionRequest};
use unicron_opencode_client::OpenCodeClient;
use unicron_orchestrator::OpenCodeSessionGateway;

const TIMEOUT: Duration = Duration::from_secs(30);

fn live_gateway() -> OpenCodeSessionGateway {
    let base =
        std::env::var("OPENCODE_BASE_URL").unwrap_or_else(|_| "http://localhost:4096".into());
    let mut client = OpenCodeClient::new(&base).expect("valid base URL");
    let password = std::env::var("OPENCODE_SERVER_PASSWORD")
        .or_else(|_| std::env::var("OPENCODE_PASSWORD"))
        .ok();
    if let Some(password) = password {
        let username = std::env::var("OPENCODE_USERNAME").unwrap_or_else(|_| "opencode".into());
        client = client.with_basic_auth(username, password);
    }
    OpenCodeSessionGateway::new(client, "/tmp/unicron-live-gateway-smoke")
}

#[tokio::test]
#[ignore = "touches a live OpenCode server and drives one real session; run explicitly with --ignored"]
async fn live_gateway_opens_prompts_transcribes_and_closes() {
    let gateway = live_gateway();

    // Open: one clearly-named session for the planner role.
    let request = SessionRequest {
        ticket_id: uuid::Uuid::new_v4(),
        role: ActorRole::Planner,
        model: None, // the server's default model
        instructions: Some("Live gateway smoke test; answer briefly.".to_string()),
    };
    let handle = tokio::time::timeout(TIMEOUT, gateway.open(request))
        .await
        .expect("open within timeout")
        .expect("session opens with the role agent");
    println!("live session: {}", handle.session_id);

    // Prompt: accepted (the returned user message proves delivery).
    tokio::time::timeout(
        TIMEOUT,
        gateway.send_prompt(
            &handle.session_id,
            "Reply with the single word OK, then a final line `unicron-verdict: ok`.".to_string(),
        ),
    )
    .await
    .expect("prompt within timeout")
    .expect("prompt accepted");

    // Transcript: decodes (content may lag the run; the shape is the point).
    let transcript = tokio::time::timeout(TIMEOUT, gateway.transcript(&handle.session_id))
        .await
        .expect("transcript within timeout")
        .expect("transcript decodes");
    println!(
        "live transcript: {} entries, speakers {:?}",
        transcript.len(),
        transcript
            .iter()
            .map(|entry| entry.speaker.clone())
            .collect::<Vec<_>>()
    );

    // Close: the session is deleted; post-delete reads are SessionNotFound.
    tokio::time::timeout(TIMEOUT, gateway.close(&handle.session_id))
        .await
        .expect("close within timeout")
        .expect("session deleted");
    let after = gateway.transcript(&handle.session_id).await;
    assert!(
        matches!(after, Err(GatewayError::SessionNotFound(_))),
        "transcript after delete should be SessionNotFound, got {after:?}"
    );
    println!("live gateway smoke: OK");
}
