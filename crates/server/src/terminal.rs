//! The opt-in host shell terminal: a same-origin WebSocket backed by a real
//! pseudo-terminal running interactive `bash` as the Unicron process user in
//! the server's working directory and environment.
//!
//! WebSocket protocol (mirrored by `crates/server/assets/terminal/terminal.js`):
//! - Client -> server binary frames: raw terminal input bytes (xterm `onData`
//!   UTF-8 encoded), written verbatim to the PTY.
//! - Client -> server text frames: JSON control messages, currently
//!   `{"type":"resize","cols":<u16>,"rows":<u16>}`. Container dimensions must
//!   be in `1..=1000`; invalid dimensions and unknown messages are ignored.
//! - Server -> client binary frames: raw PTY output bytes, never converted to
//!   text.
//! - Server -> client text frames: JSON notices, e.g.
//!   `{"type":"error","message":"..."}` for spawn/setup failures and
//!   `{"type":"exit","code":<i32|null>}` before closing when the shell exits.
//!
//! The endpoint is disabled unless `UNICRON_TERMINAL` enables it (fail-closed),
//! refuses missing/cross-origin browsers with `403` before allocating a PTY,
//! and cleans up the child, PTY reader/writer tasks, and child reap task when
//! either side exits or disconnects.

use std::io::{Read, Write};
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use portable_pty::{
    Child, ChildKiller, CommandBuilder, MasterPty, PtyPair, PtySize, native_pty_system,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::state::AppServices;

/// The shell run inside the PTY for the Unicron process user.
const DEFAULT_SHELL: &str = "bash";

/// Initial PTY dimensions (and the terminal emulator's default before the
/// browser reports its own size).
const DEFAULT_ROWS: u16 = 24;
const DEFAULT_COLS: u16 = 80;

/// Accepted resize bounds: anything outside `1..=1000` is ignored instead of
/// asking the kernel for a pathological window size.
const MIN_DIMENSION: u16 = 1;
const MAX_DIMENSION: u16 = 1000;

/// PTY reader chunk size.
const READ_CHUNK: usize = 8 * 1024;

/// Bounded input/output channels: the relay awaits sends, so PTY output is
/// lossless while memory stays bounded.
const INPUT_CAPACITY: usize = 64;
const OUTPUT_CAPACITY: usize = 128;

/// After the child exits, let already-buffered PTY output flush before the
/// exit notice and close frame are sent.
const DRAIN_WINDOW: Duration = Duration::from_millis(100);

/// Bound waiting for the reaped child after a client-initiated close so a
/// stuck kill cannot keep the connection task alive forever.
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(2);

/// PTY/child lifecycle events forwarded from the blocking tasks.
enum PtyEvent {
    Output(Vec<u8>),
    ReaderDone,
    Exit(Option<i32>),
}

/// One allocated and spawned PTY session. Owns the master handle (for
/// resizes and hangup), split reader/writer handles, the child, and a cloned
/// killer so the async relay can signal the shell while another thread waits.
struct PtySession {
    master: Box<dyn MasterPty + Send>,
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

impl PtySession {
    /// Allocate a PTY, spawn `program` as the server process user inheriting
    /// the server's environment and working directory, and prepare the child
    /// for blocking wait/reap.
    fn spawn_with_program(program: &str) -> Result<Self, String> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: DEFAULT_ROWS,
                cols: DEFAULT_COLS,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| format!("failed to allocate a pseudo-terminal: {error}"))?;
        let PtyPair { master, slave } = pair;

        // Open the reader/writer before spawning: a failure here leaves no
        // child behind to clean up.
        let reader = master
            .try_clone_reader()
            .map_err(|error| format!("failed to open the PTY reader: {error}"))?;
        let writer = master
            .take_writer()
            .map_err(|error| format!("failed to open the PTY writer: {error}"))?;

        // `CommandBuilder::new` inherits the server process environment, but
        // its unset cwd defaults to HOME — set the server's current directory
        // explicitly so the shell starts where Unicron is running.
        let cwd = std::env::current_dir()
            .map_err(|error| format!("failed to resolve the server working directory: {error}"))?;
        let mut command = CommandBuilder::new(program);
        command.cwd(cwd);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        let child = slave
            .spawn_command(command)
            .map_err(|error| format!("failed to spawn `{program}`: {error}"))?;
        let killer = child.clone_killer();
        // The slave handle must not stay open in the server: holding it would
        // keep the PTY from reporting EOF/EIO when the shell exits.
        drop(slave);

        Ok(Self {
            master,
            reader,
            writer,
            child,
            killer,
        })
    }
}

/// Client text-frame control protocol. Unknown message types, unknown fields
/// (serde ignores them), malformed JSON, and out-of-range dimensions are
/// ignored by [`parse_control`].
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum ClientControl {
    #[serde(rename = "resize")]
    Resize { cols: u16, rows: u16 },
}

/// A validated control message parsed from a client text frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Control {
    Resize { cols: u16, rows: u16 },
}

fn parse_control(text: &str) -> Option<Control> {
    let raw: ClientControl = serde_json::from_str(text).ok()?;
    match raw {
        ClientControl::Resize { cols, rows } => {
            let valid = (MIN_DIMENSION..=MAX_DIMENSION).contains(&cols)
                && (MIN_DIMENSION..=MAX_DIMENSION).contains(&rows);
            valid.then_some(Control::Resize { cols, rows })
        }
    }
}

/// JSON notices sent as server text frames.
#[derive(Debug, Serialize)]
#[serde(tag = "type")]
enum ServerNotice {
    #[serde(rename = "error")]
    Error { message: String },
    #[serde(rename = "exit")]
    Exit { code: Option<i32> },
}

fn notice_json(notice: &ServerNotice) -> String {
    serde_json::to_string(notice).expect("terminal notices serialize")
}

/// Validate the same-origin browser gate: require a `Host` header and a
/// present, valid `Origin` whose authority matches it (using the proxy's
/// normalization). Returns a clear refusal explanation on failure.
pub(crate) fn validate_same_origin(headers: &HeaderMap) -> Result<(), String> {
    let host = match headers.get(header::HOST) {
        Some(value) => match value.to_str() {
            Ok(host) if !host.trim().is_empty() => host.trim(),
            Ok(_) => {
                return Err(
                    "host terminal refused: missing Host header; same-origin request required"
                        .to_string(),
                );
            }
            Err(_) => {
                return Err(
                    "host terminal refused: malformed Host header; same-origin request required"
                        .to_string(),
                );
            }
        },
        None => {
            return Err(
                "host terminal refused: missing Host header; same-origin request required"
                    .to_string(),
            );
        }
    };
    let origin = match headers.get(header::ORIGIN) {
        Some(value) => match value.to_str() {
            Ok(origin) if !origin.trim().is_empty() => origin.trim(),
            Ok(_) => {
                return Err(
                    "host terminal refused: missing Origin header; the terminal requires a \
                     same-origin browser Origin"
                        .to_string(),
                );
            }
            Err(_) => {
                return Err(
                    "host terminal refused: malformed Origin header; the terminal requires a \
                     same-origin browser Origin"
                        .to_string(),
                );
            }
        },
        None => {
            return Err(
                "host terminal refused: missing Origin header; the terminal requires a \
                 same-origin browser Origin"
                    .to_string(),
            );
        }
    };
    if !crate::proxy::origin_matches_host(origin, host) {
        return Err(format!(
            "host terminal refused: Origin `{origin}` is not same-origin with Host `{host}`"
        ));
    }
    Ok(())
}

/// `GET /api/terminal`: the opt-in host terminal WebSocket handler.
pub async fn terminal_socket(
    State(services): State<AppServices>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    // Disabled gate first: even a plain GET or malformed upgrade request gets
    // the clear disabled refusal, never an upgrade or shell spawn.
    if !services.terminal_enabled {
        return (
            StatusCode::NOT_FOUND,
            "the host terminal is disabled: set UNICRON_TERMINAL=1 to enable it",
        )
            .into_response();
    }

    // Same-origin gate before accepting the upgrade: no PTY is allocated for
    // a missing, malformed, or cross-origin browser request.
    if let Err(refusal) = validate_same_origin(&headers) {
        return (StatusCode::FORBIDDEN, refusal).into_response();
    }

    let upgrade = match ws {
        Ok(upgrade) => upgrade,
        Err(rejection) => return rejection.into_response(),
    };
    upgrade.on_upgrade(|socket| async move {
        run_terminal(socket, DEFAULT_SHELL).await;
    })
}

/// Attach a WebSocket to a fresh PTY session, reporting spawn/setup failures
/// as a JSON error notice before closing.
async fn run_terminal(socket: WebSocket, program: &str) {
    match PtySession::spawn_with_program(program) {
        Ok(session) => relay_session(socket, session).await,
        Err(message) => fail_socket(socket, message).await,
    }
}

async fn fail_socket(mut socket: WebSocket, message: String) {
    let notice = notice_json(&ServerNotice::Error { message });
    let _ = socket.send(Message::Text(notice.into())).await;
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code: close_code::ERROR,
            reason: "".into(),
        })))
        .await;
    let _ = socket.flush().await;
}

/// Relay raw WebSocket/PTY bytes and control messages until the shell exits
/// or the client closes, then tear down the child and PTY resources.
async fn relay_session(socket: WebSocket, session: PtySession) {
    let PtySession {
        master,
        reader,
        writer,
        child,
        mut killer,
    } = session;

    let (output_tx, mut output_rx) = mpsc::channel::<PtyEvent>(OUTPUT_CAPACITY);
    let (input_tx, mut input_rx) = mpsc::channel::<Vec<u8>>(INPUT_CAPACITY);

    let reader_tx = output_tx.clone();
    let reader_task = tokio::task::spawn_blocking(move || {
        let mut reader = reader;
        let mut buffer = [0u8; READ_CHUNK];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    if reader_tx
                        .blocking_send(PtyEvent::Output(buffer[..read].to_vec()))
                        .is_err()
                    {
                        return;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = reader_tx.blocking_send(PtyEvent::ReaderDone);
    });

    let writer_task = tokio::task::spawn_blocking(move || {
        let mut writer = writer;
        while let Some(chunk) = input_rx.blocking_recv() {
            if writer.write_all(&chunk).is_err() || writer.flush().is_err() {
                break;
            }
        }
    });

    let wait_tx = output_tx.clone();
    drop(output_tx);
    let wait_task = tokio::task::spawn_blocking(move || {
        let mut child = child;
        let code = match child.wait() {
            Ok(status) => i32::try_from(status.exit_code()).ok(),
            Err(error) => {
                tracing::debug!(%error, "host terminal child wait failed");
                None
            }
        };
        let _ = wait_tx.blocking_send(PtyEvent::Exit(code));
    });

    let (mut sender, mut receiver) = socket.split();
    let mut exit_code: Option<Option<i32>> = None;
    let mut reader_done = false;
    let mut drain_deadline: Option<tokio::time::Instant> = None;

    loop {
        tokio::select! {
            event = output_rx.recv() => {
                match event {
                    Some(PtyEvent::Output(bytes)) => {
                        if sender.send(Message::Binary(bytes.into())).await.is_err() {
                            break;
                        }
                    }
                    Some(PtyEvent::ReaderDone) => {
                        reader_done = true;
                    }
                    Some(PtyEvent::Exit(code)) => {
                        exit_code = Some(code);
                        drain_deadline =
                            Some(tokio::time::Instant::now() + DRAIN_WINDOW);
                    }
                    None => break,
                }
            }
            message = receiver.next() => {
                match message {
                    Some(Ok(Message::Binary(bytes))) => {
                        if input_tx.send(bytes.to_vec()).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        if let Some(Control::Resize { cols, rows }) = parse_control(text.as_str()) {
                            let _ = master.resize(PtySize {
                                rows,
                                cols,
                                pixel_width: 0,
                                pixel_height: 0,
                            });
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
            _ = async {
                if let Some(deadline) = drain_deadline {
                    tokio::time::sleep_until(deadline).await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if drain_deadline.is_some() => {
                break;
            }
        }
        if exit_code.is_some() && reader_done {
            break;
        }
    }

    if let Some(code) = exit_code {
        let notice = notice_json(&ServerNotice::Exit { code });
        let _ = sender.send(Message::Text(notice.into())).await;
        let _ = sender
            .send(Message::Close(Some(CloseFrame {
                code: close_code::NORMAL,
                reason: "".into(),
            })))
            .await;
        let _ = sender.flush().await;
    }

    // Teardown: dropping the input sender stops the writer task; kill the
    // shell if it did not exit on its own; dropping the master hangs up the
    // PTY foreground process group; let the blocking wait task reap the child.
    drop(input_tx);
    if exit_code.is_none() {
        let _ = killer.kill();
    }
    drop(master);
    let _ = tokio::time::timeout(CLEANUP_TIMEOUT, wait_task).await;

    // The blocking reader/writer tasks finish on their own once the PTY slave
    // closes / the input channel disconnects; detach their handles.
    drop(reader_task);
    drop(writer_task);
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(host: Option<&str>, origin: Option<&str>) -> HeaderMap {
        let mut map = HeaderMap::new();
        if let Some(host) = host {
            map.insert(header::HOST, HeaderValue::from_str(host).unwrap());
        }
        if let Some(origin) = origin {
            map.insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
        }
        map
    }

    #[test]
    fn same_origin_gate_requires_matching_host_and_origin() {
        assert!(
            validate_same_origin(&headers(
                Some("127.0.0.1:8080"),
                Some("http://127.0.0.1:8080")
            ))
            .is_ok()
        );
        assert!(
            validate_same_origin(&headers(
                Some("example.com"),
                Some("https://example.com:443")
            ))
            .is_ok()
        );
        assert!(
            validate_same_origin(&headers(Some("example.com"), Some("https://example.com")))
                .is_ok()
        );

        for (host, origin) in [
            (None, Some("http://127.0.0.1:8080")),
            (Some("127.0.0.1:8080"), None),
            (Some("127.0.0.1:8080"), Some("null")),
            (Some("127.0.0.1:8080"), Some("http://evil.example")),
            (Some("127.0.0.1:8080"), Some("http://127.0.0.1:8081")),
            (Some("127.0.0.1:8080"), Some("https://127.0.0.1")),
            (None, None),
        ] {
            let result = validate_same_origin(&headers(host, origin));
            assert!(result.is_err(), "expected refusal for {host:?}/{origin:?}");
        }
    }

    #[test]
    fn resize_controls_validate_dimensions_and_ignore_invalid_messages() {
        assert_eq!(
            parse_control(r#"{"type":"resize","cols":120,"rows":40}"#),
            Some(Control::Resize {
                cols: 120,
                rows: 40
            })
        );
        assert_eq!(
            parse_control(r#"{"type":"resize","cols":1,"rows":1000,"extra":true}"#),
            Some(Control::Resize {
                cols: 1,
                rows: 1000
            })
        );
        for text in [
            r#"{"type":"resize","cols":0,"rows":40}"#,
            r#"{"type":"resize","cols":120,"rows":0}"#,
            r#"{"type":"resize","cols":1001,"rows":40}"#,
            r#"{"type":"resize","cols":120,"rows":1001}"#,
            r#"{"type":"resize","cols":-1,"rows":40}"#,
            r#"{"type":"resize","cols":120}"#,
            r#"{"type":"other","cols":120,"rows":40}"#,
            r#"{"type":"resize","cols":"120","rows":40}"#,
            r#"not json"#,
            r#""#,
        ] {
            assert_eq!(parse_control(text), None, "{text}");
        }
    }

    #[test]
    fn notices_serialize_with_the_documented_shape() {
        let error: serde_json::Value = serde_json::from_str(&notice_json(&ServerNotice::Error {
            message: "failed to spawn `bash`".to_string(),
        }))
        .unwrap();
        assert_eq!(
            error,
            serde_json::json!({
                "type": "error",
                "message": "failed to spawn `bash`",
            })
        );

        let exit: serde_json::Value =
            serde_json::from_str(&notice_json(&ServerNotice::Exit { code: Some(7) })).unwrap();
        assert_eq!(exit, serde_json::json!({"type": "exit", "code": 7}));

        let signalled: serde_json::Value =
            serde_json::from_str(&notice_json(&ServerNotice::Exit { code: None })).unwrap();
        assert_eq!(signalled, serde_json::json!({"type": "exit", "code": null}));
    }

    #[test]
    fn spawn_failure_names_the_missing_program() {
        let program = "unicron-definitely-missing-shell-for-terminal-test";
        let message = match PtySession::spawn_with_program(program) {
            Ok(_) => panic!("a nonexistent shell must not spawn"),
            Err(message) => message,
        };
        assert!(message.contains(program), "{message}");

        let notice: serde_json::Value = serde_json::from_str(&notice_json(&ServerNotice::Error {
            message: message.clone(),
        }))
        .unwrap();
        assert_eq!(notice["type"], "error");
        assert!(
            notice["message"].as_str().unwrap().contains(program),
            "{notice}"
        );
    }
}
