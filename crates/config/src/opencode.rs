//! Bringing up the OpenCode server that `unicron serve` depends on.
//!
//! `serve` builds its services around an OpenCode server it does not own:
//! with nothing listening, the relay subscribes into the void and agent
//! sessions fail later, far from the cause. Autostart makes one command "just
//! work" on a fresh machine: probe first (anything answering HTTP — the
//! Compose case, with OpenCode on the host — means nothing to spawn), then
//! spawn `opencode serve` for local endpoints only and poll until it
//! answers. Failure degrades gracefully, matching the crate's stance on an
//! unreachable OpenCode: report loudly, never refuse startup.
//!
//! Two endpoint rules keep the spawn, the polling, and the client on the
//! same address: [`normalize_opencode_url`] inserts OpenCode's default port
//! when a configured URL omits one (an implicit `http://localhost` would
//! otherwise spawn on 4096 while every HTTP client tried port 80), and the
//! spawn only runs for this machine's addresses — the loopback names plus
//! the unspecified address, which is how a container binds all of its
//! interfaces so a published port can reach the server.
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

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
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

/// The basic-auth username environment variable for an already-running
/// OpenCode server (a spawned one gets unicron's own credentials).
pub const ENV_OPENCODE_USERNAME: &str = "OPENCODE_USERNAME";

/// Environment variable carrying human-only authorization grants for browser
/// verification sign-off/waiver actions. The server reads it for the dashboard
/// but it must never reach the agent-accessible OpenCode server process.
pub const ENV_HUMAN_CREDENTIALS: &str = "UNICRON_HUMAN_CREDENTIALS";

/// All environment variables that hold human-only authorization credentials
/// and therefore must be removed from any spawned child process (agent,
/// OpenCode, host tool, or shell) that could run alongside an agent.
pub const HUMAN_CREDENTIAL_ENV_VARS: &[&str] = &[ENV_HUMAN_CREDENTIALS];

/// Remove human-only authorization credentials from a child command's
/// environment before spawning it.
pub fn strip_human_credentials(command: &mut Command) {
    for variable in HUMAN_CREDENTIAL_ENV_VARS {
        command.env_remove(variable);
    }
}

/// The basic-auth username used when [`ENV_OPENCODE_USERNAME`] is unset —
/// OpenCode v2's own default.
pub const DEFAULT_OPENCODE_USERNAME: &str = "opencode";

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
/// URL, plus the spawned child when there is one: `serve` keeps the child so
/// a later startup failure can stop it — an orphaned server would hold the
/// port with a generated password nobody can retrieve.
pub struct ProvisionedOpenCode {
    pub outcome: OpenCodeProvisioned,
    pub child: Option<Child>,
}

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
    /// it for basic auth; `generated` distinguishes the two so `serve` can
    /// hand a generated password to the operator once (they need it to
    /// authenticate a browser to the web UI) without echoing one the
    /// environment already chose.
    Spawned {
        pid: u32,
        base_url: String,
        password: String,
        generated: bool,
    },
    /// Autostart is disabled by `UNICRON_OPENCODE_AUTOSTART`; `serve`
    /// proceeds silently — the operator opted out.
    Disabled,
    /// Nothing answers and nothing could be started. `serve` continues
    /// (graceful degradation) and reports the reason.
    Unavailable { reason: String },
}

/// The endpoint URL with an explicit port: a configured URL that omits the
/// port gets OpenCode's default, so the spawn, the polling, and every HTTP
/// client address the same server (an implicit `http://localhost` would
/// otherwise mean port 80 to the clients and 4096 to the spawn). Anything
/// without an http(s) scheme comes back unchanged — the spawn path rejects
/// it as unusable anyway.
pub fn normalize_opencode_url(base_url: &str) -> String {
    let (scheme, rest) = match base_url.split_once("://") {
        Some((scheme, rest)) if scheme == "http" || scheme == "https" => (scheme, rest),
        _ => return base_url.to_string(),
    };
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, Some(path)),
        None => (rest, None),
    };
    // The authority carries no port when nothing follows the host — except
    // for a bracketed IPv6 literal, whose port comes after `]`.
    let has_port = match authority.strip_prefix('[') {
        Some(bracketed) => bracketed.contains("]:"),
        None => authority.contains(':'),
    };
    if has_port || authority.is_empty() {
        return base_url.to_string();
    }
    match path {
        Some(path) => format!("{scheme}://{authority}:{DEFAULT_OPENCODE_PORT}/{path}"),
        None => format!("{scheme}://{authority}:{DEFAULT_OPENCODE_PORT}"),
    }
}

/// Ensures an OpenCode server answers at `base_url`, reading the autostart
/// knobs (`UNICRON_OPENCODE_AUTOSTART`, `UNICRON_OPENCODE_BIN`) and the
/// OpenCode password variables from the environment once. See
/// [`ensure_opencode_with`] for the mechanics; `serve` calls this through
/// `tokio::task::spawn_blocking`.
pub fn ensure_opencode(base_url: &str) -> ProvisionedOpenCode {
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
) -> ProvisionedOpenCode {
    let no_child = || ProvisionedOpenCode {
        outcome: OpenCodeProvisioned::Disabled,
        child: None,
    };
    // The operator opted out: touch nothing, probe nothing.
    if !autostart {
        return no_child();
    }
    // The URL every step works with — spawn, poll, and the base_url handed
    // back to the client all name the same port.
    let base_url = normalize_opencode_url(base_url);
    // Anything answering HTTP is an OpenCode server already — no spawn, no
    // wait. This is what makes Compose work unchanged.
    if crate::reachability::check_opencode(&base_url).is_ok() {
        return ProvisionedOpenCode {
            outcome: OpenCodeProvisioned::AlreadyRunning,
            child: None,
        };
    }
    // The child would bind `host` here, so only this machine's addresses
    // qualify: a remote host needs its server started on that machine, not
    // spawned from this one.
    let Some((host, port)) = parse_host_port(&base_url) else {
        return ProvisionedOpenCode {
            outcome: OpenCodeProvisioned::Unavailable {
                reason: format!(
                    "`{base_url}` is not a usable http(s) URL — autostart only supports local endpoints"
                ),
            },
            child: None,
        };
    };
    if !is_local_host(&host) {
        return ProvisionedOpenCode {
            outcome: OpenCodeProvisioned::Unavailable {
                reason: format!(
                    "autostart only supports local endpoints; `{base_url}` does not point at this machine"
                ),
            },
            child: None,
        };
    }
    let port = port.to_string();

    let executable = match resolve_executable(bin) {
        Ok(executable) => executable,
        Err(error) => {
            return ProvisionedOpenCode {
                outcome: OpenCodeProvisioned::Unavailable {
                    reason: format!(
                        "failed to resolve `{bin}` against the current directory: {error}"
                    ),
                },
                child: None,
            };
        }
    };

    // Spawn the server from a neutral, empty working directory: when
    // `unicron serve` runs inside a repository checkout, letting the child
    // inherit that directory would expose the checkout's `AGENTS.md` as
    // ambient instructions. Sessions address their project through their
    // explicit location, so the child's own cwd carries no project context.
    let neutral_dir = std::env::temp_dir().join(format!(
        "unicron-opencode-{}",
        uuid::Uuid::new_v4().simple()
    ));
    if let Err(error) = std::fs::create_dir_all(&neutral_dir) {
        return ProvisionedOpenCode {
            outcome: OpenCodeProvisioned::Unavailable {
                reason: format!(
                    "failed to create a neutral working directory `{}` for `{bin} serve`: {error}",
                    neutral_dir.display()
                ),
            },
            child: None,
        };
    }

    // stdio stays inherited on purpose (OpenCode's banner and errors land in
    // unicron's terminal) and the child joins unicron's process group, so
    // Ctrl-C reaches both. No `kill_on_drop`: the server outlives the handle
    // on the success path, and on the failure path `serve` stops it
    // explicitly. The password is always set explicitly on the child (the
    // environment's when one exists — same value it would inherit — or a
    // generated one), so the server unicron talks to is never one whose
    // password nobody knows.
    let password = spawn_password(env_password);
    let mut command = Command::new(executable);
    command
        .current_dir(&neutral_dir)
        .args([
            "serve",
            "--hostname",
            host.as_str(),
            "--port",
            port.as_str(),
        ])
        .env(ENV_OPENCODE_PASSWORD, &password);
    // Role sessions run on the agent-accessible OpenCode server; human-only
    // sign-off/waiver credentials must stay in the server process only.
    strip_human_credentials(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return ProvisionedOpenCode {
                outcome: OpenCodeProvisioned::Unavailable {
                    reason: format!("failed to spawn `{bin} serve`: {error}"),
                },
                child: None,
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
                return ProvisionedOpenCode {
                    outcome: OpenCodeProvisioned::Unavailable {
                        reason: format!(
                            "spawned `{bin} serve` exited with {status} before answering — likely a port conflict on {host}:{port}"
                        ),
                    },
                    child: Some(child),
                };
            }
            Ok(None) => {}
            Err(error) => {
                return ProvisionedOpenCode {
                    outcome: OpenCodeProvisioned::Unavailable {
                        reason: format!("spawned `{bin} serve` could not be polled: {error}"),
                    },
                    child: Some(child),
                };
            }
        }
        if Instant::now() >= deadline {
            let pid = child.id();
            let _ = child.kill();
            let _ = child.wait();
            return ProvisionedOpenCode {
                outcome: OpenCodeProvisioned::Unavailable {
                    reason: format!(
                        "spawned `{bin} serve` (pid {pid}) did not answer within {}s",
                        wait.as_secs()
                    ),
                },
                child: None,
            };
        }
        if crate::reachability::check_opencode(&base_url).is_ok() {
            return ProvisionedOpenCode {
                outcome: OpenCodeProvisioned::Spawned {
                    pid: child.id(),
                    base_url,
                    password,
                    generated: env_password.is_none(),
                },
                child: Some(child),
            };
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn resolve_executable(bin: &str) -> std::io::Result<PathBuf> {
    let path = Path::new(bin);
    if path.is_relative() && bin.chars().any(std::path::is_separator) {
        Ok(std::env::current_dir()?.join(path))
    } else {
        Ok(path.to_path_buf())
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

/// The hosts autostart is willing to spawn a server for: the loopback names,
/// plus the unspecified address — a container binds every interface with it,
/// which is how a published port can reach the spawned server. Anything else
/// should be started by the operator on that machine, not from here.
fn is_local_host(host: &str) -> bool {
    matches!(
        host.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "::1" | "0.0.0.0" | "::"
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

    /// Whether the serving stub below can run at all.
    fn python3_available() -> bool {
        std::process::Command::new("python3")
            .arg("--version")
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    /// Whether the default OpenCode port is free — the spawn test below
    /// binds it, and a real OpenCode server on the machine occupies it.
    fn port_4096_available() -> bool {
        // Probe the URL the test itself will use, not a bind check: a bind
        // to 127.0.0.1 misses a listener on ::1, and `localhost` resolves
        // to whichever family the resolver prefers (an orphaned autostart
        // bound to ::1 once sailed past the bind check and panicked this
        // test with AlreadyRunning). `check_opencode` is the same probe
        // `ensure_opencode_with` uses for its AlreadyRunning decision, so
        // the two can no longer disagree.
        crate::check_opencode("http://localhost:4096").is_err()
    }

    /// A stand-in `opencode` binary: a Python script that accepts the same
    /// flags (`serve --hostname … --port …`) and serves HTTP on that port,
    /// so a spawn reaches the `Spawned` outcome in tests. Written to the
    /// temp dir with the exec bit set; the caller removes it.
    fn write_serving_stub() -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let script = std::env::temp_dir().join(format!(
            "unicron-opencode-stub-{}-{}.py",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(
            &script,
            "#!/usr/bin/env python3\n\
             import argparse, http.server, os\n\
             open(__file__ + '.cwd', 'w').write(os.getcwd())\n\
             parser = argparse.ArgumentParser()\n\
             parser.add_argument('--hostname', default='127.0.0.1')\n\
             parser.add_argument('--port', type=int, default=4096)\n\
             args, _ = parser.parse_known_args()\n\
             class Handler(http.server.BaseHTTPRequestHandler):\n\
             \x20   def do_GET(self):\n\
             \x20       self.send_response(200)\n\
             \x20       self.end_headers()\n\
             \x20   def log_message(self, *args):\n\
             \x20       pass\n\
             http.server.HTTPServer((args.hostname, args.port), Handler).serve_forever()\n",
        )
        .expect("write stub script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("chmod stub script");
        script
    }

    #[test]
    fn already_running_server_is_not_spawned_again() {
        let url = spawn_stub_opencode("127.0.0.1");
        // `/bin/true` exits instantly: a spawn would be reported as
        // Unavailable, so AlreadyRunning proves the probe short-circuited.
        assert_eq!(
            ensure_opencode_with(&url, true, "/bin/true", Duration::from_secs(5), None).outcome,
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
            )
            .outcome,
            OpenCodeProvisioned::Disabled
        );
    }

    #[test]
    fn child_that_exits_early_is_reported_not_waited_out() {
        let provisioned = ensure_opencode_with(
            "http://127.0.0.1:1",
            true,
            "/bin/true",
            Duration::from_secs(1),
            None,
        );
        let OpenCodeProvisioned::Unavailable { reason } = provisioned.outcome else {
            panic!("expected Unavailable, got {:?}", provisioned.outcome);
        };
        // `/bin/true` exits immediately; the reason must say so (most likely
        // a port conflict) instead of burning the whole wait.
        assert!(reason.contains("exited"), "{reason}");
    }

    #[test]
    fn non_local_endpoint_is_reported_not_spawned() {
        let provisioned = ensure_opencode_with(
            "http://example.com:4096",
            true,
            "/bin/true",
            Duration::from_secs(1),
            None,
        );
        let OpenCodeProvisioned::Unavailable { reason } = provisioned.outcome else {
            panic!("expected Unavailable, got {:?}", provisioned.outcome);
        };
        // No spawn is attempted for remote hosts; the reason says autostart
        // is local-only.
        assert!(reason.contains("local endpoints"), "{reason}");
    }

    #[test]
    fn portless_urls_get_the_default_port_everywhere() {
        // An implicit port would mean 80 to the HTTP clients and 4096 to the
        // spawn; normalization pins the endpoint to one address.
        assert_eq!(
            normalize_opencode_url("http://localhost"),
            "http://localhost:4096"
        );
        assert_eq!(
            normalize_opencode_url("http://localhost/"),
            "http://localhost:4096/"
        );
        assert_eq!(
            normalize_opencode_url("http://localhost/api"),
            "http://localhost:4096/api"
        );
        // Explicit ports and non-http schemes pass through untouched.
        assert_eq!(
            normalize_opencode_url("http://localhost:8080"),
            "http://localhost:8080"
        );
        assert_eq!(
            normalize_opencode_url("postgres://db:5432"),
            "postgres://db:5432"
        );
        // Bracketed IPv6 literals: the port comes after `]`.
        assert_eq!(normalize_opencode_url("http://[::1]"), "http://[::1]:4096");
        assert_eq!(
            normalize_opencode_url("http://[::1]:5000"),
            "http://[::1]:5000"
        );
    }

    #[test]
    fn local_addresses_are_spawn_eligible_including_the_wildcard() {
        // The loopback names, plus the unspecified address: a container
        // binds every interface with it, which is how a published port
        // reaches the spawned server.
        for host in ["localhost", "127.0.0.1", "::1", "0.0.0.0", "::"] {
            assert!(is_local_host(host), "`{host}` is local");
        }
        for host in ["example.com", "10.0.0.1", "192.168.1.4", "opencode"] {
            assert!(!is_local_host(host), "`{host}` is not local");
        }
    }

    #[test]
    fn spawned_servers_report_the_normalized_url_and_password_provenance() {
        if !python3_available() {
            eprintln!("skipping: python3 is unavailable");
            return;
        }
        if !port_4096_available() {
            eprintln!("skipping: port 4096 is occupied");
            return;
        }
        let script = write_serving_stub();
        // No port in the URL: the spawn AND the reported base_url must both
        // land on the explicit default port. No environment password: the
        // outcome must say the password was generated.
        let provisioned = ensure_opencode_with(
            "http://localhost",
            true,
            script.to_str().expect("utf-8 temp path"),
            Duration::from_secs(10),
            None,
        );
        let OpenCodeProvisioned::Spawned {
            base_url,
            password,
            generated,
            ..
        } = provisioned.outcome
        else {
            panic!("expected Spawned, got {:?}", provisioned.outcome);
        };
        assert_eq!(base_url, "http://localhost:4096");
        let recorded_cwd = std::fs::read_to_string(format!("{}.cwd", script.display()))
            .expect("stub records its working directory");
        let caller_cwd = std::env::current_dir().expect("current dir");
        assert_ne!(
            std::path::Path::new(&recorded_cwd),
            caller_cwd.as_path(),
            "the spawned server must not inherit the caller's checkout directory"
        );
        assert!(
            !std::path::Path::new(&recorded_cwd)
                .join("AGENTS.md")
                .exists(),
            "the spawned server's working directory must not expose a checkout AGENTS.md"
        );
        let _ = std::fs::remove_file(format!("{}.cwd", script.display()));
        assert!(generated, "no environment password: unicron generated one");
        assert!(
            !password.is_empty(),
            "the generated password is never empty"
        );
        if let Some(mut child) = provisioned.child {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_file(&script);
    }

    #[test]
    fn relative_executable_path_spawns_from_neutral_directory() {
        if !python3_available() {
            eprintln!("skipping: python3 is unavailable");
            return;
        }
        let script = write_serving_stub();
        let cwd = std::env::current_dir().expect("current dir");
        let mut relative = PathBuf::from(".");
        for component in cwd.components() {
            if matches!(component, std::path::Component::Normal(_)) {
                relative.push("..");
            }
        }
        relative.push(script.strip_prefix("/").expect("absolute temp path"));
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let provisioned = ensure_opencode_with(
            &format!("http://127.0.0.1:{port}"),
            true,
            relative.to_str().unwrap(),
            Duration::from_secs(10),
            None,
        );
        assert!(
            matches!(provisioned.outcome, OpenCodeProvisioned::Spawned { .. }),
            "expected Spawned, got {:?}",
            provisioned.outcome
        );
        let recorded_cwd = std::fs::read_to_string(format!("{}.cwd", script.display()))
            .expect("stub records its working directory");
        assert_ne!(Path::new(&recorded_cwd), cwd);
        assert!(!Path::new(&recorded_cwd).join("AGENTS.md").exists());
        if let Some(mut child) = provisioned.child {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_file(format!("{}.cwd", script.display()));
        let _ = std::fs::remove_file(script);
    }

    #[test]
    fn executable_resolution_preserves_path_search_and_absolute_paths() {
        assert_eq!(
            resolve_executable("opencode").unwrap(),
            Path::new("opencode")
        );
        assert_eq!(
            resolve_executable("/usr/bin/opencode").unwrap(),
            Path::new("/usr/bin/opencode")
        );
        assert_eq!(
            resolve_executable("./tools/opencode").unwrap(),
            std::env::current_dir().unwrap().join("./tools/opencode")
        );
    }

    #[cfg(unix)]
    #[test]
    fn spawned_command_environment_omits_human_credentials() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "printf '%s' \"${UNICRON_HUMAN_CREDENTIALS:-absent}\""])
            .env(ENV_HUMAN_CREDENTIALS, "operator-secret");
        strip_human_credentials(&mut command);
        let output = command.output().expect("run sh");
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "absent",
            "human authorization credentials must be removed from the spawned command environment"
        );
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
