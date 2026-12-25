use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Semaphore;
use unicron_core::{
    IntentProofResult, PrdDiscoveryProofResult, verify_intent_proof, verify_prd_discovery,
};

const DEFAULT_SOCKET: &str = "/run/lean-verifier/verify.sock";
const ENV_SOCKET_UID: &str = "UNICRON_LEAN_VERIFIER_SOCKET_UID";
const ENV_SOCKET_GID: &str = "UNICRON_LEAN_VERIFIER_SOCKET_GID";
const DEFAULT_SOCKET_UID: u32 = 1000;
const DEFAULT_SOCKET_GID: u32 = 1000;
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

    let (socket_uid, socket_gid) = socket_owner_from_env()?;
    let parent = socket_path
        .parent()
        .context("verifier socket path has no parent directory")?;
    std::fs::create_dir_all(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Root-owned and traversable (not listable) by the app runtime user;
        // root keeps manage/rebind access across restarts.
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o711))?;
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
        std::os::unix::fs::chown(&socket_path, Some(socket_uid), Some(socket_gid)).with_context(
            || {
                format!(
                    "assigning verifier socket {} to {socket_uid}:{socket_gid}",
                    socket_path.display()
                )
            },
        )?;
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
    let kind = request
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("intent_proof");
    let response = match kind {
        "intent_proof" => {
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
                None => {
                    IntentProofResult::failed(change_id, "missing project_root in verifier request")
                }
            };
            serde_json::to_vec(&result)?
        }
        "prd_discovery" => {
            let discovery_id = request
                .get("discovery_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let result = match request
                .get("project_root")
                .and_then(Value::as_str)
                .map(PathBuf::from)
            {
                Some(root) => match allowed_project_root(&root, allowed_roots) {
                    Ok(root) => {
                        let discovery_id = discovery_id.to_string();
                        let lean_bin = lean_bin.to_path_buf();
                        tokio::task::spawn_blocking(move || {
                            verify_prd_discovery(&root, &discovery_id, &lean_bin)
                        })
                        .await?
                    }
                    Err(error) => PrdDiscoveryProofResult::failed(discovery_id, error.to_string()),
                },
                None => PrdDiscoveryProofResult::failed(
                    discovery_id,
                    "missing project_root in PRD discovery verifier request",
                ),
            };
            serde_json::to_vec(&result)?
        }
        other => bail!("unsupported verifier request kind `{other}`"),
    };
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

fn socket_owner_from_env() -> anyhow::Result<(u32, u32)> {
    socket_owner_from(|name| std::env::var_os(name))
}

fn socket_owner_from<F>(get: F) -> anyhow::Result<(u32, u32)>
where
    F: Fn(&str) -> Option<OsString>,
{
    let uid = parse_id_env(&get, ENV_SOCKET_UID, DEFAULT_SOCKET_UID)?;
    let gid = parse_id_env(&get, ENV_SOCKET_GID, DEFAULT_SOCKET_GID)?;
    Ok((uid, gid))
}

fn parse_id_env<F>(get: &F, name: &str, default: u32) -> anyhow::Result<u32>
where
    F: Fn(&str) -> Option<OsString>,
{
    match get(name) {
        None => Ok(default),
        Some(value) if value.is_empty() => Ok(default),
        Some(value) => {
            let text = value
                .to_str()
                .ok_or_else(|| anyhow!("{name} must be a non-negative integer"))?;
            let text = text.trim();
            if text.is_empty() {
                return Ok(default);
            }
            text.parse::<u32>()
                .map_err(|_| anyhow!("{name} must be a non-negative integer, got `{text}`"))
        }
    }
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

    #[test]
    fn socket_owner_defaults_to_1000() {
        let owner = socket_owner_from(|_| None).unwrap();
        assert_eq!(owner, (DEFAULT_SOCKET_UID, DEFAULT_SOCKET_GID));
    }

    #[test]
    fn socket_owner_reads_configured_uid_and_gid() {
        let owner = socket_owner_from(|name| match name {
            ENV_SOCKET_UID => Some(OsString::from("4242")),
            ENV_SOCKET_GID => Some(OsString::from("4343")),
            _ => None,
        })
        .unwrap();
        assert_eq!(owner, (4242, 4343));
    }

    async fn round_trip(request: Value) -> anyhow::Result<Vec<u8>> {
        let allowed = tempfile::tempdir().unwrap();
        let (mut client, server) = UnixStream::pair()?;
        let roots = vec![allowed.path().to_path_buf()];
        let server_task =
            tokio::spawn(async move { handle_connection(server, &roots, Path::new("lean")).await });
        let request = serde_json::to_vec(&request)?;
        client
            .write_all(&(request.len() as u32).to_be_bytes())
            .await?;
        client.write_all(&request).await?;
        client.flush().await?;
        let mut length = [0; 4];
        client.read_exact(&mut length).await?;
        let length = u32::from_be_bytes(length) as usize;
        let mut response = vec![0; length];
        client.read_exact(&mut response).await?;
        server_task.await??;
        Ok(response)
    }

    #[tokio::test]
    async fn prd_discovery_kind_dispatches_to_prd_verifier() {
        let response = round_trip(serde_json::json!({
            "kind": "prd_discovery",
            "discovery_id": "prd-demo"
        }))
        .await
        .expect("prd discovery response");
        let result: unicron_core::PrdDiscoveryProofResult =
            serde_json::from_slice(&response).expect("prd discovery result payload");
        assert!(!result.verified);
        assert_eq!(result.discovery_id, "prd-demo");
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("missing project_root")
        );
    }

    #[tokio::test]
    async fn missing_kind_keeps_the_intent_proof_protocol() {
        let response = round_trip(serde_json::json!({
            "change_id": "demo-change"
        }))
        .await
        .expect("intent proof response");
        let result: unicron_core::IntentProofResult =
            serde_json::from_slice(&response).expect("intent proof result payload");
        assert!(!result.verified);
        assert_eq!(result.change_id, "demo-change");
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("missing project_root")
        );
    }

    #[tokio::test]
    async fn unknown_request_kind_fails_closed() {
        let request = serde_json::to_vec(&serde_json::json!({"kind": "mystery"})).unwrap();
        let allowed = tempfile::tempdir().unwrap();
        let (mut client, server) = UnixStream::pair().unwrap();
        let roots = vec![allowed.path().to_path_buf()];
        let server_task =
            tokio::spawn(async move { handle_connection(server, &roots, Path::new("lean")).await });
        client
            .write_all(&(request.len() as u32).to_be_bytes())
            .await
            .unwrap();
        client.write_all(&request).await.unwrap();
        client.flush().await.unwrap();
        let error = server_task
            .await
            .unwrap()
            .expect_err("unknown kind is rejected");
        assert!(
            error
                .to_string()
                .contains("unsupported verifier request kind")
        );
    }

    #[test]
    fn socket_owner_rejects_invalid_ids() {
        let error = socket_owner_from(|name| match name {
            ENV_SOCKET_UID => Some(OsString::from("not-a-uid")),
            _ => None,
        })
        .unwrap_err();
        assert!(
            error.to_string().contains(ENV_SOCKET_UID),
            "error names the invalid variable: {error}"
        );
    }
}
