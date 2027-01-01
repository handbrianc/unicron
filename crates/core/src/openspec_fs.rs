//! Reading an OpenSpec change's on-disk artifacts and deriving a ticket's
//! gate inputs from them — the single derivation the server's create path
//! and the runner's draft attach share (honest-step-completion design D5):
//! the proposal becomes the ticket's link, a present `checklist.md` (falling
//! back to `tasks.md`) is the atomicity breakdown evidence, and `design.md`
//! (falling back to `design-notes.md`) seeds the current-state doc.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use crate::preflight::EnvironmentPreflight;
use crate::ticket::{BrowserVerification, VerificationPlan, is_repo_relative_path};
use crate::{Actor, TestResults, Ticket};

/// Change ids that cannot escape the changes directory: non-empty, no path
/// separators, no `..`, no leading dot. One validator for every caller that
/// turns untrusted text (a verdict line, an API parameter) into a directory
/// name.
pub fn valid_change_id(id: &str) -> bool {
    !id.is_empty()
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains("..")
        && !id.starts_with('.')
}

/// The on-disk artifacts of one OpenSpec change: what exists under
/// `openspec/changes/<id>/` in the factory repo.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ChangeArtifacts {
    /// The proposal's text (`proposal.md`), when the change has one.
    pub proposal: Option<String>,
    /// The other markdown docs next to the proposal, sorted.
    pub supplemental_docs: Vec<String>,
    /// The task-breakdown doc's name and line count — `checklist.md`,
    /// falling back to `tasks.md` — the atomicity gate's breakdown
    /// evidence.
    pub breakdown: Option<(String, usize)>,
    /// The current-state documentation's text — `design.md`, falling back
    /// to `design-notes.md` — when the change has one.
    pub current_state_doc: Option<String>,
    /// The planned verification capability — `verification-plan.json` — the
    /// Definition of Ready's runnable-capability evidence.
    pub verification_plan: Option<VerificationPlan>,
    /// The canonical execution-environment preflight —
    /// `environment-preflight.json` — shared across roles and consumed by the
    /// Definition of Ready gate.
    pub environment_preflight: Option<EnvironmentPreflight>,
    /// Parse/validation failure for a present but invalid
    /// `environment-preflight.json`, so callers can surface the detail instead
    /// of treating it as silently absent.
    pub environment_preflight_error: Option<String>,
}

impl ChangeArtifacts {
    /// Whether the change carries a proposal the gate can approve.
    pub fn has_proposal(&self) -> bool {
        self.proposal.is_some()
    }
}

/// The changes directory of a factory project root.
fn changes_dir(project_root: &Path) -> PathBuf {
    project_root.join("openspec").join("changes")
}

fn archive_name_matches(name: &str, change_id: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() >= 12
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'-'
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[8..10].iter().all(u8::is_ascii_digit)
        && name.get(11..) == Some(change_id)
}

fn active_change_dir(project_root: &Path, change_id: &str) -> Result<Option<PathBuf>, String> {
    let active = PathBuf::from("openspec").join("changes").join(change_id);
    match std::fs::metadata(project_root.join(&active)) {
        Ok(metadata) if metadata.is_dir() => Ok(Some(active)),
        Ok(_) => Err(format!(
            "change path `{}` is not a directory",
            active.display()
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!(
            "reading change path `{}`: {error}",
            active.display()
        )),
    }
}

fn unique_archive_dir(project_root: &Path, change_id: &str) -> Result<Option<PathBuf>, String> {
    let archive = PathBuf::from("openspec").join("changes").join("archive");
    let entries = match std::fs::read_dir(project_root.join(&archive)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("reading archive `{}`: {error}", archive.display())),
    };
    let mut matched = None;
    for entry in entries {
        let entry = entry.map_err(|error| format!("reading archive entry: {error}"))?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !archive_name_matches(name, change_id) {
            continue;
        }
        let file_type = entry
            .file_type()
            .map_err(|error| format!("reading archive entry `{name}`: {error}"))?;
        if !file_type.is_dir() {
            continue;
        }
        if matched.is_some() {
            return Err(format!("multiple archives match change `{change_id}`"));
        }
        matched = Some(archive.join(name));
    }
    Ok(matched)
}

/// Locate an active change or its uniquely matching dated archive, returning
/// a repository-relative path. Ambiguous archives and filesystem errors must
/// not silently select potentially unrelated evidence.
pub fn resolve_change_dir(project_root: &Path, change_id: &str) -> Result<Option<PathBuf>, String> {
    if !valid_change_id(change_id) {
        return Err(format!("invalid change id `{change_id}`"));
    }
    if let Some(active) = active_change_dir(project_root, change_id)? {
        return Ok(Some(active));
    }
    unique_archive_dir(project_root, change_id)
}

/// Resolve the directory that carries `artifact`: prefer the active directory
/// when it contains the artifact, otherwise fall back to the unique dated
/// archive. A residual active directory left behind after archive (for example
/// containing only post-archive markdown) must not hide archived proof or
/// verification artifacts. When neither directory carries the artifact, keep
/// the active-preferred result so callers still report a missing artifact in
/// the expected location.
pub fn resolve_change_dir_for_artifact(
    project_root: &Path,
    change_id: &str,
    artifact: &str,
) -> Result<Option<PathBuf>, String> {
    if !valid_change_id(change_id) {
        return Err(format!("invalid change id `{change_id}`"));
    }
    let active = active_change_dir(project_root, change_id)?;
    let archive = unique_archive_dir(project_root, change_id)?;
    let active_has = active
        .as_ref()
        .is_some_and(|dir| project_root.join(dir).join(artifact).is_file());
    if active_has {
        return Ok(active);
    }
    let archive_has = archive
        .as_ref()
        .is_some_and(|dir| project_root.join(dir).join(artifact).is_file());
    if archive_has {
        return Ok(archive);
    }
    Ok(active.or(archive))
}

/// Resolve the directory carrying a change's Lean intent-proof artifacts.
/// Reject a change whose active directory and dated archive both carry proof
/// artifacts (either `intent-proof.json` or `proofs/IntentProofs.lean`) so a
/// split active proof module cannot silently fall back to an archived proof.
/// A proof-free residual active shell still resolves to the archive.
pub fn resolve_intent_proof_dir(
    project_root: &Path,
    change_id: &str,
) -> Result<Option<PathBuf>, String> {
    if !valid_change_id(change_id) {
        return Err(format!("invalid change id `{change_id}`"));
    }
    let active = active_change_dir(project_root, change_id)?;
    let archive = unique_archive_dir(project_root, change_id)?;
    let active_has = match active.as_deref() {
        Some(dir) => has_proof_artifacts(&project_root.join(dir))?,
        None => false,
    };
    let archive_has = match archive.as_deref() {
        Some(dir) => has_proof_artifacts(&project_root.join(dir))?,
        None => false,
    };
    if active_has && archive_has {
        return Err(format!(
            "change `{change_id}` carries intent-proof artifacts in both the active changes directory and an archive"
        ));
    }
    if active_has {
        return Ok(active);
    }
    if archive_has {
        return Ok(archive);
    }
    Ok(active.or(archive))
}

/// Rebase a change-local repository path onto a resolved archive directory.
/// Paths elsewhere in the project and invalid paths are left unchanged.
pub fn rebase_change_path(change_id: &str, change_dir: &Path, raw: &str) -> String {
    if !valid_change_id(change_id) || !is_repo_relative_path(raw) {
        return raw.to_owned();
    }
    let active = PathBuf::from("openspec").join("changes").join(change_id);
    let archive = PathBuf::from("openspec").join("changes").join("archive");
    let Ok(name) = change_dir.strip_prefix(&archive) else {
        return raw.to_owned();
    };
    let Some(name) = name.to_str() else {
        return raw.to_owned();
    };
    if !archive_name_matches(name, change_id) {
        return raw.to_owned();
    }
    match Path::new(raw).strip_prefix(active) {
        Ok(suffix) => change_dir.join(suffix).to_string_lossy().into_owned(),
        Err(_) => raw.to_owned(),
    }
}

/// Rebase archived suite evidence so persisted references continue to resolve.
pub fn rebase_test_results(results: &mut TestResults, change_id: &str, change_dir: &Path) {
    for suite in [
        &mut results.unit,
        &mut results.integration,
        &mut results.host_e2e,
        &mut results.e2e,
    ]
    .into_iter()
    .flatten()
    {
        for path in &mut suite.evidence {
            *path = rebase_change_path(change_id, change_dir, path);
        }
        if let Some(path) = &mut suite.output_ref {
            *path = rebase_change_path(change_id, change_dir, path);
        }
        if let Some(path) = &mut suite.browser_runner_evidence {
            *path = rebase_change_path(change_id, change_dir, path);
        }
    }
}

/// Rebase a recorded human browser-verification evidence path when the
/// linked change's evidence directory moves into the archive. A waiver has no
/// evidence path; paths elsewhere in the project remain unchanged.
pub fn rebase_browser_verification(
    verification: &mut BrowserVerification,
    change_id: &str,
    change_dir: &Path,
) {
    if let Some(path) = &mut verification.evidence_path {
        *path = rebase_change_path(change_id, change_dir, path);
    }
}

/// The test results a change's verifier recorded
/// (`openspec/changes/<id>/test-results.json`, written by the verifier's
/// step), parsed as the ticket's `TestResults` — the Definition-of-done
/// gate's inputs (record-test-results design D1/D2). If archived, change-local
/// evidence is rebased to the archive. A missing, ambiguous or malformed
/// file is `None`: the reader never guesses.
pub fn read_test_results(project_root: &Path, change_id: &str) -> Option<TestResults> {
    if !valid_change_id(change_id) {
        return None;
    }
    let dir =
        resolve_change_dir_for_artifact(project_root, change_id, "test-results.json").ok()??;
    let path = project_root.join(&dir).join("test-results.json");
    let raw = std::fs::read_to_string(path).ok()?;
    let mut results = serde_json::from_str(&raw).ok()?;
    rebase_test_results(&mut results, change_id, &dir);
    Some(results)
}

/// The planned verification capability a change records for the Definition
/// of Ready (`openspec/changes/<id>/verification-plan.json`). A missing or
/// malformed file is `None`: the DoR gate then reports the plan criterion as
/// unmet instead of guessing.
pub fn read_verification_plan(project_root: &Path, change_id: &str) -> Option<VerificationPlan> {
    if !valid_change_id(change_id) {
        return None;
    }
    let dir = resolve_change_dir_for_artifact(project_root, change_id, "verification-plan.json")
        .ok()??;
    let path = project_root.join(dir).join("verification-plan.json");
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// The canonical execution-environment preflight a change records
/// (`openspec/changes/<id>/environment-preflight.json`), distinguishing a
/// missing file (`Ok(None)`) from read/parse/validation errors (`Err` with the
/// artifact path and detail). An invalid change id is rejected.
pub fn read_environment_preflight_detailed(
    project_root: &Path,
    change_id: &str,
) -> Result<Option<EnvironmentPreflight>, String> {
    if !valid_change_id(change_id) {
        return Err(format!("invalid change id `{change_id}`"));
    }
    let dir =
        resolve_change_dir_for_artifact(project_root, change_id, "environment-preflight.json")
            .map_err(|error| {
                format!("resolving environment preflight for change `{change_id}`: {error}")
            })?;
    let Some(dir) = dir else {
        return Ok(None);
    };
    let path = project_root.join(dir).join("environment-preflight.json");
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "reading environment preflight `{}`: {error}",
                path.display()
            ));
        }
    };
    let preflight = EnvironmentPreflight::parse(&raw).map_err(|error| {
        format!(
            "environment preflight `{}` is invalid: {error}",
            path.display()
        )
    })?;
    Ok(Some(preflight))
}

/// The canonical execution-environment preflight a change records
/// (`openspec/changes/<id>/environment-preflight.json`). A missing, malformed,
/// or invalid file is `None`: the DoR gate then reports the preflight criterion
/// as unmet instead of guessing. Use [`read_environment_preflight_detailed`]
/// when the error detail matters.
pub fn read_environment_preflight(
    project_root: &Path,
    change_id: &str,
) -> Option<EnvironmentPreflight> {
    read_environment_preflight_detailed(project_root, change_id)
        .ok()
        .flatten()
}

/// The change ids currently on disk under `<root>/openspec/changes` — the
/// runner's snapshot/fallback surface for draft detection. Invalid ids are
/// skipped: they cannot be attached anyway.
pub fn change_ids_on_disk(project_root: &Path) -> HashSet<String> {
    let Ok(entries) = std::fs::read_dir(changes_dir(project_root)) else {
        return HashSet::new();
    };
    entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|id| valid_change_id(id))
        .collect()
}

/// The change ids under `<root>/openspec/changes` that carry Lean intent-proof
/// artifacts, including active changes and dated archived changes. A change
/// qualifies when it contains `intent-proof.json` or
/// `proofs/IntentProofs.lean`. Results are sorted and deterministic. Duplicate
/// active/archived or multiple archived directories for the same change id are
/// ambiguous and fail closed.
pub fn proof_change_ids_on_disk(project_root: &Path) -> Result<Vec<String>, String> {
    let changes = changes_dir(project_root);
    let mut active = BTreeSet::new();
    match std::fs::read_dir(&changes) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.map_err(|error| format!("reading changes entry: {error}"))?;
                let file_type = entry
                    .file_type()
                    .map_err(|error| format!("reading changes entry type: {error}"))?;
                if !file_type.is_dir() {
                    continue;
                }
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    continue;
                };
                if name == "archive" || !valid_change_id(name) {
                    continue;
                }
                if has_proof_artifacts(&entry.path())? {
                    active.insert(name.to_string());
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "reading changes directory `{}`: {error}",
                changes.display()
            ));
        }
    }

    let archive = changes.join("archive");
    let mut archived: BTreeMap<String, String> = BTreeMap::new();
    match std::fs::read_dir(&archive) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.map_err(|error| format!("reading archive entry: {error}"))?;
                let file_type = entry
                    .file_type()
                    .map_err(|error| format!("reading archive entry type: {error}"))?;
                if !file_type.is_dir() {
                    continue;
                }
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    continue;
                };
                let Some(change_id) = dated_archive_change_id(name) else {
                    continue;
                };
                if !valid_change_id(change_id) {
                    continue;
                }
                if !has_proof_artifacts(&entry.path())? {
                    continue;
                }
                if let Some(previous) = archived.insert(change_id.to_string(), name.to_string()) {
                    return Err(format!(
                        "multiple dated archives for change `{change_id}` carry intent-proof artifacts: `{previous}` and `{name}`"
                    ));
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!("reading archive `{}`: {error}", archive.display()));
        }
    }

    if let Some(duplicate) = active.iter().find(|id| archived.contains_key(*id)).cloned() {
        return Err(format!(
            "change `{duplicate}` carries intent-proof artifacts in both the active changes directory and an archive"
        ));
    }

    let mut ids: BTreeSet<String> = active;
    ids.extend(archived.into_keys());
    Ok(ids.into_iter().collect())
}

fn dated_archive_change_id(name: &str) -> Option<&str> {
    if name.len() < 12 {
        return None;
    }
    let bytes = name.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'-'
        || !bytes[..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let change_id = &name[11..];
    (!change_id.is_empty()).then_some(change_id)
}

/// Whether a change directory carries Lean intent-proof artifacts (either the
/// claims manifest or the authored proof module).
fn has_proof_artifacts(change_dir: &Path) -> Result<bool, String> {
    for relative in ["intent-proof.json", "proofs/IntentProofs.lean"] {
        let path = change_dir.join(relative);
        match std::fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => return Ok(true),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!("inspecting `{}`: {error}", path.display()));
            }
        }
    }
    Ok(false)
}

/// Reads one active or uniquely archived change's artifacts. An invalid id,
/// ambiguous archive or missing directory yields the empty set.
pub fn read_change_artifacts(project_root: &Path, change_id: &str) -> ChangeArtifacts {
    if !valid_change_id(change_id) {
        return ChangeArtifacts::default();
    }
    let Some(dir) = resolve_change_dir_for_artifact(project_root, change_id, "proposal.md")
        .ok()
        .flatten()
    else {
        return ChangeArtifacts::default();
    };
    let dir = project_root.join(dir);
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
    let proposal = read("proposal.md");
    let supplemental_docs = if proposal.is_some() {
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".md") && name != "proposal.md")
            .collect();
        names.sort();
        names
    } else {
        Vec::new()
    };
    // The spec's evidence sentence (ticket-management): either file counts.
    // checklist.md first, falling back to tasks.md — the same preference the
    // server's derive_ready_inputs implements.
    let breakdown = read("checklist.md")
        .map(|content| ("checklist.md".to_string(), content.lines().count()))
        .or_else(|| {
            read("tasks.md").map(|content| ("tasks.md".to_string(), content.lines().count()))
        });
    // Current-state documentation evidence: prefer design.md, falling back to
    // design-notes.md — the same preference order the server's
    // derive_ready_inputs implements.
    let current_state_doc = read("design.md").or_else(|| read("design-notes.md"));
    let verification_plan = read("verification-plan.json")
        .and_then(|raw| serde_json::from_str::<VerificationPlan>(&raw).ok());
    let (environment_preflight, environment_preflight_error) =
        match read_environment_preflight_detailed(project_root, change_id) {
            Ok(preflight) => (preflight, None),
            Err(error) => (None, Some(error)),
        };
    ChangeArtifacts {
        proposal,
        supplemental_docs,
        breakdown,
        current_state_doc,
        verification_plan,
        environment_preflight,
        environment_preflight_error,
    }
}

/// Attaches the change to the ticket and derives the ready inputs from its
/// artifacts: the link (id, proposal text, supplemental docs), the
/// atomicity verdict (a present checklist or tasks file is the breakdown
/// evidence), and the current-state doc (`design.md`, falling back to
/// `design-notes.md`). A change without a proposal attaches nothing — there
/// is nothing to gate on — and the ticket keeps its existing link state.
pub fn apply_change_artifacts(ticket: &mut Ticket, change_id: &str, artifacts: &ChangeArtifacts) {
    let Some(proposal) = &artifacts.proposal else {
        return;
    };
    ticket.attach_openspec(
        change_id,
        proposal.clone(),
        artifacts.supplemental_docs.clone(),
    );
    if let Some((name, lines)) = &artifacts.breakdown {
        ticket.record_atomicity(
            true,
            format!("the change's {name} is present ({lines} lines of task breakdown)"),
            Actor::system(),
        );
    }
    if let Some(doc) = &artifacts.current_state_doc {
        ticket.write_current_state_doc(doc.clone());
    }
    if let Some(plan) = &artifacts.verification_plan {
        ticket.attach_verification_plan(plan.clone());
    }
    if let Some(preflight) = &artifacts.environment_preflight {
        ticket.attach_environment_preflight(preflight.clone());
    } else {
        ticket.clear_environment_preflight(artifacts.environment_preflight_error.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_change(dir: &Path, id: &str, files: &[(&str, &str)]) -> PathBuf {
        let change = dir.join("openspec").join("changes").join(id);
        fs::create_dir_all(&change).expect("change dir");
        for (name, content) in files {
            fs::write(change.join(name), content).expect("write file");
        }
        change
    }

    #[test]
    fn change_ids_reject_path_escapes() {
        for bad in ["", "a/b", "a\\b", "..", "a/../b", ".hidden"] {
            assert!(!valid_change_id(bad), "`{bad}` must not be a change id");
        }
        assert!(valid_change_id("board-dark-mode"));
        assert!(valid_change_id("a.b"));
    }

    #[test]
    fn test_results_parse_from_the_verifiers_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        temp_change(
            dir.path(),
            "draft",
            &[(
                "test-results.json",
                r#"{"unit":{"passed":true,"summary":"42 passed"},"integration":{"passed":true,"summary":"7 passed"}}"#,
            )],
        );

        let results = read_test_results(dir.path(), "draft").expect("results");
        let unit = results.unit.expect("unit suite");
        assert!(unit.passed);
        assert_eq!(unit.summary, "42 passed");
        assert!(results.integration.expect("integration suite").passed);
        assert!(results.e2e.is_none());
    }

    #[test]
    fn test_results_missing_or_malformed_is_none() {
        let dir = tempfile::tempdir().expect("tempdir");
        // No file at all.
        assert!(read_test_results(dir.path(), "draft").is_none());
        // Malformed JSON.
        temp_change(dir.path(), "draft", &[("test-results.json", "{not json")]);
        assert!(read_test_results(dir.path(), "draft").is_none());
        // The wrong shape (a bare boolean where a suite belongs).
        temp_change(
            dir.path(),
            "draft",
            &[("test-results.json", r#"{"unit": true}"#)],
        );
        assert!(read_test_results(dir.path(), "draft").is_none());
        // An invalid change id never reaches the filesystem.
        assert!(read_test_results(dir.path(), "..").is_none());
    }

    #[test]
    fn resolves_only_exact_unique_dated_archives_and_prefers_active() {
        let dir = tempfile::tempdir().expect("tempdir");
        let archive = dir.path().join("openspec/changes/archive");
        fs::create_dir_all(archive.join("2026-12-23-other-draft")).unwrap();
        fs::create_dir_all(archive.join("not-a-date-draft")).unwrap();
        fs::write(archive.join("2026-12-22-draft"), "not a directory").unwrap();
        assert_eq!(resolve_change_dir(dir.path(), "draft").unwrap(), None);
        assert!(resolve_change_dir(dir.path(), "../draft").is_err());

        fs::create_dir_all(archive.join("2026-12-23-draft")).unwrap();
        let expected = PathBuf::from("openspec/changes/archive/2026-12-23-draft");
        assert_eq!(
            resolve_change_dir(dir.path(), "draft").unwrap(),
            Some(expected)
        );
        fs::create_dir_all(archive.join("2026-12-24-draft")).unwrap();
        assert!(resolve_change_dir(dir.path(), "draft").is_err());
        assert!(read_test_results(dir.path(), "draft").is_none());
        assert!(!read_change_artifacts(dir.path(), "draft").has_proposal());

        temp_change(dir.path(), "draft", &[("proposal.md", "active")]);
        assert_eq!(
            resolve_change_dir(dir.path(), "draft").unwrap(),
            Some(PathBuf::from("openspec/changes/draft"))
        );
        assert!(
            resolve_change_dir_for_artifact(dir.path(), "draft", "proposal.md").is_err(),
            "an active artifact must not bypass ambiguous archive validation"
        );
        assert!(
            !read_change_artifacts(dir.path(), "draft").has_proposal(),
            "readers must fail closed on ambiguous archives even when active has the proposal"
        );
    }

    #[test]
    fn active_artifact_does_not_bypass_ambiguous_archives() {
        let dir = tempfile::tempdir().expect("tempdir");
        let archive = dir.path().join("openspec/changes/archive");
        for name in ["2026-12-22-draft", "2026-12-23-draft"] {
            fs::create_dir_all(archive.join(name)).unwrap();
        }
        temp_change(
            dir.path(),
            "draft",
            &[(
                "test-results.json",
                r#"{"unit":{"passed":true,"summary":"pass","evidence":["tests/unit.rs"]}}"#,
            )],
        );

        let error = resolve_change_dir_for_artifact(dir.path(), "draft", "test-results.json")
            .expect_err("multiple archives must fail closed even when active has the artifact");
        assert!(error.contains("multiple archives"), "{error}");
        assert!(read_test_results(dir.path(), "draft").is_none());
    }

    #[test]
    fn artifact_resolution_prefers_active_artifact_else_unique_archive() {
        let dir = tempfile::tempdir().expect("tempdir");
        let archive = dir.path().join("openspec/changes/archive/2026-12-23-draft");
        fs::create_dir_all(&archive).unwrap();
        fs::write(archive.join("proposal.md"), "archived proposal").unwrap();
        fs::write(archive.join("verification-plan.json"), r#"{"unit": {}}"#).unwrap();
        fs::write(
            archive.join("test-results.json"),
            serde_json::to_vec(&crate::test_support::passing_results(false)).unwrap(),
        )
        .unwrap();
        // A residual active directory left after archive: only post-archive
        // markdown, no proof/verification artifact.
        temp_change(dir.path(), "draft", &[("release.md", "release record")]);

        let expected_archive = PathBuf::from("openspec/changes/archive/2026-12-23-draft");
        assert_eq!(
            resolve_change_dir(dir.path(), "draft").unwrap(),
            Some(PathBuf::from("openspec/changes/draft"))
        );
        assert_eq!(
            resolve_change_dir_for_artifact(dir.path(), "draft", "test-results.json").unwrap(),
            Some(expected_archive.clone())
        );
        let results = read_test_results(dir.path(), "draft").expect("archived results");
        assert!(results.unit.expect("unit suite").passed);
        assert!(read_verification_plan(dir.path(), "draft").is_some());
        assert_eq!(
            read_change_artifacts(dir.path(), "draft")
                .proposal
                .as_deref(),
            Some("archived proposal")
        );

        // An actual active artifact still wins over the archive.
        temp_change(
            dir.path(),
            "draft",
            &[(
                "test-results.json",
                r#"{"unit":{"passed":false,"summary":"failed","evidence":["tests/unit.rs"]}}"#,
            )],
        );
        assert_eq!(
            resolve_change_dir_for_artifact(dir.path(), "draft", "test-results.json").unwrap(),
            Some(PathBuf::from("openspec/changes/draft"))
        );
        assert!(
            !read_test_results(dir.path(), "draft")
                .unwrap()
                .unit
                .unwrap()
                .passed
        );
    }

    #[test]
    fn archived_results_rebase_only_change_local_evidence_and_output() {
        let dir = tempfile::tempdir().expect("tempdir");
        let archive = dir.path().join("openspec/changes/archive/2026-12-23-draft");
        fs::create_dir_all(archive.join("evidence")).unwrap();
        fs::write(archive.join("proposal.md"), "archived").unwrap();
        fs::write(archive.join("evidence/unit.log"), "pass").unwrap();
        fs::write(
            archive.join("test-results.json"),
            r#"{"unit":{"passed":true,"summary":"pass","evidence":["tests/unit.rs","openspec/changes/draft/evidence/unit.log","openspec/changes/draft-other/evidence/no.log","openspec/changes/draft/../bad"],"output_ref":"openspec/changes/draft/evidence/unit.log"},"e2e":{"passed":true,"summary":"pass","evidence":["openspec/changes/draft/evidence/e2e.log"],"output_ref":"openspec/changes/draft/evidence/e2e.log","browser_engine":"chromium","browser_runner_evidence":"openspec/changes/draft/evidence/browser-runner.log"}}"#,
        )
        .unwrap();

        let results = read_test_results(dir.path(), "draft").unwrap();
        let unit = results.unit.unwrap();
        assert_eq!(unit.evidence[0], "tests/unit.rs");
        assert_eq!(
            unit.evidence[1],
            "openspec/changes/archive/2026-12-23-draft/evidence/unit.log"
        );
        assert_eq!(
            unit.evidence[2],
            "openspec/changes/draft-other/evidence/no.log"
        );
        assert_eq!(unit.evidence[3], "openspec/changes/draft/../bad");
        assert_eq!(unit.output_ref.as_deref(), Some(unit.evidence[1].as_str()));
        assert!(dir.path().join(unit.output_ref.unwrap()).is_file());
        let e2e = results.e2e.unwrap();
        assert_eq!(
            e2e.browser_runner_evidence.as_deref(),
            Some("openspec/changes/archive/2026-12-23-draft/evidence/browser-runner.log")
        );
        assert_eq!(
            e2e.evidence[0],
            "openspec/changes/archive/2026-12-23-draft/evidence/e2e.log"
        );
        assert_eq!(
            read_change_artifacts(dir.path(), "draft")
                .proposal
                .as_deref(),
            Some("archived")
        );
    }

    #[test]
    fn artifacts_read_the_docs_next_to_the_proposal() {
        let dir = tempfile::tempdir().expect("tempdir");
        temp_change(
            dir.path(),
            "draft",
            &[
                ("proposal.md", "# Proposal\n\nThe work."),
                ("checklist.md", "- [ ] one\n- [ ] two\n"),
                ("design.md", "# Design\n\nCurrent state."),
                ("notes.md", "supplemental"),
            ],
        );

        let artifacts = read_change_artifacts(dir.path(), "draft");
        assert_eq!(
            artifacts.proposal.as_deref(),
            Some("# Proposal\n\nThe work.")
        );
        // Every markdown doc next to the proposal except the proposal
        // itself — the same set the server's drill-down lists.
        assert_eq!(
            artifacts.supplemental_docs,
            vec!["checklist.md", "design.md", "notes.md"]
        );
        assert_eq!(artifacts.breakdown, Some(("checklist.md".to_string(), 2)));
        assert_eq!(
            artifacts.current_state_doc.as_deref(),
            Some("# Design\n\nCurrent state.")
        );
        assert!(artifacts.has_proposal());
    }

    #[test]
    fn a_missing_or_invalid_change_reads_as_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(!read_change_artifacts(dir.path(), "ghost").has_proposal());
        assert!(
            !read_change_artifacts(dir.path(), "../escape").has_proposal(),
            "an invalid id reads as empty, never as a path"
        );
        // A change without a proposal: docs are ignored (nothing to gate on).
        temp_change(dir.path(), "hollow", &[("design.md", "# Design")]);
        let artifacts = read_change_artifacts(dir.path(), "hollow");
        assert!(!artifacts.has_proposal());
        assert!(artifacts.supplemental_docs.is_empty());
    }

    #[test]
    fn change_ids_on_disk_lists_directories_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        temp_change(dir.path(), "kept", &[]);
        fs::write(
            dir.path().join("openspec").join("changes").join("loose.md"),
            "x",
        )
        .expect("stray file");
        assert_eq!(
            change_ids_on_disk(dir.path()),
            HashSet::from(["kept".to_string()])
        );
    }

    #[test]
    fn applying_artifacts_attaches_and_derives_the_ready_inputs() {
        let dir = tempfile::tempdir().expect("tempdir");
        temp_change(
            dir.path(),
            "draft",
            &[
                ("proposal.md", "INVEST: one deliverable"),
                ("checklist.md", "- [ ] a\n- [ ] b\n- [ ] c\n"),
                ("design.md", "current state: ad hoc"),
            ],
        );
        let artifacts = read_change_artifacts(dir.path(), "draft");
        let mut ticket = Ticket::new("an idea");
        apply_change_artifacts(&mut ticket, "draft", &artifacts);

        let link = ticket.openspec.as_ref().expect("linked");
        assert_eq!(link.change_id, "draft");
        assert_eq!(link.proposal.as_deref(), Some("INVEST: one deliverable"));
        let atomicity = ticket.atomicity.as_ref().expect("atomicity derived");
        assert!(atomicity.atomic);
        assert!(
            atomicity
                .rationale
                .contains("checklist.md is present (3 lines"),
            "{atomicity:?}"
        );
        assert_eq!(
            ticket.current_state_doc.as_deref(),
            Some("current state: ad hoc")
        );

        // Without a proposal nothing is attached or derived.
        let mut untouched = Ticket::new("another idea");
        apply_change_artifacts(&mut untouched, "draft", &ChangeArtifacts::default());
        assert!(untouched.openspec.is_none());
        assert!(untouched.atomicity.is_none());
    }

    #[test]
    fn tasks_md_is_breakdown_evidence_when_no_checklist_exists() {
        let dir = tempfile::tempdir().expect("tempdir");
        temp_change(
            dir.path(),
            "draft",
            &[
                ("proposal.md", "INVEST: one deliverable"),
                ("tasks.md", "## 1. A\n\n- [ ] 1.1 one\n- [ ] 1.2 two\n"),
            ],
        );

        let artifacts = read_change_artifacts(dir.path(), "draft");
        assert_eq!(
            artifacts.breakdown,
            Some(("tasks.md".to_string(), 4)),
            "the spec's evidence sentence: tasks.md counts when no checklist.md exists"
        );

        let mut ticket = Ticket::new("an idea");
        apply_change_artifacts(&mut ticket, "draft", &artifacts);
        let atomicity = ticket.atomicity.as_ref().expect("atomicity derived");
        assert!(atomicity.atomic);
        assert!(
            atomicity.rationale.contains("tasks.md is present (4 lines"),
            "the rationale names the file actually used: {atomicity:?}"
        );
    }

    #[test]
    fn checklist_md_is_preferred_when_both_breakdown_docs_exist() {
        let dir = tempfile::tempdir().expect("tempdir");
        temp_change(
            dir.path(),
            "draft",
            &[
                ("proposal.md", "INVEST: one deliverable"),
                ("checklist.md", "- [ ] one\n- [ ] two\n"),
                ("tasks.md", "## 1. A\n\n- [ ] 1.1 one\n- [ ] 1.2 two\n"),
            ],
        );

        let artifacts = read_change_artifacts(dir.path(), "draft");
        assert_eq!(
            artifacts.breakdown,
            Some(("checklist.md".to_string(), 2)),
            "the same preference order the server's derive_ready_inputs implements"
        );
    }

    #[test]
    fn design_notes_md_is_current_state_doc_when_no_design_md_exists() {
        let dir = tempfile::tempdir().expect("tempdir");
        temp_change(
            dir.path(),
            "draft",
            &[
                ("proposal.md", "INVEST: one deliverable"),
                ("tasks.md", "- [ ] 1.1 one\n"),
                ("design-notes.md", "# Design notes\n\nCurrent state."),
            ],
        );

        let artifacts = read_change_artifacts(dir.path(), "draft");
        assert_eq!(
            artifacts.current_state_doc.as_deref(),
            Some("# Design notes\n\nCurrent state.")
        );

        let mut ticket = Ticket::new("an idea");
        apply_change_artifacts(&mut ticket, "draft", &artifacts);
        assert_eq!(
            ticket.current_state_doc.as_deref(),
            Some("# Design notes\n\nCurrent state."),
            "apply_change_artifacts seeds the ticket's current-state doc from the fallback"
        );
    }

    #[test]
    fn design_md_is_preferred_when_both_current_state_docs_exist() {
        let dir = tempfile::tempdir().expect("tempdir");
        temp_change(
            dir.path(),
            "draft",
            &[
                ("proposal.md", "INVEST: one deliverable"),
                ("design.md", "# Design\n\nPreferred."),
                ("design-notes.md", "# Design notes\n\nFallback."),
            ],
        );

        let artifacts = read_change_artifacts(dir.path(), "draft");
        assert_eq!(
            artifacts.current_state_doc.as_deref(),
            Some("# Design\n\nPreferred."),
            "design.md wins when both current-state docs exist"
        );
    }

    #[test]
    fn verification_plan_is_read_and_attached_from_the_change_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let plan_json = r#"{
            "unit": {"command": "cargo test --lib", "runnable": true,
                     "evidence": "cargo probe ok", "test_paths": ["tests/unit.rs"]},
            "integration": {"command": "cargo test --test integration", "runnable": true,
                            "evidence": "dry run ok", "test_paths": ["tests/integration.rs"]},
            "environment": "cargo 1.84 on host"
        }"#;
        temp_change(
            dir.path(),
            "draft",
            &[
                ("proposal.md", "INVEST: one deliverable"),
                ("verification-plan.json", plan_json),
            ],
        );
        let artifacts = read_change_artifacts(dir.path(), "draft");
        let plan = artifacts.verification_plan.as_ref().expect("plan read");
        assert_eq!(
            plan.unit.as_ref().expect("unit").command,
            "cargo test --lib"
        );
        assert_eq!(
            plan.integration.as_ref().expect("integration").test_paths,
            vec!["tests/integration.rs".to_string()]
        );
        assert!(plan.e2e.is_none());

        let mut ticket = Ticket::new("an idea");
        apply_change_artifacts(&mut ticket, "draft", &artifacts);
        assert_eq!(ticket.verification_plan.as_ref(), Some(plan));
    }

    #[test]
    fn preflight_is_read_attached_and_cleared_when_malformed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let preflight_json = r#"{
            "schema": 1,
            "environment": "linux container with cargo",
            "tools": [
                {"name":"cargo","available":true,"path":"/usr/bin/cargo","version":"1.97","probe_command":"cargo --version","exit_code":0}
            ],
            "missing_required": []
        }"#;
        temp_change(
            dir.path(),
            "draft",
            &[
                ("proposal.md", "INVEST: one deliverable"),
                ("environment-preflight.json", preflight_json),
            ],
        );
        let preflight = read_environment_preflight(dir.path(), "draft").expect("preflight read");
        assert_eq!(preflight.schema, "1");
        assert!(preflight.is_available("cargo"));
        let artifacts = read_change_artifacts(dir.path(), "draft");
        assert_eq!(
            artifacts.environment_preflight.as_ref(),
            Some(&preflight),
            "change artifacts carry the parsed preflight"
        );

        let mut ticket = Ticket::new("an idea");
        apply_change_artifacts(&mut ticket, "draft", &artifacts);
        assert_eq!(ticket.environment_preflight.as_ref(), Some(&preflight));

        assert!(read_environment_preflight(dir.path(), "ghost").is_none());
        assert!(read_environment_preflight(dir.path(), "../escape").is_none());

        fs::write(
            dir.path()
                .join("openspec/changes/draft/environment-preflight.json"),
            "{not json",
        )
        .unwrap();
        assert!(read_environment_preflight(dir.path(), "draft").is_none());
        let artifacts = read_change_artifacts(dir.path(), "draft");
        assert!(artifacts.environment_preflight.is_none());
        apply_change_artifacts(&mut ticket, "draft", &artifacts);
        assert!(
            ticket.environment_preflight.is_none(),
            "a malformed preflight clears stale preflight input"
        );
    }

    #[test]
    fn detailed_preflight_reader_surfaces_invalid_artifacts_and_apply_records_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        temp_change(
            dir.path(),
            "draft",
            &[
                ("proposal.md", "INVEST: one deliverable"),
                ("environment-preflight.json", "{not json"),
            ],
        );

        assert!(
            read_environment_preflight_detailed(dir.path(), "../escape").is_err(),
            "invalid change id is rejected"
        );
        assert_eq!(
            read_environment_preflight_detailed(dir.path(), "ghost").unwrap(),
            None,
            "missing change is simply absent"
        );

        let error = read_environment_preflight_detailed(dir.path(), "draft")
            .expect_err("malformed preflight reports an error");
        assert!(
            error.contains("environment-preflight.json") && error.contains("malformed"),
            "{error}"
        );
        assert!(read_environment_preflight(dir.path(), "draft").is_none());

        let artifacts = read_change_artifacts(dir.path(), "draft");
        assert!(artifacts.environment_preflight.is_none());
        assert!(
            artifacts
                .environment_preflight_error
                .as_deref()
                .is_some_and(|detail| detail.contains("malformed"))
        );
        let mut ticket = Ticket::new("an idea");
        apply_change_artifacts(&mut ticket, "draft", &artifacts);
        assert!(ticket.environment_preflight.is_none());
        assert!(ticket.environment_preflight_error.is_some());

        fs::write(
            dir.path()
                .join("openspec/changes/draft/environment-preflight.json"),
            r#"{
                "schema": 1,
                "environment": "linux container with cargo",
                "tools": [
                    {"name":"cargo","available":true,"path":"/usr/bin/cargo","version":"1.97","probe_command":"cargo --version","exit_code":0}
                ]
            }"#,
        )
        .unwrap();
        let detailed = read_environment_preflight_detailed(dir.path(), "draft")
            .unwrap()
            .expect("valid preflight read");
        assert!(detailed.is_available("cargo"));
        let artifacts = read_change_artifacts(dir.path(), "draft");
        assert!(artifacts.environment_preflight_error.is_none());
        apply_change_artifacts(&mut ticket, "draft", &artifacts);
        assert!(ticket.environment_preflight.is_some());
        assert!(ticket.environment_preflight_error.is_none());
    }

    #[test]
    fn verification_plan_accepts_agent_camel_case_aliases_and_nested_environment() {
        let dir = tempfile::tempdir().expect("tempdir");
        let plan_json = r#"{
            "changeId": "draft",
            "overallRunnable": true,
            "environment": {
                "platform": "Linux x86_64",
                "capabilities": {"rust_toolchain": {"available": true}}
            },
            "unit": {
                "command": "cargo test --lib",
                "runnable": true,
                "capabilityEvidence": ["probe rustc 1.100.1", "probe cargo test exit=0"],
                "testPaths": ["crates/core/src/lib.rs", "crates/core/src/gate.rs"]
            },
            "integration": {
                "command": "cargo test --test integration",
                "runnable": true,
                "capabilityEvidence": "probe integration harness ran",
                "testPaths": "tests/integration.rs"
            },
            "browser_e2e": {
                "command": "npm --prefix web run test:e2e",
                "runnable": true,
                "capabilityEvidence": ["playwright probe passed"],
                "testPaths": ["web/tests/e2e/pong.spec.js"]
            }
        }"#;
        temp_change(
            dir.path(),
            "draft",
            &[
                ("proposal.md", "INVEST: one deliverable"),
                ("verification-plan.json", plan_json),
            ],
        );
        let plan = read_verification_plan(dir.path(), "draft").expect("aliased plan parses");
        let unit = plan.unit.as_ref().expect("unit");
        assert_eq!(
            unit.test_paths,
            vec![
                "crates/core/src/lib.rs".to_string(),
                "crates/core/src/gate.rs".to_string()
            ]
        );
        assert!(unit.evidence.contains("rustc 1.100.1"));
        assert!(unit.evidence.contains("exit=0"));
        let integration = plan.integration.as_ref().expect("integration");
        assert_eq!(integration.test_paths, vec!["tests/integration.rs"]);
        assert_eq!(integration.evidence, "probe integration harness ran");
        let e2e = plan.e2e.as_ref().expect("browser_e2e maps to e2e");
        assert_eq!(e2e.test_paths, vec!["web/tests/e2e/pong.spec.js"]);
        assert!(plan.environment.contains("Linux x86_64"));
        assert!(!plan.environment.is_empty());
    }

    #[test]
    fn verification_plan_missing_environment_parses_with_empty_summary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let plan_json = r#"{
            "unit": {"command": "cargo test --lib", "runnable": true,
                     "evidence": "probe ok", "test_paths": ["tests/unit.rs"]},
            "integration": {"command": "cargo test --test integration", "runnable": true,
                            "evidence": "probe ok", "test_paths": ["tests/integration.rs"]}
        }"#;
        temp_change(
            dir.path(),
            "draft",
            &[("verification-plan.json", plan_json)],
        );
        let plan = read_verification_plan(dir.path(), "draft").expect("plan parses");
        assert!(plan.environment.is_empty());
    }

    #[test]
    fn verification_plan_rejects_non_string_evidence_and_test_paths() {
        for field in ["evidence", "capabilityEvidence", "test_paths", "testPaths"] {
            for value in [
                serde_json::json!(false),
                serde_json::json!(42),
                serde_json::json!({}),
                serde_json::json!([{}]),
                serde_json::json!(["valid", 42]),
                serde_json::json!(["valid", null]),
            ] {
                let mut suite = serde_json::json!({
                    "command": "cargo test",
                    "runnable": true,
                });
                suite[field] = value.clone();
                let plan = serde_json::json!({"unit": suite});
                assert!(
                    serde_json::from_value::<VerificationPlan>(plan).is_err(),
                    "{field}: {value}"
                );
            }
        }
    }

    #[test]
    fn verification_plan_accepts_string_lists_and_null_defaults() {
        for value in [
            serde_json::Value::Null,
            serde_json::json!("tests/unit.rs"),
            serde_json::json!(["tests/unit.rs", ""]),
        ] {
            let plan = serde_json::json!({
                "unit": { "evidence": value, "test_paths": value }
            });
            let plan: VerificationPlan = serde_json::from_value(plan).expect("valid suite");
            let suite = plan.unit.expect("unit");
            if value.is_null() {
                assert!(suite.evidence.is_empty());
                assert!(suite.test_paths.is_empty());
            } else {
                assert_eq!(suite.evidence, "tests/unit.rs");
                assert_eq!(suite.test_paths, ["tests/unit.rs"]);
            }
        }
        let plan: VerificationPlan = serde_json::from_str(r#"{"unit": {}}"#).unwrap();
        let suite = plan.unit.unwrap();
        assert!(suite.evidence.is_empty());
        assert!(suite.test_paths.is_empty());
    }

    #[test]
    fn malformed_verification_plan_reads_as_none() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(read_verification_plan(dir.path(), "draft").is_none());
        temp_change(
            dir.path(),
            "draft",
            &[("verification-plan.json", "{not json")],
        );
        assert!(read_verification_plan(dir.path(), "draft").is_none());
        assert!(read_verification_plan(dir.path(), "..").is_none());
    }

    #[test]
    fn proof_change_ids_include_active_and_dated_archived_changes_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        temp_change(
            dir.path(),
            "active-with-manifest",
            &[("intent-proof.json", "{}")],
        );
        let active_proof = temp_change(dir.path(), "active-with-proof", &[]);
        fs::create_dir_all(active_proof.join("proofs")).unwrap();
        fs::write(
            active_proof.join("proofs/IntentProofs.lean"),
            "theorem t : True := by decide\n",
        )
        .unwrap();
        temp_change(dir.path(), "proofless", &[("proposal.md", "# Proposal")]);
        let archive = dir.path().join("openspec").join("changes").join("archive");
        let archived = archive.join("2026-12-23-old-proof");
        fs::create_dir_all(archived.join("proofs")).unwrap();
        fs::write(
            archived.join("proofs/IntentProofs.lean"),
            "theorem t := rfl\n",
        )
        .unwrap();
        let archived_proofless = archive.join("2026-12-22-old-plain");
        fs::create_dir_all(&archived_proofless).unwrap();
        fs::write(archived_proofless.join("proposal.md"), "# Old\n").unwrap();
        fs::create_dir_all(archive.join("not-a-dated-change")).unwrap();
        fs::write(archive.join("not-a-dated-change/intent-proof.json"), "{}").unwrap();

        assert_eq!(
            proof_change_ids_on_disk(dir.path()).unwrap(),
            vec![
                "active-with-manifest".to_string(),
                "active-with-proof".to_string(),
                "old-proof".to_string(),
            ]
        );
    }

    #[test]
    fn proof_change_ids_fail_closed_on_ambiguous_archives_or_duplicates() {
        let dir = tempfile::tempdir().expect("tempdir");
        let archive = dir.path().join("openspec").join("changes").join("archive");
        for name in ["2026-12-22-dup", "2026-12-23-dup"] {
            let change = archive.join(name);
            fs::create_dir_all(&change).unwrap();
            fs::write(change.join("intent-proof.json"), "{}").unwrap();
        }
        let error = proof_change_ids_on_disk(dir.path()).unwrap_err();
        assert!(error.contains("multiple dated archives"), "{error}");

        let dir = tempfile::tempdir().expect("tempdir");
        temp_change(dir.path(), "same", &[("intent-proof.json", "{}")]);
        let archived = dir.path().join("openspec/changes/archive/2026-12-23-same");
        fs::create_dir_all(&archived).unwrap();
        fs::write(archived.join("intent-proof.json"), "{}").unwrap();
        let error = proof_change_ids_on_disk(dir.path()).unwrap_err();
        assert!(
            error.contains("both the active changes directory and an archive"),
            "{error}"
        );
    }

    #[test]
    fn proof_change_ids_missing_changes_dir_is_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(proof_change_ids_on_disk(dir.path()).unwrap().is_empty());
    }
}
