//! Cheap reachability checks for the bestpractices sidecar and the OpenCode
//! server.
//!
//! The sidecar is the single source of agent guidance and guardrails (spec:
//! agents must not start without it), so `unicron init` refuses to write a
//! configuration that points at an unreachable sidecar. Checks are blocking
//! and bounded by timeouts; callers that are async can wrap them in
//! `tokio::task::spawn_blocking`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The real bestpractices sidecar, used as `unicron init`'s default.
pub const DEFAULT_SIDECAR_SOURCE: &str = "https://github.com/handbrianc/bestpractices";

/// How a sidecar reference is meant to be reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarRef {
    /// A local directory that must exist.
    Local(PathBuf),
    /// A git or https URL (git transport first, plain HTTPS as fallback).
    Remote(String),
}

impl SidecarRef {
    /// Human-readable kind, for `config check` / `status` output.
    pub fn describe(&self) -> &'static str {
        match self {
            SidecarRef::Local(_) => "local directory",
            SidecarRef::Remote(_) => "remote git/https reference",
        }
    }
}

/// Classifies a sidecar reference as a local path or a remote URL.
pub fn classify_sidecar(source: &str) -> SidecarRef {
    if source.contains("://") || source.starts_with("git@") {
        SidecarRef::Remote(source.to_string())
    } else {
        SidecarRef::Local(PathBuf::from(source))
    }
}

/// Verifies the sidecar is reachable. Local references must exist and be
/// directories; remote references are checked with `git ls-remote`, falling
/// back to an HTTPS HEAD for non-git URLs.
pub fn check_sidecar(source: &str) -> Result<SidecarRef, String> {
    match classify_sidecar(source) {
        SidecarRef::Local(path) => check_local_sidecar(&path).map(|()| SidecarRef::Local(path)),
        SidecarRef::Remote(url) => check_remote_sidecar(&url).map(|()| SidecarRef::Remote(url)),
    }
}

fn check_local_sidecar(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!(
            "bestpractices sidecar `{}` does not exist",
            path.display()
        ));
    }
    if !path.is_dir() {
        return Err(format!(
            "bestpractices sidecar `{}` is not a directory",
            path.display()
        ));
    }
    Ok(())
}

fn check_remote_sidecar(url: &str) -> Result<(), String> {
    match git_ls_remote_head(url) {
        Ok(()) => Ok(()),
        Err(git_error) => {
            if url.starts_with("https://") || url.starts_with("http://") {
                match http_head(url) {
                    Ok(()) => Ok(()),
                    Err(http_error) => Err(format!(
                        "bestpractices sidecar `{url}` is unreachable: git ls-remote: {git_error}; https HEAD: {http_error}"
                    )),
                }
            } else {
                Err(format!(
                    "bestpractices sidecar `{url}` is unreachable: git ls-remote: {git_error}"
                ))
            }
        }
    }
}

const GIT_TIMEOUT: Duration = Duration::from_secs(15);

/// The outcome of waiting on a child process under a deadline.
pub(crate) enum ChildWait {
    /// The child exited; its output is collected (success shows in
    /// [`std::process::Output::status`]).
    Done(std::process::Output),
    /// The deadline passed: the child was killed and reaped.
    TimedOut,
    /// Polling or reading the output failed.
    Failed(std::io::Error),
}

/// Runs `child` to completion under `timeout`, polling every 50 ms and
/// killing it at the deadline — the one bounded-child loop the config crate
/// has. Takes the child by value: output is only read after exit, so the
/// piped streams must stay small (or unpiped) — a chatty child could
/// deadlock on a full pipe.
pub(crate) fn wait_with_deadline(mut child: std::process::Child, timeout: Duration) -> ChildWait {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => {
                return match child.wait_with_output() {
                    Ok(output) => ChildWait::Done(output),
                    Err(error) => ChildWait::Failed(error),
                };
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return ChildWait::TimedOut;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(error) => return ChildWait::Failed(error),
        }
    }
}

/// Runs `git ls-remote <url> HEAD` with a bounded runtime and no interactive
/// prompts.
fn git_ls_remote_head(url: &str) -> Result<(), String> {
    let mut command = Command::new("git");
    command
        .args(["ls-remote", url, "HEAD"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env(
            "GIT_SSH_COMMAND",
            "ssh -o BatchMode=yes -o StrictHostKeyChecking=accept-new",
        )
        .env("GIT_HTTP_LOW_SPEED_LIMIT", "1000")
        .env("GIT_HTTP_LOW_SPEED_TIME", "10")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::opencode::strip_human_credentials(&mut command);

    let program = command.get_program().to_string_lossy().into_owned();
    let child = command
        .spawn()
        .map_err(|error| format!("failed to run {program}: {error}"))?;

    // `git ls-remote` output is one line, so the piped stdout cannot fill up
    // while we poll; no deadlock risk from deferred reads.
    match wait_with_deadline(child, GIT_TIMEOUT) {
        ChildWait::Done(output) if output.status.success() => Ok(()),
        ChildWait::Done(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.trim();
            if detail.is_empty() {
                Err(format!("exited with {}", output.status))
            } else {
                Err(detail.to_string())
            }
        }
        ChildWait::TimedOut => Err(format!("timed out after {}s", GIT_TIMEOUT.as_secs())),
        ChildWait::Failed(error) => Err(format!("{program}: {error}")),
    }
}

const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

fn http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(HTTP_TIMEOUT)
        .timeout_connect(HTTP_CONNECT_TIMEOUT)
        .build()
}

/// Any HTTP response — whatever the status — proves something is listening.
fn http_head(url: &str) -> Result<(), String> {
    match http_agent().head(url).call() {
        Ok(_) | Err(ureq::Error::Status(_, _)) => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

/// Verifies the OpenCode server answers at `base_url`. Any HTTP status counts
/// as reachable; only connection/DNS/TLS failures count as unreachable.
pub fn check_opencode(base_url: &str) -> Result<(), String> {
    let url = format!("{}/", base_url.trim_end_matches('/'));
    match http_agent().get(&url).call() {
        Ok(_) | Err(ureq::Error::Status(_, _)) => Ok(()),
        Err(error) => Err(format!(
            "OpenCode server at {base_url} is unreachable: {error}"
        )),
    }
}

/// The dashboard-proxy probe path: the dashboard never claims `/session/…`
/// (its pages, API, and assets live elsewhere), so the request falls through
/// to the OpenCode reverse proxy and OpenCode answers it. Any answer — even
/// OpenCode's own 404 for an unknown session — proves the upstream is up.
const PROXY_PROBE_PATH: &str = "session/__unicron-probe/";

/// Verifies OpenCode answers through the dashboard's reverse proxy at
/// `dashboard_base` — the question that matters when the server self-hosts
/// OpenCode inside a container and does not publish its port to this
/// machine. The proxy's own failure signature (502, its "upstream
/// unreachable" answer) counts as unreachable; every other HTTP answer
/// counts as reachable.
pub fn check_opencode_via_dashboard(dashboard_base: &str) -> Result<(), String> {
    let url = format!(
        "{}/{}/",
        dashboard_base.trim_end_matches('/'),
        PROXY_PROBE_PATH
    );
    match http_agent().get(&url).call() {
        Ok(response) if response.status() == 502 => Err(format!(
            "the dashboard at {dashboard_base} is up, but its OpenCode proxy reports \
             OpenCode unreachable (502)"
        )),
        Ok(_) => Ok(()),
        Err(ureq::Error::Status(502, _)) => Err(format!(
            "the dashboard at {dashboard_base} is up, but its OpenCode proxy reports \
             OpenCode unreachable (502)"
        )),
        Err(ureq::Error::Status(_, _)) => Ok(()),
        Err(error) => Err(format!(
            "the dashboard at {dashboard_base} is unreachable: {error}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "unicron-reachability-test-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn classifies_local_paths_and_remote_urls() {
        assert_eq!(
            classify_sidecar("/tmp/bestpractices"),
            SidecarRef::Local(PathBuf::from("/tmp/bestpractices"))
        );
        assert_eq!(
            classify_sidecar("bestpractices"),
            SidecarRef::Local(PathBuf::from("bestpractices"))
        );
        assert_eq!(
            classify_sidecar("./sidecar"),
            SidecarRef::Local(PathBuf::from("./sidecar"))
        );
        assert_eq!(
            classify_sidecar("https://github.com/handbrianc/bestpractices"),
            SidecarRef::Remote("https://github.com/handbrianc/bestpractices".to_string())
        );
        assert_eq!(
            classify_sidecar("git@github.com:handbrianc/bestpractices.git"),
            SidecarRef::Remote("git@github.com:handbrianc/bestpractices.git".to_string())
        );
        assert_eq!(
            classify_sidecar("ssh://git@github.com/handbrianc/bestpractices.git"),
            SidecarRef::Remote("ssh://git@github.com/handbrianc/bestpractices.git".to_string())
        );
    }

    #[test]
    fn local_sidecar_must_be_an_existing_directory() {
        let dir = temp_dir("local");
        assert!(matches!(
            check_sidecar(dir.to_str().expect("utf-8 path")),
            Ok(SidecarRef::Local(_))
        ));

        let file = dir.join("file.txt");
        std::fs::write(&file, "not a directory").expect("write file");
        let error = check_sidecar(file.to_str().expect("utf-8 path")).expect_err("file");
        assert!(error.contains("not a directory"), "{error}");

        let missing = dir.join("does-not-exist");
        let error = check_sidecar(missing.to_str().expect("utf-8 path")).expect_err("missing");
        assert!(error.contains("does not exist"), "{error}");
    }

    #[test]
    fn opencode_unreachable_reports_a_clear_error() {
        let error = check_opencode("http://127.0.0.1:1").expect_err("closed port");
        assert!(error.contains("unreachable"), "{error}");
        assert!(error.contains("http://127.0.0.1:1"), "{error}");
    }

    /// A stand-in dashboard: answers every connection with `status` after
    /// draining the request, so the socket close is a clean FIN rather than
    /// an RST that could swallow the response (same shape as the opencode
    /// tests' stub).
    fn spawn_stub_dashboard(host: &str, status: u16) -> String {
        use std::io::{Read, Write};
        use std::net::TcpStream;

        fn drain_request(stream: &mut TcpStream) {
            let mut buf = [0u8; 1024];
            let mut seen = 0;
            while seen < buf.len() {
                match stream.read(&mut buf[seen..]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        seen += n;
                        if buf[..seen].windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                    }
                }
            }
        }

        let listener = std::net::TcpListener::bind((host, 0)).expect("bind ephemeral port");
        let port = listener.local_addr().expect("local addr").port();
        let host_in_url = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten().take(8) {
                let mut stream = stream;
                drain_request(&mut stream);
                let _ = stream.write_all(
                    format!("HTTP/1.0 {status} STUB\r\nContent-Length: 0\r\n\r\n").as_bytes(),
                );
            }
        });
        format!("http://{host_in_url}:{port}")
    }

    #[test]
    fn via_dashboard_counts_any_upstream_answer_as_reachable() {
        // 200: OpenCode's SPA page; 404: its answer for an unknown session —
        // both prove the upstream is up behind the proxy.
        let base = spawn_stub_dashboard("127.0.0.1", 200);
        check_opencode_via_dashboard(&base).expect("200 through the proxy");
        let base = spawn_stub_dashboard("127.0.0.1", 404);
        check_opencode_via_dashboard(&base).expect("404 still proves the upstream answers");
    }

    #[test]
    fn via_dashboard_treats_the_proxys_502_as_unreachable() {
        let base = spawn_stub_dashboard("127.0.0.1", 502);
        let error = check_opencode_via_dashboard(&base).expect_err("the proxy's failure answer");
        assert!(error.contains("502"), "{error}");
        assert!(error.contains("proxy"), "{error}");
        assert!(error.contains(&base), "{error}");
    }

    #[test]
    fn via_dashboard_reports_a_closed_dashboard_clearly() {
        let error = check_opencode_via_dashboard("http://127.0.0.1:1").expect_err("closed port");
        assert!(error.contains("unreachable"), "{error}");
        assert!(error.contains("http://127.0.0.1:1"), "{error}");
    }

    #[test]
    fn unreachable_remote_sidecar_reports_a_clear_error() {
        let error = check_sidecar("http://127.0.0.1:1/bestpractices").expect_err("closed port");
        assert!(error.contains("unreachable"), "{error}");
        assert!(error.contains("git ls-remote"), "{error}");
    }
}
