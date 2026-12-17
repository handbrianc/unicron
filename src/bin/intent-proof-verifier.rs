use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Semaphore;
use unicron_core::{IntentProofResult, verify_intent_proof};

const DEFAULT_SOCKET: &str = "/run/lean-verifier/verify.sock";
const MAX_REQUEST_SIZE: usize = 64 * 1024;
const MAX_RESPONSE_SIZE: usize = 1024 * 1024;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    #[cfg(unix)]
    if unsafe { libc::geteuid() } != 0 {
        bail!("intent proof verifier must start as root to drop Lean privileges");
    }

    let socket_path = std::env::var_os("UNICRON_LEAN_VERIFIER_SOCKET")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_SOCKET));
    let allowed_roots = std::env::var("UNICRON_LEAN_VERIFIER_ROOTS")
        .context("UNICRON_LEAN_VERIFIER_ROOTS must list mounted project roots")?
        .split(':')
        .filter(|root| !root.is_empty())
        .map(|root| {
            std::fs::canonicalize(root)
                .with_context(|| format!("canonicalizing verifier root `{root}`"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    if allowed_roots.is_empty() {
        bail!("UNICRON_LEAN_VERIFIER_ROOTS must not be empty");
    }

    let parent = socket_path
        .parent()
        .context("verifier socket path has no parent directory")?;
    std::fs::create_dir_all(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
    }
    if socket_path.exists() {
        std::fs::remove_file(&socket_path)
            .with_context(|| format!("removing stale socket {}", socket_path.display()))?;
    }
    let listener = UnixListener::bind(&socket_path)
        .with_context(|| format!("binding verifier socket {}", socket_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;
    }

    let lean_bin = std::env::var_os("UNICRON_LEAN_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("lean"));
    let concurrency = std::sync::Arc::new(Semaphore::new(1));
    loop {
        let (stream, _) = listener.accept().await?;
        let allowed_roots = allowed_roots.clone();
        let lean_bin = lean_bin.clone();
        let concurrency = concurrency.clone();
        tokio::spawn(async move {
            let Ok(_permit) = concurrency.acquire_owned().await else {
                return;
            };
            if let Err(error) = handle_connection(stream, &allowed_roots, &lean_bin).await {
                tracing::warn!(%error, "intent proof verifier request failed");
            }
        });
    }
}

async fn handle_connection(
    mut stream: UnixStream,
    allowed_roots: &[PathBuf],
    lean_bin: &Path,
) -> anyhow::Result<()> {
    let mut length = [0; 4];
    stream.read_exact(&mut length).await?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_REQUEST_SIZE {
        bail!("verifier request exceeds the size limit");
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await?;
    let request: Value = serde_json::from_slice(&body)?;
    let change_id = request
        .get("change_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let result = match request
        .get("project_root")
        .and_then(Value::as_str)
        .map(PathBuf::from)
    {
        Some(root) => match allowed_project_root(&root, allowed_roots) {
            Ok(root) => {
                let change_id = change_id.to_string();
                let lean_bin = lean_bin.to_path_buf();
                tokio::task::spawn_blocking(move || {
                    verify_intent_proof(&root, &change_id, &lean_bin)
                })
                .await?
            }
            Err(error) => IntentProofResult::failed(change_id, error.to_string()),
        },
        None => IntentProofResult::failed(change_id, "missing project_root in verifier request"),
    };
    let response = serde_json::to_vec(&result)?;
    if response.len() > MAX_RESPONSE_SIZE {
        bail!("verifier response exceeds the size limit");
    }
    stream
        .write_all(&(response.len() as u32).to_be_bytes())
        .await?;
    stream.write_all(&response).await?;
    stream.flush().await?;
    Ok(())
}

fn allowed_project_root(root: &Path, allowed_roots: &[PathBuf]) -> anyhow::Result<PathBuf> {
    let root = std::fs::canonicalize(root)
        .with_context(|| format!("canonicalizing requested project root `{}`", root.display()))?;
    if !allowed_roots
        .iter()
        .any(|allowed| root.starts_with(allowed))
    {
        bail!("requested project root is outside the verifier's mounted roots");
    }
    if !root.is_dir() {
        bail!("requested project root is not a directory");
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_mounted_project_roots_are_accepted() {
        let allowed = tempfile::tempdir().unwrap();
        let project = allowed.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let outside = tempfile::tempdir().unwrap();

        assert_eq!(
            allowed_project_root(&project, &[allowed.path().to_path_buf()]).unwrap(),
            project.canonicalize().unwrap()
        );
        assert!(allowed_project_root(outside.path(), &[allowed.path().to_path_buf()]).is_err());
    }
}
