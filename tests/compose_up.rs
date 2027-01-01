//! `unicron up` must ensure the host tool bridge is running before Docker
//! Compose starts containers, reuse it on the next run, and preserve the
//! Compose command's exit status.

#[test]
fn compose_app_forwards_human_browser_verification_credentials() {
    let compose = include_str!("../docker-compose.yml");
    let app_start = compose.find("\n  app:\n").expect("app service");
    let lean_start = compose[app_start..]
        .find("\n  lean-verifier:\n")
        .map(|offset| app_start + offset)
        .expect("lean-verifier service after app");
    let app = &compose[app_start..lean_start];
    assert!(
        app.lines()
            .any(|line| line.trim() == "UNICRON_HUMAN_CREDENTIALS: ${UNICRON_HUMAN_CREDENTIALS:-}"),
        "app service must forward UNICRON_HUMAN_CREDENTIALS from host/.env:\n{app}"
    );
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::Command;
    use std::time::{Duration, Instant};

    struct BridgeGuard(Option<i32>);

    impl BridgeGuard {
        fn from_pid_file(path: &Path) -> Self {
            let pid = std::fs::read_to_string(path)
                .ok()
                .and_then(|raw| raw.trim().parse::<i32>().ok());
            Self(pid)
        }
    }

    impl Drop for BridgeGuard {
        fn drop(&mut self) {
            if let Some(pid) = self.0 {
                // SAFETY: sending SIGTERM to the bridge this test started.
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline {
                    // SAFETY: liveness probe for the same PID.
                    let alive = unsafe { libc::kill(pid, 0) } == 0;
                    if !alive {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }

    #[test]
    fn up_starts_reuses_and_reports_the_bridge_before_docker_compose() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let projects = dir.path().join("projects");
        let host_tools = dir.path().join("host-tools");
        let docker_log = dir.path().join("docker.log");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(&projects).expect("projects");

        let fake_docker = dir.path().join("fake-docker");
        std::fs::write(
            &fake_docker,
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"${FAKE_DOCKER_LOG:?}\"\nexit \"${FAKE_DOCKER_EXIT:-0}\"\n",
        )
        .expect("fake docker");
        let mut permissions = std::fs::metadata(&fake_docker)
            .expect("fake docker metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&fake_docker, permissions).expect("chmod fake docker");

        let run_up = |extra_env: &[(&str, &str)]| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_unicron"));
            command
                .args(["up", "-d", "--build"])
                .current_dir(dir.path())
                .env_clear()
                .env("HOME", &home)
                .env("PATH", "/usr/bin:/bin")
                // Map the test project root to itself so the test can exercise
                // host-exec from the same absolute path on this host.
                .env("UNICRON_PROJECTS_ROOT", dir.path())
                .env("UNICRON_PROJECTS_HOST_PATH", &projects)
                .env("UNICRON_HOST_TOOLS_HOST_DIR", &host_tools)
                .env("UNICRON_DOCKER_BIN", &fake_docker)
                .env("FAKE_DOCKER_LOG", &docker_log);
            for (key, value) in extra_env {
                command.env(key, value);
            }
            command.output().expect("run unicron up")
        };

        let pid_path = host_tools.join("bridge.pid");
        let first = run_up(&[]);
        let _guard = BridgeGuard::from_pid_file(&pid_path);
        assert!(
            first.status.success(),
            "first up failed: stdout={} stderr={}",
            String::from_utf8_lossy(&first.stdout),
            String::from_utf8_lossy(&first.stderr)
        );
        let first_stderr = String::from_utf8_lossy(&first.stderr);
        assert!(
            first_stderr.contains("started host tool bridge"),
            "{first_stderr}"
        );
        assert!(host_tools.join("bridge.log").is_file());
        assert!(host_tools.join("bridge.lock").is_file());
        assert!(host_tools.join("bridge.sock").exists());
        assert_eq!(
            std::fs::read_to_string(&docker_log)
                .expect("docker log")
                .trim(),
            "compose up -d --build"
        );

        // The bridge launched before Compose must answer host-exec through the
        // same Unix socket configuration.
        let host_exec = Command::new(env!("CARGO_BIN_EXE_unicron"))
            .args(["host-exec", "tar", "--version"])
            .current_dir(dir.path())
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("UNICRON_HOST_TOOLS_SOCKET", host_tools.join("bridge.sock"))
            .output()
            .expect("host-exec");
        assert!(
            host_exec.status.success(),
            "host-exec failed: stdout={} stderr={}",
            String::from_utf8_lossy(&host_exec.stdout),
            String::from_utf8_lossy(&host_exec.stderr)
        );
        assert!(!host_exec.stdout.is_empty());

        let pid_after_first = std::fs::read_to_string(&pid_path).expect("pid");
        let second = run_up(&[]);
        assert!(
            second.status.success(),
            "second up failed: {}",
            String::from_utf8_lossy(&second.stderr)
        );
        let second_stderr = String::from_utf8_lossy(&second.stderr);
        assert!(
            second_stderr.contains("already reachable"),
            "{second_stderr}"
        );
        assert_eq!(
            std::fs::read_to_string(&pid_path).expect("pid"),
            pid_after_first,
            "second up must reuse the running bridge"
        );
        assert_eq!(
            std::fs::read_to_string(&docker_log).expect("docker log"),
            "compose up -d --build\ncompose up -d --build\n"
        );

        // A reachable bridge with a different path map must be refused with a
        // restart instruction before Compose starts containers.
        let other_projects = dir.path().join("other-projects");
        std::fs::create_dir_all(&other_projects).expect("other projects");
        let other_projects_arg = other_projects.to_str().expect("utf8 path");
        let mismatch = run_up(&[("UNICRON_PROJECTS_HOST_PATH", other_projects_arg)]);
        assert!(
            !mismatch.status.success(),
            "map mismatch must fail before Compose"
        );
        let mismatch_stderr = String::from_utf8_lossy(&mismatch.stderr);
        assert!(
            mismatch_stderr.contains("path maps") && mismatch_stderr.contains("restart"),
            "{mismatch_stderr}"
        );
        assert_eq!(
            std::fs::read_to_string(&docker_log).expect("docker log"),
            "compose up -d --build\ncompose up -d --build\n",
            "Compose must not run after a path map mismatch"
        );

        let failing = run_up(&[("FAKE_DOCKER_EXIT", "7")]);
        assert_eq!(
            failing.status.code(),
            Some(7),
            "exit status must pass through"
        );
    }

    #[test]
    fn up_creates_missing_host_projects_dir_with_host_ownership() {
        use std::os::unix::fs::MetadataExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let host_tools = dir.path().join("host-tools");
        let docker_log = dir.path().join("docker.log");
        let docker_env_log = dir.path().join("docker-env.log");
        std::fs::create_dir_all(&home).expect("home");

        let fake_docker = dir.path().join("fake-docker");
        std::fs::write(
            &fake_docker,
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"${FAKE_DOCKER_LOG:?}\"\nprintf '%s:%s\\n' \"${UNICRON_UID:-}\" \"${UNICRON_GID:-}\" >> \"${FAKE_DOCKER_ENV_LOG:?}\"\nexit 0\n",
        )
        .expect("fake docker");
        let mut permissions = std::fs::metadata(&fake_docker)
            .expect("fake docker metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&fake_docker, permissions).expect("chmod fake docker");

        // With UID/GID unset, the wrapper creates a missing default host
        // projects directory and passes the same resolved host identity to
        // Compose so the app runs as the directory owner.
        let (effective_uid, effective_gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        let expected_uid = if effective_uid == 0 {
            1000
        } else {
            effective_uid
        };
        let expected_gid = if effective_gid == 0 {
            expected_uid
        } else {
            effective_gid
        };

        let up = Command::new(env!("CARGO_BIN_EXE_unicron"))
            .args(["up", "-d"])
            .current_dir(dir.path())
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("UNICRON_HOST_TOOLS_HOST_DIR", &host_tools)
            .env("UNICRON_DOCKER_BIN", &fake_docker)
            .env("FAKE_DOCKER_LOG", &docker_log)
            .env("FAKE_DOCKER_ENV_LOG", &docker_env_log)
            .output()
            .expect("run unicron up");
        let pid_path = host_tools.join("bridge.pid");
        let _guard = BridgeGuard::from_pid_file(&pid_path);
        assert!(
            up.status.success(),
            "up failed: stdout={} stderr={}",
            String::from_utf8_lossy(&up.stdout),
            String::from_utf8_lossy(&up.stderr)
        );

        let projects = home.join("projects");
        let metadata = std::fs::metadata(&projects).expect("host projects directory");
        assert!(metadata.is_dir());
        assert_eq!(
            (metadata.uid(), metadata.gid()),
            (expected_uid, expected_gid),
            "missing host projects directory must be owned by the runtime identity"
        );
        assert_eq!(
            std::fs::read_to_string(&docker_log)
                .expect("docker log")
                .trim(),
            "compose up -d"
        );
        assert_eq!(
            std::fs::read_to_string(&docker_env_log)
                .expect("docker env log")
                .trim(),
            format!("{expected_uid}:{expected_gid}"),
            "Compose must receive the resolved host identity"
        );
    }

    #[test]
    fn up_rolls_back_new_projects_dir_on_ownership_failure_and_retry_succeeds() {
        use std::os::unix::fs::MetadataExt;

        let (effective_uid, effective_gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        if effective_uid == 0 {
            eprintln!("skipping: root can assign any ownership");
            return;
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let projects = dir.path().join("projects");
        let host_tools = dir.path().join("host-tools");
        let docker_log = dir.path().join("docker.log");
        std::fs::create_dir_all(&home).expect("home");

        let fake_docker = dir.path().join("fake-docker");
        std::fs::write(
            &fake_docker,
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"${FAKE_DOCKER_LOG:?}\"\nexit 0\n",
        )
        .expect("fake docker");
        let mut permissions = std::fs::metadata(&fake_docker)
            .expect("fake docker metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&fake_docker, permissions).expect("chmod fake docker");

        let run_up = |uid: &str, gid: &str| {
            Command::new(env!("CARGO_BIN_EXE_unicron"))
                .args(["up", "-d"])
                .current_dir(dir.path())
                .env_clear()
                .env("HOME", &home)
                .env("PATH", "/usr/bin:/bin")
                .env("UNICRON_PROJECTS_HOST_PATH", &projects)
                .env("UNICRON_UID", uid)
                .env("UNICRON_GID", gid)
                .env("UNICRON_HOST_TOOLS_HOST_DIR", &host_tools)
                .env("UNICRON_DOCKER_BIN", &fake_docker)
                .env("FAKE_DOCKER_LOG", &docker_log)
                .output()
                .expect("run unicron up")
        };

        let unusable_uid = if effective_uid == 23456 { 23457 } else { 23456 };
        let unusable_gid = if effective_gid == 23456 { 23457 } else { 23456 };
        let rejected = run_up(&unusable_uid.to_string(), &unusable_gid.to_string());
        assert!(
            !rejected.status.success(),
            "ownership assignment to another user must fail for a non-root invoke"
        );
        let stderr = String::from_utf8_lossy(&rejected.stderr);
        assert!(stderr.contains("failed to set ownership"), "{stderr}");
        assert!(stderr.contains("UNICRON_UID"), "{stderr}");
        assert!(
            !projects.exists(),
            "the fresh empty directory must be removed after ownership failure"
        );
        assert!(
            !docker_log.exists(),
            "Compose must not run after ownership failure"
        );

        let retry = run_up(&effective_uid.to_string(), &effective_gid.to_string());
        let _guard = BridgeGuard::from_pid_file(&host_tools.join("bridge.pid"));
        assert!(
            retry.status.success(),
            "retry with usable IDs failed: stdout={} stderr={}",
            String::from_utf8_lossy(&retry.stdout),
            String::from_utf8_lossy(&retry.stderr)
        );
        let metadata = std::fs::metadata(&projects).expect("host projects directory");
        assert!(metadata.is_dir());
        assert_eq!(
            (metadata.uid(), metadata.gid()),
            (effective_uid, effective_gid)
        );
        assert_eq!(
            std::fs::read_to_string(&docker_log)
                .expect("docker log")
                .trim(),
            "compose up -d"
        );
    }

    #[test]
    fn up_starts_authenticated_tcp_bridge_from_dotenv() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let projects = dir.path().join("projects");
        let host_tools = dir.path().join("host-tools");
        let docker_log = dir.path().join("docker.log");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(&projects).expect("projects");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("ephemeral port");
        let port = listener.local_addr().expect("addr").port();
        drop(listener);

        let fake_docker = dir.path().join("fake-docker");
        std::fs::write(
            &fake_docker,
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"${FAKE_DOCKER_LOG:?}\"\nexit 0\n",
        )
        .expect("fake docker");
        let mut permissions = std::fs::metadata(&fake_docker)
            .expect("fake docker metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&fake_docker, permissions).expect("chmod fake docker");

        std::fs::write(
            dir.path().join(".env"),
            format!(
                "UNICRON_PROJECTS_ROOT={}\n\
                 UNICRON_PROJECTS_HOST_PATH={}\n\
                 UNICRON_HOST_TOOLS_HOST_DIR={}\n\
                 UNICRON_HOST_TOOLS_TCP=host.docker.internal:{port}\n\
                 UNICRON_HOST_TOOLS_TOKEN=secret-test-token\n\
                 UNICRON_DOCKER_BIN={}\n",
                dir.path().display(),
                projects.display(),
                host_tools.display(),
                fake_docker.display(),
            ),
        )
        .expect("write .env");

        // Only HOME/PATH/FAKE_DOCKER_LOG are in the process environment: the
        // bridge settings and token come from the working-directory `.env`.
        let up = Command::new(env!("CARGO_BIN_EXE_unicron"))
            .args(["up", "-d"])
            .current_dir(dir.path())
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("FAKE_DOCKER_LOG", &docker_log)
            .output()
            .expect("run unicron up");
        let pid_path = host_tools.join("bridge.pid");
        let _guard = BridgeGuard::from_pid_file(&pid_path);
        assert!(
            up.status.success(),
            "up failed: stdout={} stderr={}",
            String::from_utf8_lossy(&up.stdout),
            String::from_utf8_lossy(&up.stderr)
        );
        let stderr = String::from_utf8_lossy(&up.stderr);
        assert!(stderr.contains("started host tool bridge"), "{stderr}");
        assert!(
            !stderr.contains("secret-test-token"),
            "the token must never be logged: {stderr}"
        );

        let host_exec = Command::new(env!("CARGO_BIN_EXE_unicron"))
            .args(["host-exec", "tar", "--version"])
            .current_dir(dir.path())
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("UNICRON_HOST_TOOLS_TCP", format!("127.0.0.1:{port}"))
            .env("UNICRON_HOST_TOOLS_TOKEN", "secret-test-token")
            .output()
            .expect("host-exec tcp");
        assert!(
            host_exec.status.success(),
            "tcp host-exec failed: stdout={} stderr={}",
            String::from_utf8_lossy(&host_exec.stdout),
            String::from_utf8_lossy(&host_exec.stderr)
        );
        assert!(!host_exec.stdout.is_empty());
    }

    #[test]
    fn up_does_not_replace_live_bridge_on_authentication_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let projects = dir.path().join("projects");
        let host_tools = dir.path().join("host-tools");
        let docker_log = dir.path().join("docker.log");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(&projects).expect("projects");

        let fake_docker = dir.path().join("fake-docker");
        std::fs::write(
            &fake_docker,
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"${FAKE_DOCKER_LOG:?}\"\nexit 0\n",
        )
        .expect("fake docker");
        let mut permissions = std::fs::metadata(&fake_docker)
            .expect("fake docker metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&fake_docker, permissions).expect("chmod fake docker");

        let run_up = |token: &str| {
            Command::new(env!("CARGO_BIN_EXE_unicron"))
                .args(["up", "-d"])
                .current_dir(dir.path())
                .env_clear()
                .env("HOME", &home)
                .env("PATH", "/usr/bin:/bin")
                .env("UNICRON_PROJECTS_ROOT", dir.path())
                .env("UNICRON_PROJECTS_HOST_PATH", &projects)
                .env("UNICRON_HOST_TOOLS_HOST_DIR", &host_tools)
                .env("UNICRON_HOST_TOOLS_TOKEN", token)
                .env("UNICRON_DOCKER_BIN", &fake_docker)
                .env("FAKE_DOCKER_LOG", &docker_log)
                .output()
                .expect("run unicron up")
        };

        let first = run_up("right-secret");
        let pid_path = host_tools.join("bridge.pid");
        let _guard = BridgeGuard::from_pid_file(&pid_path);
        assert!(
            first.status.success(),
            "first up failed: {}",
            String::from_utf8_lossy(&first.stderr)
        );
        let pid_before = std::fs::read_to_string(&pid_path).expect("pid");

        let rejected = run_up("wrong-secret");
        assert!(
            !rejected.status.success(),
            "a live bridge rejecting auth must not be replaced"
        );
        let stderr = String::from_utf8_lossy(&rejected.stderr);
        assert!(
            stderr.contains("rejected the probe") && stderr.contains("unauthorized"),
            "{stderr}"
        );
        assert!(
            !stderr.contains("right-secret") && !stderr.contains("wrong-secret"),
            "tokens must never be logged: {stderr}"
        );
        assert_eq!(
            std::fs::read_to_string(&pid_path).expect("pid"),
            pid_before,
            "the live bridge PID must not change on an auth failure"
        );
        assert_eq!(
            std::fs::read_to_string(&docker_log)
                .expect("docker log")
                .trim(),
            "compose up -d",
            "Compose must not run after an auth rejection"
        );

        let host_exec = Command::new(env!("CARGO_BIN_EXE_unicron"))
            .args(["host-exec", "tar", "--version"])
            .current_dir(dir.path())
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("UNICRON_HOST_TOOLS_SOCKET", host_tools.join("bridge.sock"))
            .env("UNICRON_HOST_TOOLS_TOKEN", "right-secret")
            .output()
            .expect("host-exec");
        assert!(
            host_exec.status.success(),
            "original bridge must still answer: stdout={} stderr={}",
            String::from_utf8_lossy(&host_exec.stdout),
            String::from_utf8_lossy(&host_exec.stderr)
        );
        assert!(!host_exec.stdout.is_empty());
    }

    #[test]
    fn concurrent_up_calls_start_one_bridge() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let projects = dir.path().join("projects");
        let host_tools = dir.path().join("host-tools");
        let docker_log = dir.path().join("docker.log");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(&projects).expect("projects");

        let fake_docker = dir.path().join("fake-docker");
        std::fs::write(
            &fake_docker,
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"${FAKE_DOCKER_LOG:?}\"\nexit 0\n",
        )
        .expect("fake docker");
        let mut permissions = std::fs::metadata(&fake_docker)
            .expect("fake docker metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&fake_docker, permissions).expect("chmod fake docker");

        let spawn_up = || {
            Command::new(env!("CARGO_BIN_EXE_unicron"))
                .args(["up", "-d"])
                .current_dir(dir.path())
                .env_clear()
                .env("HOME", &home)
                .env("PATH", "/usr/bin:/bin")
                .env("UNICRON_PROJECTS_ROOT", dir.path())
                .env("UNICRON_PROJECTS_HOST_PATH", &projects)
                .env("UNICRON_HOST_TOOLS_HOST_DIR", &host_tools)
                .env("UNICRON_DOCKER_BIN", &fake_docker)
                .env("FAKE_DOCKER_LOG", &docker_log)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("spawn unicron up")
        };
        let first = spawn_up();
        let second = spawn_up();
        let first = first.wait_with_output().expect("wait first");
        let second = second.wait_with_output().expect("wait second");
        let pid_path = host_tools.join("bridge.pid");
        let _guard = BridgeGuard::from_pid_file(&pid_path);
        assert!(
            first.status.success(),
            "first up failed: {}",
            String::from_utf8_lossy(&first.stderr)
        );
        assert!(
            second.status.success(),
            "second up failed: {}",
            String::from_utf8_lossy(&second.stderr)
        );
        let stderr = format!(
            "{}{}",
            String::from_utf8_lossy(&first.stderr),
            String::from_utf8_lossy(&second.stderr)
        );
        assert_eq!(
            stderr.matches("started host tool bridge").count(),
            1,
            "exactly one wrapper must start the bridge: {stderr}"
        );
        assert_eq!(
            stderr.matches("already reachable").count(),
            1,
            "the other wrapper must reuse the bridge: {stderr}"
        );
        let docker_log_contents = std::fs::read_to_string(&docker_log).expect("docker log");
        let lines: Vec<&str> = docker_log_contents.lines().collect();
        assert_eq!(lines.len(), 2, "{docker_log_contents}");
        assert!(
            lines.iter().all(|line| *line == "compose up -d"),
            "{docker_log_contents}"
        );
        assert!(host_tools.join("bridge.lock").is_file());
    }
}
