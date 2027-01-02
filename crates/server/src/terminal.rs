//! The opt-in host shell terminal: a same-origin WebSocket backed by a real
//! pseudo-terminal running interactive `bash` as the Unicron process user in
//! the server's working directory and environment (with human-only credentials
//! stripped from the child).
//!
//! WebSocket protocol (mirrored by `crates/server/assets/terminal/terminal.js`):
//! - Client -> server binary frames: raw terminal input bytes (xterm `onData`
//!   UTF-8 encoded), written verbatim to the PTY.
//! - Client -> server text frames: JSON control messages:
//!   `{"type":"resize","cols":<u16>,"rows":<u16>}`. Container dimensions must
//!   be in `1..=1000`; invalid dimensions and unknown messages are ignored.
//!   `{"type":"ack","bytes":<u32>}` acknowledges consumed PTY output bytes so
//!   the relay can bound browser-side xterm write backpressure.
//! - Server -> client binary frames: raw PTY output bytes, never converted to
//!   text.
//! - Server -> client text frames: JSON notices, e.g.
//!   `{"type":"error","message":"..."}` for spawn/setup failures and
//!   `{"type":"exit","code":<i32|null>}` before closing when the shell exits.
//!
//! The endpoint is enabled by default unless the persisted UI opt-out or an
//! explicit `UNICRON_TERMINAL` override disables it (fail-closed),
//! refuses missing/cross-origin/untrusted browsers with `403` before allocating
//! a PTY (trusted Host/Origin allowlist independent of request headers,
//! defaulting to loopback names/IPs plus configured hosts), and cleans up the
//! child, PTY reader/writer tasks, and child reap task when either side exits
//! or disconnects.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::IpAddr;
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
use unicron_config::opencode::HUMAN_CREDENTIAL_ENV_VARS;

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

/// Bounded input/output channels: the relay forwards sends without blocking
/// output/control processing, so PTY output is lossless while memory stays
/// bounded.
const INPUT_CAPACITY: usize = 64;
const OUTPUT_CAPACITY: usize = 128;

/// Bound locally buffered client input while the PTY writer is blocked (for
/// example a large paste into a raw-mode program that is not reading).
const MAX_PENDING_INPUT_BYTES: usize = 8 * 1024 * 1024;

/// Browser-side xterm queues parses asynchronously (with a 50 MB pending-write
/// limit); cap unacknowledged output handed to it far below that limit.
const MAX_UNACKED_OUTPUT: usize = 1024 * 1024;

/// Queue between the relay loop and the dedicated socket writer task.
const OUTBOUND_CAPACITY: usize = 16;

/// After the child exits, let already-buffered PTY output flush before the
/// exit notice and close frame are sent. This is an idle-only window: it
/// starts only once all queued output has been forwarded and acknowledged, so
/// it never counts time blocked on WebSocket sends or discards queued output.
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
        // explicitly so the shell starts where Unicron is running. Human-only
        // credentials stay server-side and are removed from the shell child.
        let cwd = std::env::current_dir()
            .map_err(|error| format!("failed to resolve the server working directory: {error}"))?;
        let mut command = CommandBuilder::new(program);
        command.cwd(cwd);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        for variable in HUMAN_CREDENTIAL_ENV_VARS {
            command.env_remove(variable);
        }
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
    #[serde(rename = "ack")]
    Ack { bytes: u32 },
}

/// A validated control message parsed from a client text frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Control {
    Resize { cols: u16, rows: u16 },
    Ack { bytes: u32 },
}

fn parse_control(text: &str) -> Option<Control> {
    let raw: ClientControl = serde_json::from_str(text).ok()?;
    match raw {
        ClientControl::Resize { cols, rows } => {
            let valid = (MIN_DIMENSION..=MAX_DIMENSION).contains(&cols)
                && (MIN_DIMENSION..=MAX_DIMENSION).contains(&rows);
            valid.then_some(Control::Resize { cols, rows })
        }
        ClientControl::Ack { bytes } => (bytes > 0).then_some(Control::Ack { bytes }),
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

/// Canonical comparison form for a host name or IP literal (lowercase, IP
/// parsed/canonicalized, brackets and a trailing DNS dot removed).
fn canonical_host(raw: &str) -> Option<String> {
    let host = raw
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    if host.is_empty() {
        return None;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Some(ip.to_string());
    }
    Some(host.to_ascii_lowercase())
}

/// Canonical host from a bare HTTP authority (`host`, `host:port`,
/// `[ipv6]:port`). Rejects paths/queries/userinfo so a malformed header cannot
/// smuggle a different authority past the allowlist check.
fn canonical_host_from_authority(authority: &str) -> Option<String> {
    let trimmed = authority.trim();
    if trimmed.is_empty() {
        return None;
    }
    // A bare IPv6 literal without brackets is parsed directly.
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Some(ip.to_string());
    }
    let url = reqwest::Url::parse(&format!("http://{trimmed}")).ok()?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return None;
    }
    canonical_host(url.host_str()?)
}

/// Canonical host from a browser `Origin` (`http`/`https` only).
fn canonical_origin_host(origin: &str) -> Option<String> {
    let url = reqwest::Url::parse(origin.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    canonical_host(url.host_str()?)
}

/// Canonical host from a configured allowlist entry (hostname/IP, optionally
/// with a port or full origin URL; the port is not part of the host match).
fn canonical_allowed_entry(entry: &str) -> Option<String> {
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(host) = canonical_host_from_authority(trimmed) {
        return Some(host);
    }
    if trimmed.contains("://")
        && let Ok(url) = reqwest::Url::parse(trimmed)
    {
        return canonical_host(url.host_str()?);
    }
    None
}

fn host_is_loopback(host: &str) -> bool {
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.is_loopback(),
        Ok(IpAddr::V6(v6)) => {
            v6.is_loopback() || v6.to_ipv4().is_some_and(|mapped| mapped.is_loopback())
        }
        Err(_) => false,
    }
}

fn host_is_trusted(host: &str, trusted_hosts: &[String]) -> bool {
    if host_is_loopback(host) {
        return true;
    }
    trusted_hosts
        .iter()
        .filter_map(|entry| canonical_allowed_entry(entry))
        .any(|allowed| allowed == host)
}

/// Validate the same-origin browser gate: require a `Host` header and a
/// present, valid `Origin` whose authority matches it (using the proxy's
/// normalization), and require both hosts to be in the server-configured
/// trusted allowlist (loopback names/IPs by default). Checking the allowlist
/// independent of the request headers blocks DNS-rebinding origins that match
/// on both headers. Returns a clear refusal explanation on failure.
pub(crate) fn validate_same_origin(
    headers: &HeaderMap,
    trusted_hosts: &[String],
) -> Result<(), String> {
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
    let host_name = canonical_host_from_authority(host).ok_or_else(|| {
        format!("host terminal refused: malformed Host `{host}`; same-origin request required")
    })?;
    let origin_name = canonical_origin_host(origin).ok_or_else(|| {
        format!(
            "host terminal refused: malformed Origin `{origin}`; the terminal requires a \
             same-origin browser Origin"
        )
    })?;
    if !crate::proxy::origin_matches_host(origin, host) {
        return Err(format!(
            "host terminal refused: Origin `{origin}` is not same-origin with Host `{host}`"
        ));
    }
    if !host_is_trusted(&host_name, trusted_hosts) {
        return Err(format!(
            "host terminal refused: Host `{host}` is not in the trusted host allowlist; \
             the terminal is limited to loopback names/IPs and configured hosts"
        ));
    }
    if !host_is_trusted(&origin_name, trusted_hosts) {
        return Err(format!(
            "host terminal refused: Origin `{origin}` is not in the trusted host allowlist; \
             the terminal is limited to loopback names/IPs and configured hosts"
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
    // the clear disabled refusal, never an upgrade or shell spawn. Resolve
    // the effective state per request (explicit environment override >
    // persisted UI opt-out > default enabled) so toggling the persisted
    // setting takes effect immediately.
    match services.effective_terminal_enabled().await {
        Ok(true) => {}
        Ok(false) => {
            return (
                StatusCode::NOT_FOUND,
                "the host terminal is disabled by persisted settings (host shell opt-out) \
                 or an explicit UNICRON_TERMINAL environment override; re-enable it in \
                 persisted settings or set UNICRON_TERMINAL=1",
            )
                .into_response();
        }
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("host terminal state unavailable: {error}"),
            )
                .into_response();
        }
    }

    // Same-origin gate before accepting the upgrade: no PTY is allocated for
    // a missing, malformed, cross-origin, or untrusted-host browser request.
    if let Err(refusal) = validate_same_origin(&headers, &services.terminal_allowed_hosts) {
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

/// Outbound socket messages handled by the dedicated socket writer task.
enum Outbound {
    Binary(Vec<u8>),
    Text(String),
    Close(CloseFrame),
}

/// Relay raw WebSocket/PTY bytes and control messages until the shell exits
/// or the client closes, then tear down the child and PTY resources.
///
/// Pending input forwarding, output acknowledgement backpressure, and output
/// flushing are all independently selectable alongside PTY events and client
/// reads, so a stalled PTY writer or slow browser socket cannot stop close
/// frame handling or discard queued output.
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

    let pty_writer_task = tokio::task::spawn_blocking(move || {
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

    let (sender, mut receiver) = socket.split();
    let (outbound_tx, mut outbound_rx) = mpsc::channel::<Outbound>(OUTBOUND_CAPACITY);
    let mut socket_writer_task = tokio::spawn(async move {
        let mut sender = sender;
        while let Some(outbound) = outbound_rx.recv().await {
            let message = match outbound {
                Outbound::Binary(bytes) => Message::Binary(bytes.into()),
                Outbound::Text(text) => Message::Text(text.into()),
                Outbound::Close(frame) => Message::Close(Some(frame)),
            };
            if sender.send(message).await.is_err() {
                break;
            }
        }
        let _ = sender.flush().await;
    });

    let mut exit_code: Option<Option<i32>> = None;
    let mut reader_done = false;
    let mut drain_deadline: Option<tokio::time::Instant> = None;
    let mut pending_output: Option<Vec<u8>> = None;
    let mut outstanding_output: usize = 0;
    let mut pending_input: VecDeque<Vec<u8>> = VecDeque::new();
    let mut pending_input_bytes: usize = 0;

    loop {
        tokio::select! {
            event = output_rx.recv(), if pending_output.is_none() => {
                match event {
                    Some(PtyEvent::Output(bytes)) => {
                        pending_output = Some(bytes);
                    }
                    Some(PtyEvent::ReaderDone) => {
                        reader_done = true;
                    }
                    Some(PtyEvent::Exit(code)) => {
                        exit_code = Some(code);
                    }
                    None => break,
                }
            }
            permit = outbound_tx.reserve(), if pending_output.as_ref().is_some_and(|bytes| {
                outstanding_output.saturating_add(bytes.len()) <= MAX_UNACKED_OUTPUT
            }) => {
                match permit {
                    Ok(permit) => {
                        let bytes = pending_output.take().expect("pending output exists");
                        outstanding_output = outstanding_output.saturating_add(bytes.len());
                        permit.send(Outbound::Binary(bytes));
                    }
                    Err(_) => break,
                }
            }
            permit = input_tx.reserve(), if pending_input_bytes > 0 => {
                match permit {
                    Ok(permit) => {
                        let chunk = pending_input.pop_front().expect("pending input exists");
                        pending_input_bytes -= chunk.len();
                        permit.send(chunk);
                    }
                    Err(_) => break,
                }
            }
            message = receiver.next() => {
                match message {
                    Some(Ok(Message::Binary(bytes))) => {
                        let chunk = bytes.to_vec();
                        if pending_input.is_empty() {
                            match input_tx.try_send(chunk) {
                                Ok(()) => {}
                                Err(mpsc::error::TrySendError::Full(chunk)) => {
                                    pending_input_bytes =
                                        pending_input_bytes.saturating_add(chunk.len());
                                    pending_input.push_back(chunk);
                                }
                                Err(mpsc::error::TrySendError::Closed(_)) => break,
                            }
                        } else {
                            pending_input_bytes =
                                pending_input_bytes.saturating_add(chunk.len());
                            pending_input.push_back(chunk);
                        }
                        if pending_input_bytes > MAX_PENDING_INPUT_BYTES {
                            break;
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        if let Some(control) = parse_control(text.as_str()) {
                            match control {
                                Control::Resize { cols, rows } => {
                                    let _ = master.resize(PtySize {
                                        rows,
                                        cols,
                                        pixel_width: 0,
                                        pixel_height: 0,
                                    });
                                }
                                Control::Ack { bytes } => {
                                    outstanding_output =
                                        outstanding_output.saturating_sub(bytes as usize);
                                }
                            }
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
            }, if drain_deadline.is_some()
                && pending_output.is_none()
                && outstanding_output == 0
                && output_rx.is_empty() => {
                break;
            }
            _ = outbound_tx.closed() => break,
        }
        if exit_code.is_some() && reader_done && pending_output.is_none() {
            break;
        }
        // Idle-only drain window: only arm once the child has exited, the PTY
        // reader is still draining, and no output is queued, pending, or
        // unacknowledged. Activity clears it again next iteration.
        let drain_idle = exit_code.is_some()
            && !reader_done
            && pending_output.is_none()
            && outstanding_output == 0
            && output_rx.is_empty();
        if drain_idle {
            if drain_deadline.is_none() {
                drain_deadline = Some(tokio::time::Instant::now() + DRAIN_WINDOW);
            }
        } else {
            drain_deadline = None;
        }
    }

    if let Some(code) = exit_code {
        let notice = notice_json(&ServerNotice::Exit { code });
        let _ = tokio::time::timeout(CLEANUP_TIMEOUT, async {
            let _ = outbound_tx.send(Outbound::Text(notice)).await;
            let _ = outbound_tx
                .send(Outbound::Close(CloseFrame {
                    code: close_code::NORMAL,
                    reason: "".into(),
                }))
                .await;
        })
        .await;
    }
    drop(outbound_tx);
    if tokio::time::timeout(CLEANUP_TIMEOUT, &mut socket_writer_task)
        .await
        .is_err()
    {
        socket_writer_task.abort();
    }

    // Teardown: dropping the input sender stops the PTY writer task; kill the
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
    drop(pty_writer_task);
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
        for (host, origin) in [
            ("127.0.0.1:8080", "http://127.0.0.1:8080"),
            ("localhost:8080", "http://localhost:8080"),
            ("[::1]:8080", "http://[::1]:8080"),
        ] {
            assert!(
                validate_same_origin(&headers(Some(host), Some(origin)), &[]).is_ok(),
                "expected loopback trust for {host:?}/{origin:?}"
            );
        }
        // Non-loopback hosts require explicit server-side allowlisting, even
        // when Host and Origin agree (DNS-rebinding defense).
        assert!(
            validate_same_origin(
                &headers(Some("example.com"), Some("https://example.com")),
                &[]
            )
            .is_err()
        );
        assert!(
            validate_same_origin(
                &headers(Some("evil.example"), Some("http://evil.example")),
                &[]
            )
            .is_err()
        );
        let trusted = vec!["example.com".to_string()];
        assert!(
            validate_same_origin(
                &headers(Some("example.com"), Some("https://example.com:443")),
                &trusted
            )
            .is_ok()
        );
        assert!(
            validate_same_origin(
                &headers(Some("example.com"), Some("https://example.com")),
                &trusted
            )
            .is_ok()
        );
        assert!(
            validate_same_origin(
                &headers(Some("sub.example.com"), Some("https://sub.example.com")),
                &trusted
            )
            .is_err()
        );

        for (host, origin) in [
            (None, Some("http://127.0.0.1:8080")),
            (Some("127.0.0.1:8080"), None),
            (Some("127.0.0.1:8080"), Some("null")),
            (Some("127.0.0.1:8080"), Some("http://evil.example")),
            (Some("127.0.0.1:8080"), Some("http://127.0.0.1:8081")),
            (Some("127.0.0.1:8080"), Some("https://127.0.0.1")),
            (Some("127.0.0.1:8080"), Some("ftp://127.0.0.1:8080")),
            (Some("evil.example:8080"), Some("http://evil.example:8080")),
            (None, None),
        ] {
            let result = validate_same_origin(&headers(host, origin), &[]);
            assert!(result.is_err(), "expected refusal for {host:?}/{origin:?}");
        }
    }

    #[test]
    fn allowed_host_entries_ignore_ports_and_match_ips_and_hostnames() {
        let trusted = vec![
            "dashboard.example:8443".to_string(),
            "192.168.0.26".to_string(),
            "[::1]:9000".to_string(),
            "https://full.example".to_string(),
        ];
        assert!(host_is_trusted("dashboard.example", &trusted));
        assert!(!host_is_trusted("dashboard.example", &[]));
        assert!(host_is_trusted("192.168.0.26", &trusted));
        assert!(host_is_trusted("::1", &trusted));
        assert!(host_is_trusted("full.example", &trusted));
        assert!(!host_is_trusted("evil.example", &trusted));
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
        assert_eq!(
            parse_control(r#"{"type":"ack","bytes":8192}"#),
            Some(Control::Ack { bytes: 8192 })
        );
        for text in [
            r#"{"type":"resize","cols":0,"rows":40}"#,
            r#"{"type":"resize","cols":120,"rows":0}"#,
            r#"{"type":"resize","cols":1001,"rows":40}"#,
            r#"{"type":"resize","cols":120,"rows":1001}"#,
            r#"{"type":"resize","cols":-1,"rows":40}"#,
            r#"{"type":"resize","cols":120}"#,
            r#"{"type":"ack","bytes":0}"#,
            r#"{"type":"ack","bytes":-1}"#,
            r#"{"type":"ack","bytes":"8192"}"#,
            r#"{"type":"ack"}"#,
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
