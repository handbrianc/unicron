//! Integration tests for every client endpoint against a stub OpenCode server
//! (wiremock), including error paths: non-success statuses and decode failures.

use std::time::Duration;

use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use unicron_opencode_client::{
    ClientError, CreateSessionRequest, MessageListQuery, ModelRef, OpenCodeClient, PromptRequest,
    RunCommandRequest, SessionListQuery, SessionMessage,
};

const TIMEOUT: Duration = Duration::from_secs(5);

async fn stub() -> (MockServer, OpenCodeClient) {
    let server = MockServer::start().await;
    let client = OpenCodeClient::new(&server.uri()).unwrap();
    (server, client)
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

/// A `Session.Info` shaped exactly like live responses.
fn session_info(id: &str, title: &str) -> Value {
    json!({
        "id": id,
        "projectID": "proj_test",
        "cost": 0,
        "tokens": {"input": 10, "output": 5, "reasoning": 2, "cache": {"read": 0, "write": 0}},
        "time": {"created": 1796462158450.0, "updated": 1796462374595.0, "busy": 1796462158577.0},
        "location": {"directory": "/tmp/work"},
        "title": title,
        "agent": "planner",
        "model": {"id": "test-model", "providerID": "test-provider", "variant": "default"}
    })
}

#[tokio::test]
async fn create_session_decodes_real_shape() {
    let (server, client) = stub().await;
    Mock::given(method("POST"))
        .and(path("/api/session"))
        .and(body_partial_json(
            json!({"title": "my ticket", "agent": "planner"}),
        ))
        .respond_with(ok(json!({"data": session_info("ses_new", "my ticket")})))
        .mount(&server)
        .await;

    let request = CreateSessionRequest::new("my ticket").with_agent("planner");
    let session = tokio::time::timeout(TIMEOUT, client.create_session(&request))
        .await
        .expect("create_session within timeout")
        .expect("create_session ok");

    assert_eq!(session.id, "ses_new");
    assert_eq!(session.title.as_deref(), Some("my ticket"));
    assert_eq!(session.agent.as_deref(), Some("planner"));
    assert_eq!(session.project_id, "proj_test");
    assert_eq!(session.time.created, 1796462158450.0);
    assert_eq!(session.location.directory, "/tmp/work");
}

#[tokio::test]
async fn create_session_sends_only_set_fields() {
    let (server, client) = stub().await;
    // additionalProperties: false — an empty body must be exactly `{}`.
    Mock::given(method("POST"))
        .and(path("/api/session"))
        .respond_with(ok(json!({"data": session_info("ses_new", "t")})))
        .mount(&server)
        .await;

    client
        .create_session(&CreateSessionRequest::default())
        .await
        .expect("create with empty body");

    let requests = server.received_requests().await.expect("recorded requests");
    assert_eq!(requests.len(), 1);
    let body = String::from_utf8(requests[0].body.clone()).unwrap();
    assert_eq!(body, "{}");
}

#[tokio::test]
async fn create_session_maps_error_status_with_body() {
    let (server, client) = stub().await;
    Mock::given(method("POST"))
        .and(path("/api/session"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "_tag": "InvalidRequestError",
            "message": "agent not found"
        })))
        .mount(&server)
        .await;

    let err = client
        .create_session(&CreateSessionRequest::new("t"))
        .await
        .expect_err("400 must error");
    match err {
        ClientError::Status { status, body } => {
            assert_eq!(status, 400);
            assert!(body.contains("agent not found"), "body: {body}");
        }
        other => panic!("expected Status, got {other:?}"),
    }
}

#[tokio::test]
async fn create_session_maps_decode_failure() {
    let (server, client) = stub().await;
    Mock::given(method("POST"))
        .and(path("/api/session"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>gateway error</html>"))
        .mount(&server)
        .await;

    let err = client
        .create_session(&CreateSessionRequest::new("t"))
        .await
        .expect_err("non-JSON 200 must error");
    assert!(matches!(err, ClientError::Decode { .. }), "got {err:?}");
}

#[tokio::test]
async fn list_sessions_decodes_page_and_cursor() {
    let (server, client) = stub().await;
    Mock::given(method("GET"))
        .and(path("/api/session"))
        .and(query_param("limit", "2"))
        .and(query_param("order", "desc"))
        .respond_with(ok(json!({
            "data": [session_info("ses_a", "a"), session_info("ses_b", "b")],
            "cursor": {"previous": null, "next": "cursor-1"}
        })))
        .mount(&server)
        .await;

    let query = SessionListQuery {
        limit: Some(2),
        order: Some(unicron_opencode_client::ListOrder::Desc),
        ..Default::default()
    };
    let page = client.list_sessions(&query).await.expect("list sessions");
    assert_eq!(page.data.len(), 2);
    assert_eq!(page.data[0].id, "ses_a");
    assert_eq!(page.cursor.next.as_deref(), Some("cursor-1"));
    assert!(page.cursor.previous.is_none());
}

#[tokio::test]
async fn list_active_sessions_decodes_map() {
    let (server, client) = stub().await;
    Mock::given(method("GET"))
        .and(path("/api/session/active"))
        .respond_with(ok(json!({
            "data": {"ses_a": {"type": "running"}, "ses_b": {"type": "running"}}
        })))
        .mount(&server)
        .await;

    let active = client
        .list_active_sessions()
        .await
        .expect("active sessions");
    assert_eq!(active.len(), 2);
    assert_eq!(
        active["ses_a"].kind,
        unicron_opencode_client::SessionActiveKind::Running
    );
}

#[tokio::test]
async fn get_session_404_surfaces_status() {
    let (server, client) = stub().await;
    Mock::given(method("GET"))
        .and(path("/api/session/ses_missing"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({
            "_tag": "SessionNotFoundError",
            "message": "Session not found"
        })))
        .mount(&server)
        .await;

    let err = client.get_session("ses_missing").await.expect_err("404");
    assert_eq!(err.status(), Some(404));
    match err {
        ClientError::Status { body, .. } => assert!(body.contains("Session not found")),
        other => panic!("expected Status, got {other:?}"),
    }
}

#[tokio::test]
async fn get_session_decodes_live_shape() {
    let (server, client) = stub().await;
    Mock::given(method("GET"))
        .and(path("/api/session/ses_a"))
        .respond_with(ok(json!({"data": session_info("ses_a", "a")})))
        .mount(&server)
        .await;

    let session = client.get_session("ses_a").await.expect("get session");
    assert_eq!(session.id, "ses_a");
    assert_eq!(session.tokens.input, 10.0);
    assert_eq!(session.tokens.cache.read, 0.0);
}

#[tokio::test]
async fn delete_session_204_and_404() {
    let (server, client) = stub().await;
    Mock::given(method("DELETE"))
        .and(path("/api/session/ses_gone"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/api/session/ses_missing"))
        .respond_with(ResponseTemplate::new(404).set_body_string("not found"))
        .mount(&server)
        .await;

    client
        .delete_session("ses_gone")
        .await
        .expect("204 deletes cleanly");
    let err = client.delete_session("ses_missing").await.expect_err("404");
    assert_eq!(err.status(), Some(404));
}

#[tokio::test]
async fn prompt_sends_body_and_decodes_inbox_user() {
    let (server, client) = stub().await;
    Mock::given(method("POST"))
        .and(path("/api/session/ses_a/prompt"))
        .and(body_partial_json(json!({"text": "implement ticket 5.1"})))
        .respond_with(ok(json!({"data": {
            "id": "msg_inbox",
            "sessionID": "ses_a",
            "time": {"created": 1796462400000.0},
            "type": "user",
            "payload": {"text": "implement ticket 5.1"},
            "delivery": "steer"
        }})))
        .mount(&server)
        .await;

    let response = client
        .prompt("ses_a", &PromptRequest::new("implement ticket 5.1"))
        .await
        .expect("prompt ok");
    assert_eq!(response.id, "msg_inbox");
    assert_eq!(response.session_id, "ses_a");
    assert_eq!(response.delivery, unicron_opencode_client::Delivery::Steer);
    assert_eq!(response.payload.text, "implement ticket 5.1");
}

#[tokio::test]
async fn prompt_error_paths() {
    let (server, client) = stub().await;
    Mock::given(method("POST"))
        .and(path("/api/session/ses_conflict/prompt"))
        .respond_with(ResponseTemplate::new(409).set_body_string("conflict"))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/session/ses_broken/prompt"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;

    let err = client
        .prompt("ses_conflict", &PromptRequest::new("hi"))
        .await
        .expect_err("409");
    assert_eq!(err.status(), Some(409));
    let err = client
        .prompt("ses_broken", &PromptRequest::new("hi"))
        .await
        .expect_err("500");
    assert_eq!(err.status(), Some(500));
}

#[tokio::test]
async fn run_command_posts_name_and_text_and_maps_errors() {
    let (server, client) = stub().await;
    Mock::given(method("POST"))
        .and(path("/api/session/ses_a/command"))
        .and(body_partial_json(json!({"name": "init", "text": ""})))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/session/ses_missing/command"))
        .respond_with(ResponseTemplate::new(404).set_body_string("not found"))
        .mount(&server)
        .await;

    client
        .run_command("ses_a", &RunCommandRequest::new("init", ""))
        .await
        .expect("204 command ok");
    let err = client
        .run_command("ses_missing", &RunCommandRequest::new("init", ""))
        .await
        .expect_err("404");
    assert_eq!(err.status(), Some(404));
}

#[tokio::test]
async fn switch_agent_204_and_404() {
    let (server, client) = stub().await;
    Mock::given(method("POST"))
        .and(path("/api/session/ses_a/agent"))
        .and(body_partial_json(json!({"agent": "implementer"})))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/session/ses_missing/agent"))
        .respond_with(ResponseTemplate::new(404).set_body_string("not found"))
        .mount(&server)
        .await;

    client
        .switch_agent("ses_a", "implementer")
        .await
        .expect("switch agent ok");
    let err = client
        .switch_agent("ses_missing", "implementer")
        .await
        .expect_err("404");
    assert_eq!(err.status(), Some(404));
}

#[tokio::test]
async fn switch_model_posts_model_body_with_and_without_variant() {
    let (server, client) = stub().await;
    Mock::given(method("POST"))
        .and(path("/api/session/ses_a/model"))
        .and(body_partial_json(json!({
            "model": {
                "id": "deepseek-ai/DeepSeek-V4-Flash",
                "providerID": "litellm",
                "variant": "low"
            }
        })))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/session/ses_plain/model"))
        .and(body_partial_json(json!({
            "model": {"id": "claude-sonnet-4", "providerID": "anthropic"}
        })))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;

    let with_variant = ModelRef {
        id: "deepseek-ai/DeepSeek-V4-Flash".into(),
        provider_id: "litellm".into(),
        variant: Some("low".into()),
    };
    client
        .switch_model("ses_a", &with_variant)
        .await
        .expect("204 switch with variant");

    let without_variant = ModelRef {
        id: "claude-sonnet-4".into(),
        provider_id: "anthropic".into(),
        variant: None,
    };
    client
        .switch_model("ses_plain", &without_variant)
        .await
        .expect("204 switch without variant");

    let requests = server.received_requests().await.expect("recorded");
    assert_eq!(requests.len(), 2);
    let first: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(
        first,
        json!({
            "model": {
                "id": "deepseek-ai/DeepSeek-V4-Flash",
                "providerID": "litellm",
                "variant": "low"
            }
        })
    );
    let second: Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!(
        second,
        json!({
            "model": {"id": "claude-sonnet-4", "providerID": "anthropic"}
        }),
        "an absent variant is omitted, not sent as null"
    );
}

#[tokio::test]
async fn switch_model_maps_non_success_status_to_status_error() {
    let (server, client) = stub().await;
    Mock::given(method("POST"))
        .and(path("/api/session/ses_missing/model"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({
            "_tag": "SessionNotFoundError",
            "message": "Session not found"
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/session/ses_broken/model"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;

    let model = ModelRef {
        id: "m".into(),
        provider_id: "p".into(),
        variant: None,
    };
    let err = client
        .switch_model("ses_missing", &model)
        .await
        .expect_err("404");
    match err {
        ClientError::Status { status, body } => {
            assert_eq!(status, 404);
            assert!(body.contains("Session not found"), "body: {body}");
        }
        other => panic!("expected Status, got {other:?}"),
    }
    let err = client
        .switch_model("ses_broken", &model)
        .await
        .expect_err("500");
    assert_eq!(err.status(), Some(500));
    assert!(matches!(err, ClientError::Status { status: 500, .. }));
}

#[tokio::test]
async fn list_messages_decodes_known_and_unknown_kinds() {
    let (server, client) = stub().await;
    Mock::given(method("GET"))
        .and(path("/api/session/ses_a/message"))
        .and(query_param("cursor", "page-2"))
        .respond_with(ok(json!({"data": [
            {"id": "msg_u", "time": {"created": 1.0}, "type": "user", "text": "hello"},
            {"id": "msg_a", "time": {"created": 2.0, "firstToken": 3.0}, "type": "assistant",
             "agent": "build", "model": {"id": "m", "providerID": "p"},
             "content": [
                 {"type": "text", "text": "doing it"},
                 {"type": "reasoning", "text": "thinking"},
                 {"type": "tool", "id": "tool_1", "name": "read_file", "time": {"created": 4.0},
                  "state": {"status": "completed", "input": {"path": "a.rs"}, "content": [{"type": "text", "text": "contents"}]}}
             ],
             "finish": "stop", "cost": 0.5,
             "tokens": {"input": 1, "output": 2, "reasoning": 0, "cache": {"read": 0, "write": 0}}},
            {"id": "msg_x", "time": {"created": 5.0}, "type": "some-future-kind", "payload": {"anything": true}}
        ], "cursor": {"previous": "page-1", "next": null}})))
        .mount(&server)
        .await;

    let query = MessageListQuery {
        cursor: Some("page-2".into()),
        ..Default::default()
    };
    let page = client
        .list_messages("ses_a", &query)
        .await
        .expect("messages");
    assert_eq!(page.data.len(), 3);
    assert_eq!(page.cursor.previous.as_deref(), Some("page-1"));

    match &page.data[0] {
        SessionMessage::Known(unicron_opencode_client::KnownMessage::User(user)) => {
            assert_eq!(user.text, "hello");
        }
        other => panic!("expected user message, got {other:?}"),
    }
    match &page.data[1] {
        SessionMessage::Known(unicron_opencode_client::KnownMessage::Assistant(assistant)) => {
            assert_eq!(assistant.content.len(), 3);
            assert!(matches!(
                assistant.content[0],
                unicron_opencode_client::AssistantContent::Known(
                    unicron_opencode_client::KnownContent::Text(_)
                )
            ));
            assert!(matches!(
                assistant.content[1],
                unicron_opencode_client::AssistantContent::Known(
                    unicron_opencode_client::KnownContent::Reasoning(_)
                )
            ));
            match &assistant.content[2] {
                unicron_opencode_client::AssistantContent::Known(
                    unicron_opencode_client::KnownContent::Tool(tool),
                ) => {
                    assert_eq!(tool.name, "read_file");
                    match &tool.state {
                        unicron_opencode_client::ToolState::Completed {
                            input, content, ..
                        } => {
                            assert_eq!(input["path"], "a.rs");
                            assert_eq!(content.len(), 1);
                        }
                        other => panic!("expected completed tool state, got {other:?}"),
                    }
                }
                other => panic!("expected tool part, got {other:?}"),
            }
        }
        other => panic!("expected assistant message, got {other:?}"),
    }
    assert_eq!(page.data[0].kind(), "user");
    assert_eq!(page.data[1].kind(), "assistant");
    assert_eq!(page.data[2].kind(), "some-future-kind");
    assert!(matches!(page.data[2], SessionMessage::Unknown(_)));
    assert_eq!(page.data[2].id(), Some("msg_x"));
}

#[tokio::test]
async fn list_messages_decode_failure_is_surfaced() {
    let (server, client) = stub().await;
    Mock::given(method("GET"))
        .and(path("/api/session/ses_a/message"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{invalid"))
        .mount(&server)
        .await;

    let err = client
        .list_messages("ses_a", &MessageListQuery::default())
        .await
        .expect_err("malformed JSON must error");
    assert!(matches!(err, ClientError::Decode { .. }), "got {err:?}");
}

#[tokio::test]
async fn get_message_single() {
    let (server, client) = stub().await;
    Mock::given(method("GET"))
        .and(path("/api/session/ses_a/message/msg_a"))
        .respond_with(ok(json!({"data": {
            "id": "msg_a", "time": {"created": 2.0}, "type": "assistant",
            "agent": "build", "model": {"id": "m", "providerID": "p"},
            "content": [{"type": "text", "text": "answer"}]
        }})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/session/ses_a/message/msg_missing"))
        .respond_with(ResponseTemplate::new(404).set_body_string("no such message"))
        .mount(&server)
        .await;

    let message = client
        .get_message("ses_a", "msg_a")
        .await
        .expect("get message");
    assert_eq!(message.kind(), "assistant");
    let err = client
        .get_message("ses_a", "msg_missing")
        .await
        .expect_err("404");
    assert_eq!(err.status(), Some(404));
}

#[tokio::test]
async fn get_shell_output_sends_cursor_limit_and_encoded_location_header() {
    let (server, client) = stub().await;
    Mock::given(method("GET"))
        .and(path("/api/shell/sh_1/output"))
        .and(query_param("cursor", "128"))
        .and(query_param("limit", "4096"))
        .and(header("x-opencode-directory", "%2Fprojects%2FHelloWorld"))
        .respond_with(ok(json!({
            "location": {"directory": "/projects/HelloWorld"},
            "data": {"output": "live-1\n", "cursor": 7, "size": 7, "truncated": false}
        })))
        .mount(&server)
        .await;

    let output = client
        .get_shell_output("sh_1", 128, 4096, Some("/projects/HelloWorld"))
        .await
        .expect("shell output");
    assert_eq!(output.output, "live-1\n");
    assert_eq!(output.cursor, 7);
    assert_eq!(output.size, 7);
    assert!(!output.truncated);
}

#[tokio::test]
async fn get_shell_output_omits_location_header_when_not_given() {
    let (server, client) = stub().await;
    Mock::given(method("GET"))
        .and(path("/api/shell/sh_2/output"))
        .respond_with(ok(json!({
            "location": {"directory": "/w"},
            "data": {"output": "", "cursor": 0, "size": 0, "truncated": false}
        })))
        .mount(&server)
        .await;

    client
        .get_shell_output("sh_2", 0, 1024, None)
        .await
        .expect("shell output");
    let requests = server.received_requests().await.expect("recorded");
    assert!(requests[0].headers.get("x-opencode-directory").is_none());
}

#[tokio::test]
async fn basic_auth_header_sent_when_configured() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/session"))
        .respond_with(ok(json!({"data": [], "cursor": {}})))
        .mount(&server)
        .await;

    let client = OpenCodeClient::new(&server.uri())
        .unwrap()
        .with_basic_auth("opencode", "sekret");
    client
        .list_sessions(&SessionListQuery::default())
        .await
        .expect("ok");

    let requests = server.received_requests().await.expect("recorded");
    let auth = requests[0]
        .headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .expect("authorization header present");
    // base64("opencode:sekret") = b3BlbmNvZGU6c2VrcmV0
    assert_eq!(auth, "Basic b3BlbmNvZGU6c2VrcmV0");
}

#[tokio::test]
async fn no_auth_header_by_default() {
    let (server, client) = stub().await;
    Mock::given(method("GET"))
        .and(path("/api/session"))
        .respond_with(ok(json!({"data": [], "cursor": {}})))
        .mount(&server)
        .await;

    client
        .list_sessions(&SessionListQuery::default())
        .await
        .expect("ok");
    let requests = server.received_requests().await.expect("recorded");
    assert!(requests[0].headers.get("authorization").is_none());
}
