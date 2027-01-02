//! Integration tests for the opt-in host terminal endpoint (change
//! `host-shell-terminal`, spec: host-shell-terminal).
//!
//! The suite builds the real router around the in-memory `AppServices` on an
//! ephemeral loopback listener and connects with a real `tokio-tungstenite`
//! client carrying explicit `Host`/`Origin` headers (the request URL supplies
//! `Host`; browser-style requests supply `Origin`).

#![cfg(feature = "ssr")]

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as TsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use unicron_config::Config;
use unicron_server::serve::build_router;
use unicron_server::state::AppServices;

type TestSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Build in-memory services with an explicit `UNICRON_TERMINAL` override
/// captured in the config (`None` = unset/blank, so the persisted UI opt-out
/// and default-enabled state apply). No process environment is mutated.
fn services(terminal_env_override: Option<bool>) -> AppServices {
    let config = Config {
        endpoints: unicron_config::EndpointsConfig {
            opencode: Some("http://127.0.0.1:1".to_string()),
            ..Default::default()
        },
        resolved_terminal_env_override: terminal_env_override,
        ..Config::default()
    };
    AppServices::in_memory(&config, None).expect("in-memory services")
}

async fn spawn_router(services: AppServices) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = build_router(services);
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    addr
}

/// Connect a browser-style same-origin WebSocket request. `IntoClientRequest`
/// fills `Host` from the URL authority; the explicit `Origin` matches it.
async fn connect_same_origin(addr: SocketAddr) -> TestSocket {
    let mut request = format!("ws://{addr}/api/terminal")
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "origin",
        format!("http://{addr}").parse().expect("valid Origin"),
    );
    let (socket, _response) = tokio_tungstenite::connect_async(request)
        .await
        .expect("same-origin terminal upgrade succeeds");
    socket
}

async fn send_input(socket: &mut TestSocket, input: &str) {
    socket
        .send(TsMessage::Binary(input.as_bytes().to_vec().into()))
        .await
        .expect("send terminal input");
}

async fn send_control(socket: &mut TestSocket, text: &str) {
    socket
        .send(TsMessage::Text(text.to_string().into()))
        .await
        .expect("send control message");
}

/// Read binary PTY output frames until `predicate` matches all accumulated
/// bytes (or fail with the output seen and the timeout).
async fn read_binary_until<F>(socket: &mut TestSocket, predicate: F) -> Vec<u8>
where
    F: Fn(&[u8]) -> bool,
{
    let mut output = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let message = tokio::time::timeout(remaining, socket.next())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "timed out waiting for expected PTY output; saw: {:?}",
                    String::from_utf8_lossy(&output)
                )
            })
            .expect("WebSocket stream ended before expected output")
            .expect("WebSocket error while reading PTY output");
        match message {
            TsMessage::Binary(bytes) => {
                output.extend_from_slice(&bytes);
                if predicate(&output) {
                    return output;
                }
            }
            TsMessage::Text(text) => {
                panic!("unexpected notice before expected PTY output: {text}");
            }
            TsMessage::Close(frame) => {
                panic!("terminal closed before expected PTY output: {frame:?}");
            }
            TsMessage::Ping(_) | TsMessage::Pong(_) | TsMessage::Frame(_) => {}
        }
    }
}

/// Read frames until an `exit` notice and the subsequent close frame arrive.
async fn read_exit_and_close(socket: &mut TestSocket) -> Value {
    let mut exit_notice = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let message = tokio::time::timeout(remaining, socket.next())
            .await
            .expect("timed out waiting for terminal exit/close")
            .expect("WebSocket stream ended without an exit notice")
            .expect("WebSocket error while waiting for exit");
        match message {
            TsMessage::Text(text) => {
                let value: Value = serde_json::from_str(text.as_str())
                    .unwrap_or_else(|error| panic!("server notice is not JSON: {text}: {error}"));
                assert_ne!(value["type"], "error", "unexpected error notice: {value}");
                if value["type"] == "exit" {
                    exit_notice = Some(value);
                }
            }
            TsMessage::Binary(_) => {}
            TsMessage::Close(frame) => {
                assert!(
                    frame.is_some(),
                    "server close frame should carry the normal close code"
                );
                break;
            }
            TsMessage::Ping(_) | TsMessage::Pong(_) | TsMessage::Frame(_) => {}
        }
    }
    exit_notice.expect("exit notice before close")
}

#[tokio::test]
async fn disabled_terminal_refuses_plain_get_and_upgrade() {
    // Explicit environment disable wins over the default-enabled state.
    let addr = spawn_router(services(Some(false))).await;

    let response = reqwest::Client::new()
        .get(format!("http://{addr}/api/terminal"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 404);
    let body = response.text().await.unwrap();
    assert!(body.contains("UNICRON_TERMINAL"), "{body}");
    let lowered = body.to_ascii_lowercase();
    assert!(lowered.contains("disabled"), "{body}");
    assert!(
        lowered.contains("persisted") && lowered.contains("environment"),
        "disabled refusal mentions persisted settings/environment opt-out: {body}"
    );

    // A WebSocket upgrade request (even without an Origin header) must still
    // hit the disabled refusal first, not the same-origin gate or an upgrade.
    let request = format!("ws://{addr}/api/terminal")
        .into_client_request()
        .unwrap();
    let error = tokio_tungstenite::connect_async(request)
        .await
        .expect_err("disabled terminal refuses the upgrade");
    match error {
        tokio_tungstenite::tungstenite::Error::Http(response) => {
            assert_eq!(response.status().as_u16(), 404);
            let body = response
                .body()
                .as_ref()
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                .unwrap_or_default();
            assert!(body.contains("UNICRON_TERMINAL"), "{body}");
        }
        other => panic!("expected an HTTP 404 refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn terminal_is_default_enabled_without_environment_override() {
    let addr = spawn_router(services(None)).await;

    let board: Value = reqwest::Client::new()
        .get(format!("http://{addr}/api/board"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(board["terminal_enabled"], true, "{board}");
    assert_eq!(board["terminal_opt_out"], false, "{board}");
    assert!(board["terminal_env_override"].is_null(), "{board}");

    let settings: Value = reqwest::Client::new()
        .get(format!("http://{addr}/api/settings"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(settings["terminal_enabled"], true, "{settings}");
    assert_eq!(settings["terminal_opt_out"], false, "{settings}");
    assert!(settings["terminal_env_override"].is_null(), "{settings}");

    // Default-enabled endpoint accepts a same-origin upgrade.
    let mut socket = connect_same_origin(addr).await;
    send_input(&mut socket, "exit 0\n").await;
    let notice = read_exit_and_close(&mut socket).await;
    assert_eq!(notice["type"], "exit");
    assert_eq!(notice["code"], 0);
}

#[tokio::test]
async fn persisted_ui_opt_out_disables_endpoint_immediately_and_toggling_back_reenables() {
    let addr = spawn_router(services(None)).await;
    let client = reqwest::Client::new();

    // Persist the opt-out through the settings API.
    let response = client
        .post(format!("http://{addr}/api/settings"))
        .json(&serde_json::json!({"terminal_opt_out": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let settings: Value = response.json().await.unwrap();
    assert_eq!(settings["terminal_opt_out"], true, "{settings}");
    assert_eq!(settings["terminal_enabled"], false, "{settings}");
    assert!(settings["terminal_env_override"].is_null(), "{settings}");

    // Board payload (the UI gate) and endpoint both disable immediately.
    let board: Value = client
        .get(format!("http://{addr}/api/board"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(board["terminal_enabled"], false, "{board}");
    assert_eq!(board["terminal_opt_out"], true, "{board}");

    let response = client
        .get(format!("http://{addr}/api/terminal"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 404);
    let body = response.text().await.unwrap();
    assert!(body.contains("UNICRON_TERMINAL"), "{body}");
    assert!(body.to_ascii_lowercase().contains("disabled"), "{body}");

    let request = format!("ws://{addr}/api/terminal")
        .into_client_request()
        .unwrap();
    let error = tokio_tungstenite::connect_async(request)
        .await
        .expect_err("persisted opt-out refuses the upgrade");
    match error {
        tokio_tungstenite::tungstenite::Error::Http(response) => {
            assert_eq!(response.status().as_u16(), 404);
        }
        other => panic!("expected an HTTP 404 refusal, got {other:?}"),
    }

    // Toggling the opt-out back off re-enables the endpoint immediately.
    let response = client
        .post(format!("http://{addr}/api/settings"))
        .json(&serde_json::json!({"terminal_opt_out": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let settings: Value = response.json().await.unwrap();
    assert_eq!(settings["terminal_opt_out"], false, "{settings}");
    assert_eq!(settings["terminal_enabled"], true, "{settings}");

    let mut socket = connect_same_origin(addr).await;
    send_input(&mut socket, "exit 0\n").await;
    let notice = read_exit_and_close(&mut socket).await;
    assert_eq!(notice["type"], "exit");
    assert_eq!(notice["code"], 0);
}

#[tokio::test]
async fn explicit_env_false_forces_terminal_off_despite_persisted_state() {
    let addr = spawn_router(services(Some(false))).await;
    let client = reqwest::Client::new();

    // Even an explicit attempt to keep the persisted opt-out off cannot turn
    // the terminal on while UNICRON_TERMINAL explicitly disables it.
    for opt_out in [false, true] {
        let response = client
            .post(format!("http://{addr}/api/settings"))
            .json(&serde_json::json!({"terminal_opt_out": opt_out}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
        let settings: Value = response.json().await.unwrap();
        assert_eq!(settings["terminal_opt_out"], opt_out, "{settings}");
        assert_eq!(settings["terminal_enabled"], false, "{settings}");
        assert_eq!(settings["terminal_env_override"], false, "{settings}");
    }

    let board: Value = client
        .get(format!("http://{addr}/api/board"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(board["terminal_enabled"], false, "{board}");
    assert_eq!(board["terminal_opt_out"], true, "{board}");
    assert_eq!(board["terminal_env_override"], false, "{board}");

    let response = client
        .get(format!("http://{addr}/api/terminal"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 404);
}

#[tokio::test]
async fn explicit_env_true_forces_terminal_on_despite_persisted_opt_out() {
    let addr = spawn_router(services(Some(true))).await;
    let client = reqwest::Client::new();

    // Persist the UI opt-out true; the explicit environment enable still wins.
    let response = client
        .post(format!("http://{addr}/api/settings"))
        .json(&serde_json::json!({"terminal_opt_out": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let settings: Value = response.json().await.unwrap();
    assert_eq!(settings["terminal_opt_out"], true, "{settings}");
    assert_eq!(settings["terminal_enabled"], true, "{settings}");
    assert_eq!(settings["terminal_env_override"], true, "{settings}");

    let board: Value = client
        .get(format!("http://{addr}/api/board"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(board["terminal_enabled"], true, "{board}");
    assert_eq!(board["terminal_opt_out"], true, "{board}");
    assert_eq!(board["terminal_env_override"], true, "{board}");

    let mut socket = connect_same_origin(addr).await;
    send_input(&mut socket, "exit 0\n").await;
    let notice = read_exit_and_close(&mut socket).await;
    assert_eq!(notice["type"], "exit");
    assert_eq!(notice["code"], 0);
}

#[tokio::test]
async fn partial_settings_post_preserves_each_other_setting() {
    let addr = spawn_router(services(None)).await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{addr}/api/settings"))
        .json(&serde_json::json!({"terminal_opt_out": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);

    // A legacy auto-approve-only POST must not reset the persisted opt-out.
    let response = client
        .post(format!("http://{addr}/api/settings"))
        .json(&serde_json::json!({"auto_approve_proposals": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let settings: Value = response.json().await.unwrap();
    assert_eq!(settings["auto_approve_proposals"], true, "{settings}");
    assert_eq!(settings["terminal_opt_out"], true, "{settings}");
    assert_eq!(settings["terminal_enabled"], false, "{settings}");

    // And an opt-out-only POST must not reset auto-approval.
    let response = client
        .post(format!("http://{addr}/api/settings"))
        .json(&serde_json::json!({"terminal_opt_out": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let settings: Value = response.json().await.unwrap();
    assert_eq!(settings["auto_approve_proposals"], true, "{settings}");
    assert_eq!(settings["terminal_opt_out"], false, "{settings}");
    assert_eq!(settings["terminal_enabled"], true, "{settings}");
}

#[tokio::test]
async fn missing_malformed_and_cross_origin_upgrades_are_refused() {
    let addr = spawn_router(services(None)).await;

    for origin in [None, Some("http://evil.example"), Some("null")] {
        let mut request = format!("ws://{addr}/api/terminal")
            .into_client_request()
            .unwrap();
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("origin", origin.parse().expect("valid test Origin header"));
        }
        let error = tokio_tungstenite::connect_async(request)
            .await
            .expect_err("origin gate refuses before upgrade");
        match error {
            tokio_tungstenite::tungstenite::Error::Http(response) => {
                assert_eq!(response.status().as_u16(), 403, "origin {origin:?}");
                let body = response
                    .body()
                    .as_ref()
                    .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                    .unwrap_or_default();
                let lowered = body.to_ascii_lowercase();
                assert!(
                    lowered.contains("origin") && lowered.contains("same-origin"),
                    "refusal explains the same-origin gate: {body}"
                );
            }
            other => panic!("expected an HTTP 403 refusal for {origin:?}, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn untrusted_matching_host_and_origin_are_refused_unless_configured() {
    let addr = spawn_router(services(None)).await;

    for host in [
        "evil.example",
        "evil.example:8080",
        "127.0.0.1.evil.example",
    ] {
        let origin = format!("http://{host}");
        let mut request = format!("ws://{addr}/api/terminal")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("host", host.parse().expect("valid test Host"));
        request
            .headers_mut()
            .insert("origin", origin.parse().expect("valid test Origin"));
        let error = tokio_tungstenite::connect_async(request)
            .await
            .expect_err("untrusted same-origin host must be refused");
        match error {
            tokio_tungstenite::tungstenite::Error::Http(response) => {
                assert_eq!(response.status().as_u16(), 403, "host {host}");
                let body = response
                    .body()
                    .as_ref()
                    .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                    .unwrap_or_default();
                let lowered = body.to_ascii_lowercase();
                assert!(
                    lowered.contains("allowlist") || lowered.contains("same-origin"),
                    "refusal explains the trusted-host gate: {body}"
                );
            }
            other => panic!("expected an HTTP 403 refusal for {host}, got {other:?}"),
        }
    }

    // The allowlist is server-configured, independent of request headers.
    let mut configured = services(None);
    configured
        .terminal_allowed_hosts
        .push("dashboard.example".to_string());
    let addr = spawn_router(configured).await;
    let mut request = format!("ws://{addr}/api/terminal")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("host", "dashboard.example:8080".parse().unwrap());
    request
        .headers_mut()
        .insert("origin", "http://dashboard.example:8080".parse().unwrap());
    let (mut socket, _response) = tokio_tungstenite::connect_async(request)
        .await
        .expect("allowlisted host upgrade succeeds");
    send_input(&mut socket, "exit 0\n").await;
    let notice = read_exit_and_close(&mut socket).await;
    assert_eq!(notice["type"], "exit");
    assert_eq!(notice["code"], 0);
}

#[tokio::test]
async fn enabled_same_origin_websocket_runs_bash_with_env_binary_output_and_resize() {
    let addr = spawn_router(services(None)).await;
    let mut socket = connect_same_origin(addr).await;

    // Compose the marker in the shell command so PTY input echo cannot contain
    // the full marker before the command actually runs.
    send_input(&mut socket, "printf 'unicron-host-%s-%s\\n' shell ok\n").await;
    let marker = b"unicron-host-shell-ok";
    let output = read_binary_until(&mut socket, |bytes| {
        bytes.windows(marker.len()).any(|window| window == marker)
    })
    .await;
    assert!(
        output.windows(marker.len()).any(|window| window == marker),
        "marker output missing: {:?}",
        String::from_utf8_lossy(&output)
    );

    // Server working directory and terminal environment are inherited, with
    // TERM/COLORTERM set for interactive terminal emulation.
    let expected_cwd = std::env::current_dir().unwrap();
    send_input(
        &mut socket,
        "printf 'cwd=%s\\n' \"$PWD\"; printf 'term=%s/%s\\n' \"$TERM\" \"$COLORTERM\"\n",
    )
    .await;
    let cwd_text = expected_cwd.display().to_string();
    let output = read_binary_until(&mut socket, |bytes| {
        let text = String::from_utf8_lossy(bytes);
        text.contains(&cwd_text) && text.contains("term=xterm-256color/truecolor")
    })
    .await;
    let text = String::from_utf8_lossy(&output);
    assert!(text.contains(&cwd_text), "{text}");
    assert!(text.contains("term=xterm-256color/truecolor"), "{text}");

    // Raw binary output is forwarded unchanged (no lossy string conversion).
    send_input(&mut socket, "printf '\\377\\376'\n").await;
    let output = read_binary_until(&mut socket, |bytes| {
        bytes.windows(2).any(|window| window == [0xff, 0xfe])
    })
    .await;
    assert!(
        output.windows(2).any(|window| window == [0xff, 0xfe]),
        "raw bytes were not preserved: {output:?}"
    );

    // A valid resize control reaches the PTY.
    send_control(&mut socket, r#"{"type":"resize","cols":120,"rows":40}"#).await;
    send_input(&mut socket, "stty size\n").await;
    let output = read_binary_until(&mut socket, |bytes| {
        String::from_utf8_lossy(bytes).contains("40 120")
    })
    .await;
    assert!(
        String::from_utf8_lossy(&output).contains("40 120"),
        "{}",
        String::from_utf8_lossy(&output)
    );

    // Out-of-range and unknown controls are ignored without errors or resizing.
    send_control(&mut socket, r#"{"type":"resize","cols":0,"rows":0}"#).await;
    send_control(&mut socket, r#"{"type":"resize","cols":5000,"rows":40}"#).await;
    send_control(&mut socket, r#"{"type":"unknown","cols":120,"rows":40}"#).await;
    send_input(&mut socket, "stty size\n").await;
    let output = read_binary_until(&mut socket, |bytes| {
        String::from_utf8_lossy(bytes).contains("40 120")
    })
    .await;
    assert!(
        String::from_utf8_lossy(&output).contains("40 120"),
        "invalid resize changed the PTY size: {}",
        String::from_utf8_lossy(&output)
    );

    // End the session through the shell so cleanup/reap finishes before the
    // test runtime shuts down.
    send_input(&mut socket, "exit 0\n").await;
    let notice = read_exit_and_close(&mut socket).await;
    assert_eq!(notice["type"], "exit");
    assert_eq!(notice["code"], 0);
}

#[tokio::test]
async fn shell_exit_sends_exit_notice_and_closes() {
    let addr = spawn_router(services(None)).await;
    let mut socket = connect_same_origin(addr).await;
    send_input(&mut socket, "exit 7\n").await;
    let notice = read_exit_and_close(&mut socket).await;
    assert_eq!(notice["type"], "exit");
    assert_eq!(notice["code"], 7);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn closing_websocket_terminates_and_reaps_the_shell() {
    let addr = spawn_router(services(None)).await;
    let mut socket = connect_same_origin(addr).await;

    // Ask the shell to print its own PID without that literal appearing in
    // the input echo as a parseable "pid=<digits>" line.
    send_input(&mut socket, "printf 'pid=%s\\n' $$\n").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut output = Vec::new();
    let pid = loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let message = tokio::time::timeout(remaining, socket.next())
            .await
            .expect("timed out waiting for the shell PID")
            .expect("WebSocket ended before shell PID output")
            .expect("WebSocket error while waiting for shell PID");
        match message {
            TsMessage::Binary(bytes) => {
                output.extend_from_slice(&bytes);
                if let Some(pid) = parse_pid(&output) {
                    break pid;
                }
            }
            TsMessage::Text(text) => panic!("unexpected notice before PID output: {text}"),
            TsMessage::Close(frame) => panic!("terminal closed before PID output: {frame:?}"),
            TsMessage::Ping(_) | TsMessage::Pong(_) | TsMessage::Frame(_) => {}
        }
    };

    let proc_path = format!("/proc/{pid}");
    assert!(
        Path::new(&proc_path).exists(),
        "shell pid {pid} should be running before close"
    );

    // Close the browser connection without asking the shell to exit.
    let _ = socket.send(TsMessage::Close(None)).await;
    drop(socket);

    // Bounded poll: the shell must be terminated and reaped (no zombie/orphan).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if !Path::new(&proc_path).exists() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "bash pid {pid} survived WebSocket close"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn large_output_backpressures_on_ack_and_resumes_losslessly() {
    // Server cap for unacknowledged output (MAX_UNACKED_OUTPUT in terminal.rs).
    const UNACKED_CAP: usize = 1024 * 1024;
    let addr = spawn_router(services(None)).await;
    let mut socket = connect_same_origin(addr).await;

    // Emit ~1.5 MiB then a marker; compose the marker so command echo does not
    // contain the full marker itself.
    send_input(
        &mut socket,
        "head -c 1572864 /dev/zero | tr '\\0' a; printf 'FLOW-%s\\n' MARK\n",
    )
    .await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut received = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timed out before output stalled");
        match tokio::time::timeout(Duration::from_millis(750), socket.next()).await {
            Ok(Some(Ok(TsMessage::Binary(bytes)))) => {
                received.extend_from_slice(&bytes);
                assert!(
                    !received
                        .windows(b"FLOW-MARK".len())
                        .any(|w| w == b"FLOW-MARK"),
                    "marker arrived before any acknowledgement; flow control did not stall"
                );
            }
            Ok(Some(Ok(TsMessage::Text(text)))) => {
                panic!("unexpected notice before expected output: {text}")
            }
            Ok(Some(Ok(TsMessage::Close(frame)))) => {
                panic!("terminal closed before acknowledgement: {frame:?}")
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(error))) => panic!("WebSocket error: {error}"),
            Ok(None) => panic!("WebSocket ended before acknowledgement"),
            Err(_) => {
                if received.len() >= UNACKED_CAP / 2 {
                    break;
                }
            }
        }
    }

    assert!(
        received.len() <= UNACKED_CAP + 16 * 1024,
        "relay sent {} bytes without acknowledgement (cap {UNACKED_CAP})",
        received.len()
    );
    assert!(
        received.len() >= UNACKED_CAP / 2,
        "expected output to fill the unacknowledged window, saw {} bytes",
        received.len()
    );
    let stalled_bytes = received.len();

    // Acknowledge consumed bytes, then the remaining output must flow through
    // and end with the marker.
    send_control(
        &mut socket,
        &format!(r#"{{"type":"ack","bytes":{stalled_bytes}}}"#),
    )
    .await;
    let marker = b"FLOW-MARK";
    let rest = read_binary_until(&mut socket, |bytes| {
        bytes.windows(marker.len()).any(|window| window == marker)
    })
    .await;
    assert!(
        rest.windows(marker.len()).any(|window| window == marker),
        "remaining output after ack was not lossless: saw {} bytes",
        rest.len()
    );

    send_input(&mut socket, "exit 0\n").await;
    let notice = read_exit_and_close(&mut socket).await;
    assert_eq!(notice["type"], "exit");
    assert_eq!(notice["code"], 0);
}

#[cfg(target_os = "linux")]
fn parse_pid(output: &[u8]) -> Option<u32> {
    let needle = b"pid=";
    let mut offset = 0;
    while let Some(position) = output[offset..]
        .windows(needle.len())
        .position(|window| window == needle)
    {
        let digits_start = offset + position + needle.len();
        let digits: Vec<u8> = output[digits_start..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .copied()
            .collect();
        if !digits.is_empty() {
            return std::str::from_utf8(&digits).ok()?.parse().ok();
        }
        offset = digits_start;
    }
    None
}

#[tokio::test]
async fn terminal_assets_are_served_locally_with_correct_content_types() {
    let addr = spawn_router(services(None)).await;
    let client = reqwest::Client::new();

    for (path, expected_content_type, non_empty) in [
        (
            "/assets/terminal/xterm.js",
            "application/javascript; charset=utf-8",
            true,
        ),
        (
            "/assets/terminal/addon-fit.js",
            "application/javascript; charset=utf-8",
            true,
        ),
        (
            "/assets/terminal/terminal.js",
            "application/javascript; charset=utf-8",
            false,
        ),
        (
            "/assets/terminal/xterm.css",
            "text/css; charset=utf-8",
            true,
        ),
        (
            "/assets/terminal/terminal.css",
            "text/css; charset=utf-8",
            false,
        ),
    ] {
        let response = client
            .get(format!("http://{addr}{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200, "{path}");
        let content_type = response
            .headers()
            .get("content-type")
            .unwrap_or_else(|| panic!("{path} missing Content-Type"))
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(content_type, expected_content_type, "{path}");
        let body = response.bytes().await.unwrap();
        if non_empty {
            assert!(!body.is_empty(), "{path} should serve embedded content");
        }
    }

    // Only the explicit allowlist is served: an arbitrary filename under
    // `/assets/terminal/` must not return 200 from the embedded asset routes.
    let response = client
        .get(format!("http://{addr}/assets/terminal/not-allowed.js"))
        .send()
        .await
        .unwrap();
    assert_ne!(response.status().as_u16(), 200);
}
