//! Loading the bestpractices sidecar used as shared role instruction context.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::library::SidecarLibrary;
use crate::reachability::{ChildWait, SidecarRef, classify_sidecar, wait_with_deadline};
use crate::role::{ROLES, Role};

const CLONE_TIMEOUT: Duration = Duration::from_secs(30);

/// The sidecar file carrying the role foundations, relative to the sidecar
/// root (`AGENTS.md` sits next to it at the root).
const SIDECAR_FOUNDATIONS_PATH: &str = "src/vol-22-role-foundations.md";
const SIDECAR_CHARTER_PATH: &str = "src/vol-00-charter.md";

/// The loaded sidecar: the shared role guidance baseline plus the parsed
/// section library used for task-scoped context loading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarContext {
    pub instructions: HashMap<Role, String>,
    pub library: SidecarLibrary,
}

/// Loads the sidecar's repository guidance, charter, role foundations, and
/// selectable Markdown sections. Remote references are checked out
/// temporarily for the read.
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

    let guidance = read_required(&root, "AGENTS.md")?;
    let charter = read_required(&root, SIDECAR_CHARTER_PATH)?;
    let foundations = read_required(&root, SIDECAR_FOUNDATIONS_PATH)?;
    let shared = format!("{guidance}\n\n{charter}\n\n{foundations}");
    let instructions = ROLES
        .into_iter()
        .map(|role| (role, shared.clone()))
        .collect();
    let library = load_library(&root)?;
    Ok(SidecarContext {
        instructions,
        library,
    })
}

/// Loads the sidecar's repository guidance, charter, and role foundations for
/// every factory role. Remote references are checked out temporarily.
pub fn load_sidecar_instructions(source: &str) -> Result<HashMap<Role, String>, String> {
    load_sidecar(source).map(|context| context.instructions)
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
        if relative == SIDECAR_FOUNDATIONS_PATH || relative == SIDECAR_CHARTER_PATH {
            continue;
        }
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
    let child = Command::new("git")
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
        std::fs::write(root.join("AGENTS.md"), "shared guardrails").unwrap();
        std::fs::write(root.join("src/vol-00-charter.md"), "charter rules").unwrap();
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
            assert!(guidance.contains("charter rules"));
            assert!(guidance.contains("role foundations"));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn loads_sidecar_documents_into_the_section_library() {
        let root = temp_sidecar();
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

        assert_eq!(context.instructions.len(), ROLES.len());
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
        assert!(
            !context
                .library
                .catalog()
                .contains("vol-22-role-foundations"),
            "the baseline role-foundations volume is not offered as a selectable piece"
        );
        let document_catalog = context.library.document_catalog();
        assert!(document_catalog.contains(
            "[vol-01-software-engineering-foundations] 1. Scope \
             (src/vol-01-software-engineering-foundations.md)"
        ));
        assert!(document_catalog.contains("Code guidance."));
        assert!(
            !document_catalog.contains("vol-22-role-foundations"),
            "the baseline role-foundations volume is not offered as a selectable document"
        );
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
    fn refuses_a_sidecar_missing_charter() {
        let root = temp_sidecar();
        std::fs::remove_file(root.join("src/vol-00-charter.md")).unwrap();
        let error = load_sidecar_instructions(root.to_str().expect("UTF-8 temp path"))
            .expect_err("missing charter");
        assert!(error.contains("vol-00-charter.md"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn checks_out_remote_sidecars_temporarily() {
        let root = temp_sidecar();
        for args in [
            vec!["init", "--quiet"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "user.name", "Unicron Test"],
            vec![
                "add",
                "AGENTS.md",
                "src/vol-00-charter.md",
                "src/vol-22-role-foundations.md",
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
        let instructions = load_sidecar_instructions(&source).expect("load cloned sidecar");
        assert!(
            instructions
                .values()
                .all(|text| text.contains("shared guardrails"))
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
