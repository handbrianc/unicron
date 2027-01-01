//! The PRD discovery proof-verifier port and its implementations.
//!
//! Production wires [`SocketPrdProofVerifier`] to the isolated verifier
//! worker's private Unix socket and fails closed when that socket is not
//! configured or unreachable. The in-memory test harness injects
//! [`StructuralPrdProofVerifier`], which applies the same deterministic
//! coverage predicate over the actual stored source bytes without invoking
//! Lean. Production never silently degrades to the structural verifier.

use std::path::{Path, PathBuf};
use std::time::Duration;

use unicron_core::{PrdDiscoveryProofResult, verify_prd_discovery_structure};

const MAX_VERIFIER_REQUEST_BYTES: usize = 64 * 1024;
const MAX_VERIFIER_RESPONSE_BYTES: usize = 1024 * 1024;
const VERIFIER_SOCKET_TIMEOUT: Duration = Duration::from_secs(125);

/// Verifies a stored PRD discovery proof against its actual source documents.
/// Blocking; callers run it off Tokio executor threads.
pub trait PrdProofVerifier: Send + Sync {
    fn verify(&self, project_root: &Path, discovery_id: &str) -> PrdDiscoveryProofResult;
}

/// Test-harness verifier: validates the manifest against the actual stored
/// source bytes and applies the exact same deterministic coverage predicate
/// the Lean proof checks, without invoking Lean. Never wired in production.
#[derive(Debug, Clone, Copy, Default)]
pub struct StructuralPrdProofVerifier;

impl PrdProofVerifier for StructuralPrdProofVerifier {
    fn verify(&self, project_root: &Path, discovery_id: &str) -> PrdDiscoveryProofResult {
        verify_prd_discovery_structure(project_root, discovery_id)
    }
}

/// Production verifier: sends a `prd_discovery` request over the dedicated
/// root verifier worker's private Unix socket (the same protocol the change
/// intent proof uses, with an explicit request kind).
#[derive(Debug, Clone)]
pub struct SocketPrdProofVerifier {
    socket: PathBuf,
}

impl SocketPrdProofVerifier {
    pub fn new(socket: PathBuf) -> Self {
        Self { socket }
    }
}

impl PrdProofVerifier for SocketPrdProofVerifier {
    fn verify(&self, project_root: &Path, discovery_id: &str) -> PrdDiscoveryProofResult {
        #[cfg(unix)]
        {
            use std::io::{Read, Write};
            use std::os::unix::net::UnixStream;

            let failed = |error: String| PrdDiscoveryProofResult::failed(discovery_id, error);
            let mut stream = match UnixStream::connect(&self.socket) {
                Ok(stream) => stream,
                Err(error) => {
                    return failed(format!(
                        "isolated Lean PRD discovery verifier is unavailable: {error}"
                    ));
                }
            };
            let _ = stream.set_read_timeout(Some(VERIFIER_SOCKET_TIMEOUT));
            let _ = stream.set_write_timeout(Some(VERIFIER_SOCKET_TIMEOUT));
            let request = serde_json::json!({
                "kind": "prd_discovery",
                "project_root": project_root.to_string_lossy(),
                "discovery_id": discovery_id,
            });
            let request = match serde_json::to_vec(&request) {
                Ok(request) if request.len() <= MAX_VERIFIER_REQUEST_BYTES => request,
                Ok(_) => {
                    return failed("PRD discovery verifier request exceeded size limit".into());
                }
                Err(error) => {
                    return failed(format!("could not encode verifier request: {error}"));
                }
            };
            if let Err(error) = stream
                .write_all(&(request.len() as u32).to_be_bytes())
                .and_then(|_| stream.write_all(&request))
            {
                return failed(format!(
                    "could not send PRD discovery verifier request: {error}"
                ));
            }
            let mut response_length = [0; 4];
            if let Err(error) = stream.read_exact(&mut response_length) {
                return failed(format!(
                    "could not read PRD discovery verifier response: {error}"
                ));
            }
            let response_length = u32::from_be_bytes(response_length) as usize;
            if response_length > MAX_VERIFIER_RESPONSE_BYTES {
                return failed("PRD discovery verifier response exceeded size limit".into());
            }
            let mut response = vec![0; response_length];
            if let Err(error) = stream.read_exact(&mut response) {
                return failed(format!(
                    "could not read PRD discovery verifier response: {error}"
                ));
            }
            serde_json::from_slice(&response).unwrap_or_else(|error| {
                failed(format!("invalid PRD discovery verifier response: {error}"))
            })
        }
        #[cfg(not(unix))]
        {
            let _ = (project_root, discovery_id);
            PrdDiscoveryProofResult::failed(
                discovery_id,
                "isolated Lean PRD discovery verifier requires a Unix runtime",
            )
        }
    }
}

use std::collections::HashMap;

use unicron_core::{IdeaWorkOrder, PrdDiscoveryManifest, evaluate_work_order};

use crate::dto::{
    PrdDiscoveryIdeaDto, PrdDiscoveryIntentDto, PrdDiscoveryProofDto, PrdDiscoveryRecordDto,
    PrdDiscoverySourceBindingDto, PrdDiscoverySourceDto, PrdDiscoveryTicketDto,
};

/// Maps a stored discovery manifest into the wire DTO. Idea candidates are
/// returned in their evaluated work order (computed deterministically from
/// the stored manifest, including older verified manifests), carrying their
/// work-order rank, stage, and rationale.
pub fn record_dto(manifest: &PrdDiscoveryManifest) -> PrdDiscoveryRecordDto {
    let evaluated = evaluate_work_order(manifest);
    let by_idea: HashMap<&str, &IdeaWorkOrder> = evaluated
        .iter()
        .map(|entry| (entry.idea_id.as_str(), entry))
        .collect();
    let mut ordered_ideas: Vec<&unicron_core::IdeaCandidate> = manifest.ideas.iter().collect();
    ordered_ideas.sort_by_key(|idea| {
        by_idea
            .get(idea.id.as_str())
            .map(|entry| entry.rank)
            .unwrap_or(u32::MAX)
    });
    PrdDiscoveryRecordDto {
        discovery_id: manifest.discovery_id.clone(),
        sources: manifest
            .sources
            .iter()
            .map(|source| PrdDiscoverySourceDto {
                id: source.id.clone(),
                filename: source.filename.clone(),
                format: source.format.as_str().to_string(),
                sha256: source.sha256.clone(),
                stored_path: source.stored_path.clone(),
                byte_len: source.byte_len as u64,
            })
            .collect(),
        guideline_documents: manifest.guideline_documents.clone(),
        document_intents: manifest
            .document_intents
            .iter()
            .map(|intent| PrdDiscoveryIntentDto {
                id: intent.id.clone(),
                source_id: intent.source_id.clone(),
                locator: intent.locator.clone(),
                statement: intent.statement.clone(),
            })
            .collect(),
        ideas: ordered_ideas
            .into_iter()
            .map(|idea| {
                let order = by_idea.get(idea.id.as_str());
                PrdDiscoveryIdeaDto {
                    id: idea.id.clone(),
                    title: idea.title.clone(),
                    intent: idea.intent.clone(),
                    covers: idea.covers.clone(),
                    acceptance: idea.acceptance.clone(),
                    work_order: order.map(|entry| entry.rank).unwrap_or(0),
                    work_stage: order.map(|entry| entry.stage.clone()).unwrap_or_default(),
                    work_rationale: order
                        .map(|entry| entry.rationale.clone())
                        .unwrap_or_default(),
                }
            })
            .collect(),
        proof: manifest.proof.as_ref().map(|proof| PrdDiscoveryProofDto {
            verified: proof.verified,
            discovery_id: proof.discovery_id.clone(),
            theorems: proof.theorems.clone(),
            sources: proof
                .sources
                .iter()
                .map(|binding| PrdDiscoverySourceBindingDto {
                    id: binding.id.clone(),
                    filename: binding.filename.clone(),
                    format: binding.format.as_str().to_string(),
                    sha256: binding.sha256.clone(),
                })
                .collect(),
            document_intents: proof.document_intents,
            ideas: proof.ideas,
            error: proof.error.clone(),
            lean_version: proof.lean_version.clone(),
            output: proof.output.clone(),
        }),
        created_tickets: manifest
            .created_tickets
            .iter()
            .map(|ticket| PrdDiscoveryTicketDto {
                id: ticket.id.clone(),
                title: ticket.title.clone(),
                idea_id: ticket.idea_id.clone(),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    #[test]
    fn socket_verifier_unavailable_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let verifier = SocketPrdProofVerifier::new(dir.path().join("missing.sock"));
        let result = verifier.verify(dir.path(), "prd-demo");
        assert!(!result.verified);
        assert_eq!(result.discovery_id, "prd-demo");
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("unavailable")
        );
    }

    #[test]
    fn socket_verifier_sends_prd_discovery_request_and_reads_result() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("verify.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let expected = PrdDiscoveryProofResult::verified(
            "prd-demo",
            vec!["coverage_complete".to_string()],
            Vec::new(),
            1,
            1,
            Some("Lean (version 4.37.0)".to_string()),
            None,
        );
        let expected_clone = expected.clone();
        let project_for_server = project.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut length = [0; 4];
            stream.read_exact(&mut length).unwrap();
            let length = u32::from_be_bytes(length) as usize;
            let mut body = vec![0; length];
            stream.read_exact(&mut body).unwrap();
            let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(request["kind"], "prd_discovery");
            assert_eq!(request["discovery_id"], "prd-demo");
            assert_eq!(
                request["project_root"].as_str().unwrap(),
                project_for_server.to_string_lossy()
            );
            let response = serde_json::to_vec(&expected_clone).unwrap();
            stream
                .write_all(&(response.len() as u32).to_be_bytes())
                .unwrap();
            stream.write_all(&response).unwrap();
            stream.flush().unwrap();
        });
        let verifier = SocketPrdProofVerifier::new(socket);
        let result = verifier.verify(&project, "prd-demo");
        server.join().unwrap();
        assert_eq!(result, expected);
    }
}
