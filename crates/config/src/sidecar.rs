//! Loading the bestpractices sidecar library used for task-scoped context.
//!
//! The loader indexes every Markdown document under the sidecar's `src/`
//! tree as selectable documents and pieces. The sidecar repository's own
//! root `AGENTS.md` (contributor guidance for the bestpractices project
//! itself) is never read or injected; role agents choose relevant documents
//! and pieces from the library for their role and ticket.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::bundle::{BundleManifest, ResolvedBundles};
use crate::library::SidecarLibrary;
use crate::reachability::{ChildWait, SidecarRef, classify_sidecar, wait_with_deadline};

const CLONE_TIMEOUT: Duration = Duration::from_secs(30);

/// The loaded sidecar: the parsed document and piece library plus the
/// validated, cap-enforced role bundles from `bundles.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarContext {
    pub library: SidecarLibrary,
    pub bundles: ResolvedBundles,
}

impl SidecarContext {
    /// Deterministic fingerprint over the indexed library and the sidecar
    /// bundle manifest/resolved structure.
    pub fn fingerprint(&self) -> &str {
        &self.bundles.fingerprint
    }
}

/// Loads the sidecar's selectable Markdown library. Remote references are
/// checked out temporarily for the read. The sidecar's root `AGENTS.md` is
/// deliberately not read: it is repository guidance for the sidecar project,
/// not task guidance for factory agents.
pub fn load_sidecar(source: &str) -> Result<SidecarContext, String> {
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

    let library = load_library(&root)?;
    let (manifest, manifest_bytes) = BundleManifest::load(&root)?;
    let bundles = manifest.resolve_with_bytes(&library, &manifest_bytes)?;
    Ok(SidecarContext { library, bundles })
}

fn load_library(root: &Path) -> Result<SidecarLibrary, String> {
    let source_dir = root.join("src");
    let mut files = Vec::new();
    collect_markdown_files(&source_dir, &mut files)?;
    files.sort();

    let mut documents = Vec::new();
    for path in files {
        let relative = path
            .strip_prefix(root)
            .map(|relative| relative.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| path.to_string_lossy().into_owned());
        let content = std::fs::read_to_string(&path)
            .map_err(|error| format!("reading sidecar file `{}`: {error}", path.display()))?;
        documents.push((relative, content));
    }
    Ok(SidecarLibrary::from_documents(documents))
}

fn collect_markdown_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|error| format!("reading sidecar directory `{}`: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry
            .map_err(|error| format!("reading sidecar directory `{}`: {error}", dir.display()))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| format!("reading sidecar entry `{}`: {error}", path.display()))?;
        if file_type.is_dir() {
            collect_markdown_files(&path, out)?;
        } else if file_type.is_file()
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
        {
            out.push(path);
        }
    }
    Ok(())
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
    let mut command = Command::new("git");
    command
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
        .stderr(Stdio::piped());
    crate::opencode::strip_human_credentials(&mut command);
    let child = command
        .spawn()
        .map_err(|error| format!("starting bestpractices sidecar clone: {error}"))?;

    match wait_with_deadline(child, CLONE_TIMEOUT) {
        ChildWait::Done(output) if output.status.success() => Ok(()),
        ChildWait::Done(output) => Err(format!(
            "cloning configured bestpractices sidecar failed with {}",
            output.status
        )),
        ChildWait::TimedOut => Err(format!(
            "cloning configured bestpractices sidecar timed out after {}s",
            CLONE_TIMEOUT.as_secs()
        )),
        ChildWait::Failed(error) => Err(format!("reading bestpractices sidecar clone: {error}")),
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
        root
    }

    #[test]
    fn loads_sidecar_documents_without_root_agents_guidance() {
        let root = temp_sidecar();
        std::fs::write(
            root.join("bundles.json"),
            r#"{"schema":1,"universal":[],"roles":{}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("AGENTS.md"),
            "SIDECAR-CONTRIBUTOR-GUIDANCE-SENTINEL",
        )
        .unwrap();
        std::fs::write(
            root.join("src/vol-01-software-engineering-foundations.md"),
            "# 1. Scope\n\nCode guidance.\n\n## 1.1 Clarity\n\nBe clear.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("src/vol-02-dependency-supply-chain.md"),
            "# 1. Scope\n\nDependency guidance.\n",
        )
        .unwrap();
        let context = load_sidecar(root.to_str().expect("UTF-8 temp path")).expect("load sidecar");

        let ids: Vec<&str> = context
            .library
            .sections()
            .iter()
            .map(|section| section.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec![
                "vol-01-software-engineering-foundations#1-scope",
                "vol-01-software-engineering-foundations#1-1-clarity",
                "vol-02-dependency-supply-chain#1-scope",
            ]
        );
        assert!(
            context
                .library
                .catalog()
                .contains("vol-01-software-engineering-foundations#1-1-clarity")
        );
        let document_catalog = context.library.document_catalog();
        assert!(document_catalog.contains(
            "[vol-01-software-engineering-foundations] 1. Scope \
             (src/vol-01-software-engineering-foundations.md)"
        ));
        assert!(document_catalog.contains("Code guidance."));
        // The sidecar repository's own guidance is never loaded as a document,
        // piece, catalog entry, or prompt baseline.
        assert!(!document_catalog.contains("SIDECAR-CONTRIBUTOR-GUIDANCE-SENTINEL"));
        assert!(
            !context
                .library
                .catalog()
                .contains("SIDECAR-CONTRIBUTOR-GUIDANCE-SENTINEL")
        );
        assert!(
            context
                .library
                .documents()
                .iter()
                .all(|document| document.path != "AGENTS.md" && document.path != "src/AGENTS.md")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn charter_and_role_foundations_are_selectable_like_other_documents() {
        let root = temp_sidecar();
        std::fs::write(
            root.join("bundles.json"),
            r#"{"schema":1,"universal":[],"roles":{}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("src/vol-00-charter.md"),
            "# Charter\n\nCharter guidance.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("src/vol-22-role-foundations.md"),
            "# 1. Scope\n\nRole foundations guidance.\n\n## 5.3 Software engineer\n\nOwn implementation.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("src/vol-01-software-engineering-foundations.md"),
            "# 1. Scope\n\nCode guidance.\n",
        )
        .unwrap();
        let context = load_sidecar(root.to_str().expect("UTF-8 temp path")).expect("load sidecar");

        let document_catalog = context.library.document_catalog();
        assert!(document_catalog.contains("[vol-00-charter]"));
        let charter = context.library.resolve_pieces(
            &["vol-00-charter".to_string()],
            &["vol-00-charter#charter".to_string()],
        );
        assert_eq!(charter.len(), 1);
        assert!(charter[0].text.contains("Charter guidance."));
        assert!(
            document_catalog
                .contains("[vol-22-role-foundations] 1. Scope (src/vol-22-role-foundations.md)"),
            "{document_catalog}"
        );
        assert!(document_catalog.contains("Role foundations guidance."));
        assert!(
            context
                .library
                .catalog()
                .contains("vol-22-role-foundations#5-3-software-engineer")
        );
        let selected = context.library.resolve_pieces(
            &["vol-22-role-foundations".to_string()],
            &["vol-22-role-foundations#5-3-software-engineer".to_string()],
        );
        assert_eq!(selected.len(), 1);
        assert!(selected[0].text.contains("Own implementation."));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn checks_out_remote_sidecars_temporarily() {
        let root = temp_sidecar();
        std::fs::write(
            root.join("src/vol-01-software-engineering-foundations.md"),
            "# 1. Scope\n\nRemote sidecar guidance.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("bundles.json"),
            r#"{"schema":1,"universal":[],"roles":{}}"#,
        )
        .unwrap();
        std::fs::write(root.join("AGENTS.md"), "sidecar contributor guidance").unwrap();
        for args in [
            vec!["init", "--quiet"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "user.name", "Unicron Test"],
            vec![
                "add",
                "AGENTS.md",
                "bundles.json",
                "src/vol-01-software-engineering-foundations.md",
            ],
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
        let context = load_sidecar(&source).expect("load cloned sidecar");
        assert!(
            context
                .library
                .document_catalog()
                .contains("Remote sidecar guidance.")
        );
        assert!(
            !context
                .library
                .document_catalog()
                .contains("sidecar contributor guidance")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
