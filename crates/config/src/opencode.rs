//! Bringing up the OpenCode server that `unicron serve` depends on.
//!
//! `serve` builds its services around an OpenCode server it does not own:
//! with nothing listening, the relay subscribes into the void and agent
//! sessions fail later, far from the cause. Autostart makes one command "just
//! work" on a fresh machine: probe first (anything answering HTTP — the
//! Compose case, with OpenCode on the host — means nothing to spawn), then
//! spawn `opencode serve` for loopback endpoints only and poll until it
//! answers. Failure degrades gracefully, matching the crate's stance on an
//! unreachable OpenCode: report loudly, never refuse startup.
//!
//! Everything here is blocking (std Command + ureq), like the reachability
//! checks; async callers wrap it in `tokio::task::spawn_blocking`.
//!
//! OpenCode v2 servers always answer behind HTTP basic auth: `opencode serve`
//! uses `OPENCODE_PASSWORD` when the environment carries one and otherwise
//! generates a fresh random password on every start — which no client could
//! ever know. So a spawned server always gets a password unicron controls:
//! the environment's when there is one, a generated one otherwise, and the
//! outcome hands it back for the client's `with_basic_auth`. Passwords are
//! never printed.

use std::process::Command;
use std::time::{Duration, Instant};

/// Environment knob switching OpenCode autostart off for `unicron serve`:
/// `0`/`false`/`no`/`off` (case-insensitive) disable; unset or anything else
/// enables.
pub const ENV_OPENCODE_AUTOSTART: &str = "UNICRON_OPENCODE_AUTOSTART";

/// Environment knob choosing what `serve` spawns for a local OpenCode
/// endpoint: a binary name on `PATH` or a path. Default `opencode`.
pub const ENV_OPENCODE_BIN: &str = "UNICRON_OPENCODE_BIN";

/// The password environment variables OpenCode v2 servers honor (the first
/// set wins). When one is set, a spawned server inherits it and the client
/// must send it; when neither is set, unicron generates a password and sets
/// it for the child only.
pub const ENV_OPENCODE_PASSWORD: &str = "OPENCODE_PASSWORD";
pub const ENV_OPENCODE_SERVER_PASSWORD: &str = "OPENCODE_SERVER_PASSWORD";

/// The OpenCode binary spawned when autostart kicks in.
pub const DEFAULT_OPENCODE_BIN: &str = "opencode";

/// How long a spawned server gets to answer before it is killed again.
pub const DEFAULT_OPENCODE_WAIT: Duration = Duration::from_secs(15);

/// The port used when the configured URL carries none (OpenCode's own
/// default).
const DEFAULT_OPENCODE_PORT: u16 = 4096;

/// Poll cadence while waiting for a spawned server to answer.
const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// The outcome of making sure an OpenCode server answers at the configured
/// URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenCodeProvisioned {
    /// Something already answers at the URL — nothing was spawned. This is
    /// what keeps Compose unchanged: the host's server is reachable, so the
    /// container spawns nothing.
    AlreadyRunning,
    /// A fresh `opencode serve` child was spawned and now answers. The
    /// password is the one the child was started with (the environment's, or
    /// a generated one unicron set for the child alone) — the client needs
    /// it for basic auth; it is never printed.
    Spawned {
        pid: u32,
        base_url: String,
        password: Option<String>,
    },
    /// Autostart is disabled by `UNICRON_OPENCODE_AUTOSTART`; `serve`
    /// proceeds silently — the operator opted out.
    Disabled,
    /// Nothing answers and nothing could be started. `serve` continues
    /// (graceful degradation) and reports the reason.
    Unavailable { reason: String },
}

/// Ensures an OpenCode server answers at `base_url`, reading the autostart
/// knobs (`UNICRON_OPENCODE_AUTOSTART`, `UNICRON_OPENCODE_BIN`) and the
/// OpenCode password variables from the environment once. See
/// [`ensure_opencode_with`] for the mechanics; `serve` calls this through
/// `tokio::task::spawn_blocking`.
pub fn ensure_opencode(base_url: &str) -> OpenCodeProvisioned {
    let autostart = parse_autostart(std::env::var(ENV_OPENCODE_AUTOSTART).ok().as_deref());
    let bin = std::env::var(ENV_OPENCODE_BIN).unwrap_or_else(|_| DEFAULT_OPENCODE_BIN.to_string());
    let env_password = std::env::var(ENV_OPENCODE_PASSWORD)
        .or_else(|_| std::env::var(ENV_OPENCODE_SERVER_PASSWORD))
        .ok()
        .filter(|value| !value.is_empty());
    ensure_opencode_with(
        base_url,
        autostart,
        &bin,
        DEFAULT_OPENCODE_WAIT,
        env_password.as_deref(),
    )
}

/// Ensures an OpenCode server answers at `base_url`: an already-running
/// server wins, otherwise a local one is spawned and polled until it answers
/// or `wait` elapses. `env_password` is the OpenCode password the environment
/// carries (`None` when none does): the spawned server then runs with it, or
/// with a generated one. Fully explicit so it can be tested without touching
/// process env; `ensure_opencode` is the env-reading wrapper.
pub fn ensure_opencode_with(
    base_url: &str,
    autostart: bool,
    bin: &str,
    wait: Duration,
    env_password: Option<&str>,
) -> OpenCodeProvisioned {
    // The operator opted out: touch nothing, probe nothing.
    if !autostart {
        return OpenCodeProvisioned::Disabled;
    }
    // Anything answering HTTP is an OpenCode server already — no spawn, no
    // wait. This is what makes Compose work unchanged.
    if crate::reachability::check_opencode(base_url).is_ok() {
        return OpenCodeProvisioned::AlreadyRunning;
    }
    // The child would bind `host` here, so only loopback endpoints qualify:
    // a remote host needs its server started on that machine, not spawned
    // from this one.
    let Some((host, port)) = parse_host_port(base_url) else {
        return OpenCodeProvisioned::Unavailable {
            reason: format!(
                "`{base_url}` is not a usable http(s) URL — autostart only supports local endpoints"
            ),
        };
    };
    if !is_loopback_host(&host) {
        return OpenCodeProvisioned::Unavailable {
            reason: format!(
                "autostart only supports local endpoints; `{base_url}` does not point at this machine"
            ),
        };
    }
    let port = port.to_string();

    // stdio stays inherited on purpose (OpenCode's banner and errors land in
    // unicron's terminal) and the child joins unicron's process group, so
    // Ctrl-C reaches both. No `kill_on_drop`: the server outlives the handle.
    // The password is always set explicitly on the child (the environment's
    // when one exists — same value it would inherit — or a generated one),
    // so the server unicron talks to is never one whose password nobody
    // knows.
    let password = spawn_password(env_password);
    let mut child = match Command::new(bin)
        .args([
            "serve",
            "--hostname",
            host.as_str(),
            "--port",
            port.as_str(),
        ])
        .env(ENV_OPENCODE_PASSWORD, &password)
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            return OpenCodeProvisioned::Unavailable {
                reason: format!("failed to spawn `{bin} serve`: {error}"),
            };
        }
    };

    // Poll until the server answers, the child dies (port conflict, bad flag
    // — report early instead of burning the whole wait), or the deadline
    // passes. A child that runs but never answers is not "running": kill it
    // so no half-up server stays bound to the port.
    let deadline = Instant::now() + wait;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return OpenCodeProvisioned::Unavailable {
                    reason: format!(
                        "spawned `{bin} serve` exited with {status} before answering — likely a port conflict on {host}:{port}"
                    ),
                };
            }
            Ok(None) => {}
            Err(error) => {
                return OpenCodeProvisioned::Unavailable {
                    reason: format!("spawned `{bin} serve` could not be polled: {error}"),
                };
            }
        }
        if Instant::now() >= deadline {
            let pid = child.id();
            let _ = child.kill();
            let _ = child.wait();
            return OpenCodeProvisioned::Unavailable {
                reason: format!(
                    "spawned `{bin} serve` (pid {pid}) did not answer within {}s",
                    wait.as_secs()
                ),
            };
        }
        if crate::reachability::check_opencode(base_url).is_ok() {
            return OpenCodeProvisioned::Spawned {
                pid: child.id(),
                base_url: base_url.to_string(),
                password: Some(password),
            };
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// Extracts `(host, port)` from an `http(s)://host[:port][/…]` URL, hand
/// parsed on purpose: the config crate has no URL dependency, and autostart
/// only ever deals with the plain endpoint URLs the configuration carries.
/// The host comes back without IPv6 brackets — that is what `--hostname`
/// wants. `None` for anything else (no scheme, empty host, bad port).
fn parse_host_port(base_url: &str) -> Option<(String, u16)> {
    let rest = base_url
        .strip_prefix("http://")
        .or_else(|| base_url.strip_prefix("https://"))?;
    // The authority is everything up to the first `/` (or the end).
    let authority = rest.split('/').next()?;
    if authority.is_empty() {
        return None;
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        // `[::1]:4096` — split at `]`, keep the bracketless host.
        let (host, after) = bracketed.split_once(']')?;
        (host, after.strip_prefix(':').unwrap_or(""))
    } else {
        authority.split_once(':').unwrap_or((authority, ""))
    };
    if host.is_empty() {
        return None;
    }
    match port.parse::<u16>() {
        Ok(port) => Some((host.to_string(), port)),
        // No port in the URL: OpenCode's default.
        Err(_) if port.is_empty() => Some((host.to_string(), DEFAULT_OPENCODE_PORT)),
        Err(_) => None,
    }
}

/// The hosts autostart is willing to spawn a server for, kept to the literal
/// loopback names: anything else should be started by the operator on that
/// machine, not from here.
fn is_loopback_host(host: &str) -> bool {
    matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "::1" | "localhost"
    )
}

/// `0/false/no/off` (case-insensitive) disable; unset or anything else
/// enables. Pure so it can be tested without touching process env.
fn parse_autostart(value: Option<&str>) -> bool {
    !matches!(
        value.map(str::to_ascii_lowercase).as_deref(),
        Some("0" | "false" | "no" | "off")
    )
}

/// The password a spawned server runs with: the environment's when it
/// carries one, otherwise a generated one (a UUIDv4 — 32 hex characters,
/// unpredictable enough for a loopback endpoint). Always `Some`: a spawned
/// v2 server without a known password would 401 every client call.
fn spawn_password(env_password: Option<&str>) -> String {
    env_password
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    /// A stand-in OpenCode server: answers every connection with a bare
    /// `200` after draining the request, so the socket close is a clean FIN
    /// rather than an RST that could swallow the response. Any HTTP answer
    /// counts as reachable, which is all `check_opencode` asks for.
    fn spawn_stub_opencode(host: &str) -> String {
        let listener = std::net::TcpListener::bind((host, 0)).expect("bind ephemeral port");
        let port = listener.local_addr().expect("local addr").port();
        // IPv6 literals are bracketed in URLs, never in the bind call.
        let host_in_url = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten().take(8) {
                let mut stream = stream;
                drain_request(&mut stream);
                let _ = stream.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 0\r\n\r\n");
            }
        });
        format!("http://{host_in_url}:{port}")
    }

    /// Reads until the request headers end (best effort) so the answer is
    /// written to a socket whose request has been fully consumed.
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

    #[test]
    fn already_running_server_is_not_spawned_again() {
        let url = spawn_stub_opencode("127.0.0.1");
        // `/bin/true` exits instantly: a spawn would be reported as
        // Unavailable, so AlreadyRunning proves the probe short-circuited.
        assert_eq!(
            ensure_opencode_with(&url, true, "/bin/true", Duration::from_secs(5), None),
            OpenCodeProvisioned::AlreadyRunning
        );
    }

    #[test]
    fn autostart_disabled_reports_disabled_without_probing() {
        // Port 1 is unreachable here; Disabled must not even look.
        assert_eq!(
            ensure_opencode_with(
                "http://127.0.0.1:1",
                false,
                "/bin/true",
                Duration::from_secs(1),
                None
            ),
            OpenCodeProvisioned::Disabled
        );
    }

    #[test]
    fn child_that_exits_early_is_reported_not_waited_out() {
        let outcome = ensure_opencode_with(
            "http://127.0.0.1:1",
            true,
            "/bin/true",
            Duration::from_secs(1),
            None,
        );
        let OpenCodeProvisioned::Unavailable { reason } = outcome else {
            panic!("expected Unavailable, got {outcome:?}");
        };
        // `/bin/true` exits immediately; the reason must say so (most likely
        // a port conflict) instead of burning the whole wait.
        assert!(reason.contains("exited"), "{reason}");
    }

    #[test]
    fn non_loopback_endpoint_is_reported_not_spawned() {
        let outcome = ensure_opencode_with(
            "http://example.com:4096",
            true,
            "/bin/true",
            Duration::from_secs(1),
            None,
        );
        let OpenCodeProvisioned::Unavailable { reason } = outcome else {
            panic!("expected Unavailable, got {outcome:?}");
        };
        // No spawn is attempted for remote hosts; the reason says autostart
        // is local-only.
        assert!(reason.contains("local endpoints"), "{reason}");
    }

    #[test]
    fn spawned_servers_always_carry_a_known_password() {
        // The environment's password is passed through unchanged…
        assert_eq!(spawn_password(Some("from-env")), "from-env");
        // …and without one, a generated password comes back — never empty,
        // and never a fixed value a stranger could guess.
        let generated = spawn_password(None);
        assert!(!generated.is_empty(), "a generated password is never empty");
        assert_ne!(generated, spawn_password(None), "each start gets its own");
    }

    #[test]
    fn autostart_flag_parsing_matches_the_documented_values() {
        // `0/false/no/off` disable, case-insensitive.
        for value in ["0", "false", "no", "off", "FALSE", "No", "OFF"] {
            assert!(!parse_autostart(Some(value)), "`{value}` must disable");
        }
        // Unset — and anything else — enables.
        assert!(parse_autostart(None));
        for value in ["", "1", "true", "yes", "on", "sure"] {
            assert!(parse_autostart(Some(value)), "`{value}` must enable");
        }
    }

    #[test]
    fn parses_the_endpoint_urls_autostart_accepts() {
        assert_eq!(
            parse_host_port("http://127.0.0.1:4096"),
            Some(("127.0.0.1".to_string(), 4096))
        );
        // No port: OpenCode's default.
        assert_eq!(
            parse_host_port("https://localhost/"),
            Some(("localhost".to_string(), DEFAULT_OPENCODE_PORT))
        );
        // IPv6 literals lose their brackets.
        assert_eq!(
            parse_host_port("http://[::1]:4096/"),
            Some(("::1".to_string(), 4096))
        );
        // Anything without an http(s) scheme or with a bad port is unusable.
        assert_eq!(parse_host_port("localhost:4096"), None);
        assert_eq!(parse_host_port("http://"), None);
        assert_eq!(parse_host_port("http://host:notaport"), None);
    }
}
