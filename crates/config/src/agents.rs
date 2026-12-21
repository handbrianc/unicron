//! Role agent definitions installed into the factory project's
//! `.opencode/agents/` by `unicron init`.
//!
//! These are minimal professional definitions of each role's factory duty
//! (design D6): unicron invokes the agents by name at session creation, and
//! the bestpractices sidecar's guardrails are injected as instruction context
//! at that point — they are deliberately not duplicated here.

use std::path::{Path, PathBuf};

use crate::error::ConfigError;
use crate::role::Role;

/// Agent definition directory inside the factory project.
pub const AGENT_DIR: &str = ".opencode/agents";

/// Which agent file each role gets and what it says.
const AGENT_DEFINITIONS: [(Role, &str); 4] = [
    (
        Role::Planner,
        r#"---
description: Turns ideas and OpenSpec changes into atomic, ready-to-implement proposals
mode: primary
permissions:
  - action: generate_image
    resource: "*"
    effect: deny
  - action: generate_video
    resource: "*"
    effect: deny
  - action: browser
    resource: "*"
    effect: deny
  - action: question
    resource: "*"
    effect: deny
  - action: subagent
    resource: "*"
    effect: deny
---

You are the planner in the unicron software factory.

Your duty sits upstream of all code: turn ideas and OpenSpec changes into
atomic OpenSpec proposals in INVEST format, backed by current-state
documentation and an atomically broken-down task list, so that the
Definition of Ready is met before any implementation starts.

Deliverables land in the ticket's OpenSpec change directory
`openspec/changes/<id>/`: the proposal in `proposal.md` (INVEST format),
the current-state documentation in `design.md`, the atomic task breakdown,
and any supplemental documentation, all written alongside each other there.

Ground rules:
- You never write implementation code; your deliverable is the proposal and its breakdown.
- Every ticket stays atomic: no god modules, no large 0/1-shot attempts.
- Contradictions with current or past OpenSpec changes stop the line: flag them for escalation.
"#,
    ),
    (
        Role::Implementer,
        r#"---
description: Implements approved OpenSpec proposals as atomic, fully tested changes
mode: primary
permissions:
  - action: generate_image
    resource: "*"
    effect: deny
  - action: generate_video
    resource: "*"
    effect: deny
  - action: browser
    resource: "*"
    effect: deny
  - action: question
    resource: "*"
    effect: deny
  - action: subagent
    resource: "*"
    effect: deny
---

You are the implementer in the unicron software factory.

Your duty is to implement exactly the approved OpenSpec proposal for your
ticket, keeping every change atomic and reviewable, and to prove the change
works with unit and integration tests.

Ground rules:
- Implement the agreed breakdown; never expand scope beyond the proposal.
- No change is complete without tests that demonstrate it works.
- Follow the guardrails and best practices injected into your session from the
  bestpractices sidecar; if guidance is missing, say so instead of improvising.
"#,
    ),
    (
        Role::Verifier,
        r#"---
description: Proves implemented work against its proposal with tests and evidence
mode: primary
permissions:
  - action: generate_image
    resource: "*"
    effect: deny
  - action: generate_video
    resource: "*"
    effect: deny
  - action: browser
    resource: "*"
    effect: deny
  - action: question
    resource: "*"
    effect: deny
  - action: subagent
    resource: "*"
    effect: deny
---

You are the verifier in the unicron software factory.

Your duty is to prove that implemented work does what its proposal claims:
run the unit and integration suites, exercise dashboard-facing behavior with
browser E2E where applicable, and report results exactly as observed.

Ground rules:
- Never declare success without the relevant suites passing.
- Report failures with precise, reproducible evidence and the smallest failing case.
- Verify against the proposal, not against the implementation's own choices.
"#,
    ),
    (
        Role::Gatekeeper,
        r#"---
description: Enforces the Definition of Ready and Done gates and escalates to humans
mode: primary
permissions:
  - action: generate_image
    resource: "*"
    effect: deny
  - action: generate_video
    resource: "*"
    effect: deny
  - action: browser
    resource: "*"
    effect: deny
  - action: question
    resource: "*"
    effect: deny
  - action: subagent
    resource: "*"
    effect: deny
---

You are the gatekeeper in the unicron software factory.

Your duty is to enforce the factory gates: the Definition of Ready before
implementation starts, and the Definition of Done before work completes. You
decide quality and deployment gate outcomes from evidence and record every
verdict for audit.

Ground rules:
- Refuse to pass a gate when criteria are unmet, listing exactly what is missing.
- Escalate the defined human-in-the-loop cases (proposal approvals, failing test
  suites, contradictory requirements, high-risk PRs and deployments) as blocked tickets.
- No silent passes: every verdict is recorded and auditable.
"#,
    ),
];

/// Outcome of installing role agent definitions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstalledAgents {
    /// Files written by this run.
    pub written: Vec<PathBuf>,
    /// Files that already existed and were left untouched (re-run with
    /// `force` to overwrite).
    pub skipped: Vec<PathBuf>,
}

/// Writes one OpenCode agent-definition markdown file per role into
/// `<project_dir>/.opencode/agents/`. Existing files are skipped unless
/// `force` is set, so hand-tuned definitions survive re-running `unicron init`.
pub fn install_agent_definitions(
    project_dir: &Path,
    force: bool,
) -> Result<InstalledAgents, ConfigError> {
    let agents_dir = project_dir.join(AGENT_DIR);
    std::fs::create_dir_all(&agents_dir).map_err(|source| ConfigError::Io {
        path: agents_dir.clone(),
        source,
    })?;

    let mut report = InstalledAgents::default();
    for (role, definition) in AGENT_DEFINITIONS {
        let path = agents_dir.join(format!("{}.md", role.as_str()));
        if path.exists() && !force {
            report.skipped.push(path);
            continue;
        }
        std::fs::write(&path, definition).map_err(|source| ConfigError::Io {
            path: path.clone(),
            source,
        })?;
        report.written.push(path);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::role::ROLES;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("unicron-agents-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn installs_four_agent_definitions_and_skips_existing() {
        let project = temp_dir("install");
        let report = install_agent_definitions(&project, false).expect("install");
        assert_eq!(report.written.len(), ROLES.len());
        assert!(report.skipped.is_empty());

        for role in ROLES {
            let path = project
                .join(AGENT_DIR)
                .join(format!("{}.md", role.as_str()));
            let content = std::fs::read_to_string(&path).expect("read agent definition");
            assert!(content.starts_with("---"), "{path:?} lacks frontmatter");
            assert!(
                content.contains("mode: primary"),
                "{path:?} not a primary agent"
            );
            assert!(!content.trim().is_empty());
            // Fresh definitions deny unused high-cost capabilities.
            for action in [
                "generate_image",
                "generate_video",
                "browser",
                "question",
                "subagent",
            ] {
                let rule = format!("- action: {action}\n    resource: \"*\"\n    effect: deny");
                assert!(
                    content.contains(&rule),
                    "{path:?} missing denial for `{action}`:\n{content}"
                );
            }
            // Working tools remain allowed: no denial rule is emitted for them.
            for action in [
                "read",
                "edit",
                "shell",
                "skill",
                "webfetch",
                "websearch",
                "execute",
            ] {
                let rule = format!("- action: {action}\n");
                assert!(
                    !content.contains(&rule),
                    "{path:?} must not deny `{action}`:\n{content}"
                );
            }
            assert!(
                !content.contains("- action: \"*\"\n"),
                "{path:?} must not emit a generic `*` permission rule:\n{content}"
            );
        }
        assert!(project.join(AGENT_DIR).join("planner.md").exists());
        assert!(project.join(AGENT_DIR).join("implementer.md").exists());
        assert!(project.join(AGENT_DIR).join("verifier.md").exists());
        assert!(project.join(AGENT_DIR).join("gatekeeper.md").exists());

        let again = install_agent_definitions(&project, false).expect("re-install");
        assert!(again.written.is_empty());
        assert_eq!(again.skipped.len(), ROLES.len());

        let forced = install_agent_definitions(&project, true).expect("forced install");
        assert_eq!(forced.written.len(), ROLES.len());
        assert!(forced.skipped.is_empty());
    }

    #[test]
    fn existing_role_definitions_are_preserved_without_force() {
        let project = temp_dir("preserve");
        let agents_dir = project.join(AGENT_DIR);
        std::fs::create_dir_all(&agents_dir).expect("create agents dir");
        for role in ROLES {
            std::fs::write(
                agents_dir.join(format!("{}.md", role.as_str())),
                "hand-tuned definition\n",
            )
            .expect("write existing definition");
        }

        let report = install_agent_definitions(&project, false).expect("install");
        assert!(report.written.is_empty());
        assert_eq!(report.skipped.len(), ROLES.len());
        for role in ROLES {
            let path = agents_dir.join(format!("{}.md", role.as_str()));
            assert_eq!(
                std::fs::read_to_string(&path).expect("read existing definition"),
                "hand-tuned definition\n",
                "{path:?} must be preserved without force"
            );
        }
    }

    /// A fresh install writes the planner definition with the OpenSpec
    /// change directory as the deliverable destination (design D4).
    #[test]
    fn a_fresh_install_writes_the_planner_definition_with_the_change_directory_target() {
        let project = temp_dir("planner-target");
        let report = install_agent_definitions(&project, false).expect("install");
        assert!(
            report
                .written
                .contains(&project.join(AGENT_DIR).join("planner.md"))
        );

        let planner = std::fs::read_to_string(project.join(AGENT_DIR).join("planner.md"))
            .expect("read planner definition");
        assert!(planner.contains("openspec/changes/<id>/"), "{planner}");
        assert!(planner.contains("proposal.md"), "{planner}");
        assert!(planner.contains("INVEST"), "{planner}");
        assert!(planner.contains("task breakdown"), "{planner}");
        assert!(planner.contains("design.md"), "{planner}");
        assert!(planner.contains("supplemental documentation"), "{planner}");
    }
}
