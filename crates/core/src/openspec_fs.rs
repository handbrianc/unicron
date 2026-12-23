//! Reading an OpenSpec change's on-disk artifacts and deriving a ticket's
//! gate inputs from them — the single derivation the server's create path
//! and the runner's draft attach share (honest-step-completion design D5):
//! the proposal becomes the ticket's link, a present `checklist.md` (falling
//! back to `tasks.md`) is the atomicity breakdown evidence, and `design.md`
//! (falling back to `design-notes.md`) seeds the current-state doc.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::ticket::VerificationPlan;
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

/// The test results a change's verifier recorded
/// (`openspec/changes/<id>/test-results.json`, written by the verifier's
/// step), parsed as the ticket's `TestResults` — the Definition-of-done
/// gate's inputs (record-test-results design D1/D2). A missing or malformed
/// file is `None`: the reader never guesses, and an invalid change id never
/// reaches the filesystem.
pub fn read_test_results(project_root: &Path, change_id: &str) -> Option<TestResults> {
    if !valid_change_id(change_id) {
        return None;
    }
    let path = changes_dir(project_root)
        .join(change_id)
        .join("test-results.json");
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// The planned verification capability a change records for the Definition
/// of Ready (`openspec/changes/<id>/verification-plan.json`). A missing or
/// malformed file is `None`: the DoR gate then reports the plan criterion as
/// unmet instead of guessing.
pub fn read_verification_plan(project_root: &Path, change_id: &str) -> Option<VerificationPlan> {
    if !valid_change_id(change_id) {
        return None;
    }
    let path = changes_dir(project_root)
        .join(change_id)
        .join("verification-plan.json");
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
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

/// Reads one change's artifacts from `<root>/openspec/changes/<id>`. An
/// invalid id or a missing directory yields the empty set — the caller
/// attaches nothing.
pub fn read_change_artifacts(project_root: &Path, change_id: &str) -> ChangeArtifacts {
    if !valid_change_id(change_id) {
        return ChangeArtifacts::default();
    }
    let dir = changes_dir(project_root).join(change_id);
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
    ChangeArtifacts {
        proposal,
        supplemental_docs,
        breakdown,
        current_state_doc,
        verification_plan,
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
}
