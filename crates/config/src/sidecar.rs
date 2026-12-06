//! Loading the bestpractices sidecar used as shared role instruction context.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::reachability::{SidecarRef, classify_sidecar};
use crate::role::{ROLES, Role};

const CLONE_TIMEOUT: Duration = Duration::from_secs(30);

/// Loads the sidecar's repository guidance and role foundations for every
/// factory role. Remote references are checked out temporarily for the read.
pub fn load_sidecar_instructions(source: &str) -> Result<HashMap<Role, String>, String> {
    let (root, _checkout) = match classify_sidecar(source) {
        SidecarRef::Local(path) => {
            if !path.is_dir() {
                return Err(format!(
                    "bestpractices sidecar `{}` is not an accessible directory",
                    path.display()
                ));
            }
            (path, None)
        }
        SidecarRef::Remote(url) => {
            let checkout = TemporaryCheckout::new()?;
            clone_sidecar(&url, &checkout.0)?;
            (checkout.0.clone(), Some(checkout))
        }
    };

    let guidance = read_required(&root, "AGENTS.md")?;
    let foundations = read_required(&root, "src/vol-22-role-foundations.md")?;
    let shared = format!("{guidance}\n\n{foundations}");

    Ok(ROLES
        .into_iter()
        .map(|role| (role, shared.clone()))
        .collect())
}

fn read_required(root: &Path, relative: &str) -> Result<String, String> {
    let path = root.join(relative);
    let content = std::fs::read_to_string(&path)
        .map_err(|error| format!("reading sidecar file `{}`: {error}", path.display()))?;
    if content.trim().is_empty() {
        return Err(format!("sidecar file `{}` is empty", path.display()));
    }
    Ok(content)
}

struct TemporaryCheckout(PathBuf);

impl TemporaryCheckout {
    fn new() -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "unicron-sidecar-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(format!("creating temporary sidecar directory: {error}"));
                }
            }
        }
    }
}

impl Drop for TemporaryCheckout {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn clone_sidecar(url: &str, destination: &Path) -> Result<(), String> {
    let mut child = Command::new("git")
        .args([
            "clone",
            "--depth=1",
            "--quiet",
            url,
            destination.to_string_lossy().as_ref(),
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env(
            "GIT_SSH_COMMAND",
            "ssh -o BatchMode=yes -o StrictHostKeyChecking=accept-new",
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("starting bestpractices sidecar clone: {error}"))?;

    let deadline = Instant::now() + CLONE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                child
                    .wait_with_output()
                    .map_err(|error| format!("reading bestpractices sidecar clone: {error}"))?;
                if status.success() {
                    return Ok(());
                }
                return Err(format!(
                    "cloning configured bestpractices sidecar failed with {status}"
                ));
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "cloning configured bestpractices sidecar timed out after {}s",
                    CLONE_TIMEOUT.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(error) => return Err(format!("checking bestpractices sidecar clone: {error}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_sidecar() -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "unicron-sidecar-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("AGENTS.md"), "shared guardrails").unwrap();
        std::fs::write(
            root.join("src/vol-22-role-foundations.md"),
            "role foundations",
        )
        .unwrap();
        root
    }

    #[test]
    fn loads_sidecar_guidance_for_each_role() {
        let root = temp_sidecar();
        let instructions =
            load_sidecar_instructions(root.to_str().expect("UTF-8 temp path")).unwrap();

        assert_eq!(instructions.len(), ROLES.len());
        for role in ROLES {
            let guidance = &instructions[&role];
            assert!(guidance.contains("shared guardrails"));
            assert!(guidance.contains("role foundations"));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refuses_a_sidecar_missing_role_foundations() {
        let root = temp_sidecar();
        std::fs::remove_file(root.join("src/vol-22-role-foundations.md")).unwrap();
        let error = load_sidecar_instructions(root.to_str().expect("UTF-8 temp path"))
            .expect_err("missing role foundations");

        assert!(error.contains("vol-22-role-foundations.md"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn checks_out_remote_sidecars_temporarily() {
        let root = temp_sidecar();
        for args in [
            vec!["init", "--quiet"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "user.name", "Unicron Test"],
            vec!["add", "AGENTS.md", "src/vol-22-role-foundations.md"],
            vec!["commit", "--quiet", "-m", "sidecar fixture"],
        ] {
            let output = Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .output()
                .expect("run git");
            assert!(output.status.success(), "git failed: {output:?}");
        }

        let source = format!("file://{}", root.display());
        let instructions = load_sidecar_instructions(&source).expect("load cloned sidecar");
        assert!(
            instructions
                .values()
                .all(|text| text.contains("shared guardrails"))
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
