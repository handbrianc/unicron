//! OS-enforced credential boundary for the Unicron server process.
//!
//! Human-only authorization credentials (`UNICRON_HUMAN_CREDENTIALS`) live in
//! the server process environment. Stripping them from spawned children keeps
//! their own environments clean, but on Linux a same-UID process can still read
//! the server's `/proc/<pid>/environ`. [`harden_process_dumpability`] uses
//! `prctl(PR_SET_DUMPABLE, 0)` so the kernel denies same-UID ptrace-style reads
//! of the server's `/proc/<pid>/environ` (and `/proc/<pid>/mem`) while the
//! server keeps the parsed grants in memory and continues to read its own
//! environment normally.
//!
//! The kernel boundary is Linux-specific (`/proc` dumpability); on other
//! platforms the helper is a no-op and the child-environment stripping remains
//! the active restriction.

/// Disable process dumpability on Linux so same-UID agent processes cannot
/// read the server's `/proc/<pid>/environ` to recover human credentials.
///
/// Invoked once during server startup before any agent-accessible process is
/// spawned. On Linux a `prctl` failure is returned to fail closed; on other
/// platforms this is a no-op.
pub fn harden_process_dumpability() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `prctl` is called with `PR_SET_DUMPABLE` and integer
        // arguments only; no pointers are passed and the call has no memory
        // safety preconditions.
        let result = unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) };
        if result != 0 {
            return Err(format!(
                "failed to disable process dumpability (PR_SET_DUMPABLE): {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use unicron_config::opencode::ENV_HUMAN_CREDENTIALS;

    use super::*;

    const TEST_CHILD_ENV: &str = "UNICRON_CREDENTIAL_BOUNDARY_TEST_CHILD";
    const TEST_READY_FILE: &str = "UNICRON_CREDENTIAL_BOUNDARY_TEST_READY";
    const TEST_RELEASE_FILE: &str = "UNICRON_CREDENTIAL_BOUNDARY_TEST_RELEASE";
    const TEST_OBSERVED_FILE: &str = "UNICRON_CREDENTIAL_BOUNDARY_TEST_OBSERVED";
    const TEST_CREDENTIAL: &str = "alice=0123456789abcdef";

    fn child_body() {
        harden_process_dumpability().expect("harden isolated child process");
        // Environment reads stay available from the process's own memory.
        let credential = std::env::var(ENV_HUMAN_CREDENTIALS).expect("env readable after harden");
        let ready = PathBuf::from(std::env::var_os(TEST_READY_FILE).expect("ready path env"));
        let release = PathBuf::from(std::env::var_os(TEST_RELEASE_FILE).expect("release path env"));
        let observed =
            PathBuf::from(std::env::var_os(TEST_OBSERVED_FILE).expect("observed path env"));
        std::fs::write(&observed, credential).expect("record observed credential");
        std::fs::write(&ready, b"ready").expect("signal ready");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !release.exists() {
            assert!(Instant::now() < deadline, "parent never released child");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn hardened_process_hides_environ_from_same_uid_parent() {
        // This test is meaningful only when the kernel enforces same-UID
        // ptrace checks; root with CAP_SYS_PTRACE can still read the file.
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } == 0 {
            eprintln!("skipping: root can bypass dumpability checks");
            return;
        }
        if std::env::var_os(TEST_CHILD_ENV).is_some() {
            child_body();
            return;
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let ready = dir.path().join("ready");
        let release = dir.path().join("release");
        let observed = dir.path().join("observed");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "credential_boundary::tests::hardened_process_hides_environ_from_same_uid_parent",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(TEST_CHILD_ENV, "1")
            .env(TEST_READY_FILE, &ready)
            .env(TEST_RELEASE_FILE, &release)
            .env(TEST_OBSERVED_FILE, &observed)
            .env(ENV_HUMAN_CREDENTIALS, TEST_CREDENTIAL)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn isolated child test");

        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready.exists() {
            if let Some(status) = child.try_wait().expect("poll child") {
                panic!("hardened child exited before becoming ready: {status}");
            }
            assert!(
                Instant::now() < deadline,
                "hardened child did not become ready"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        let pid = child.id();
        match std::fs::read(format!("/proc/{pid}/environ")) {
            Ok(bytes) => panic!(
                "same-UID parent could read hardened child environ ({} bytes)",
                bytes.len()
            ),
            Err(error) => assert_eq!(
                error.kind(),
                std::io::ErrorKind::PermissionDenied,
                "expected permission denied reading /proc/{pid}/environ: {error}"
            ),
        }

        std::fs::write(&release, b"go").expect("release child");
        let status = child.wait().expect("wait for child");
        assert!(status.success(), "hardened child failed: {status}");
        assert_eq!(
            std::fs::read_to_string(&observed).expect("read observed credential"),
            TEST_CREDENTIAL,
            "the server process must still read its own credentials after hardening"
        );
    }
}
