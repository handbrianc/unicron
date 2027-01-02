//! Deterministic Lean-backed intent proof verification.
//!
//! A change formalizes its proposal's outcomes in
//! `openspec/changes/<change-id>/intent-proof.json` and proves each claim in
//! `openspec/changes/<change-id>/proofs/IntentProofs.lean`. Verification
//! never trusts a checked-in evidence module: it recomputes the SHA-256 digest
//! of every declared project artifact, reads the verifier's recorded
//! `test-results.json`, generates a Lean evidence/claims module from those
//! actual values, and asks the Lean kernel to check each authored theorem and
//! reject forbidden axioms (`sorryAx`, custom axioms).

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Read;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::openspec_fs::{
    read_test_results, rebase_change_path, resolve_intent_proof_dir, valid_change_id,
};
use crate::ticket::TestResults;

/// The manifest filename inside `openspec/changes/<change-id>/`.
pub const INTENT_PROOF_MANIFEST: &str = "intent-proof.json";
/// The proof module directory inside the change directory.
pub const INTENT_PROOF_DIR: &str = "proofs";
/// The proof module filename inside [`INTENT_PROOF_DIR`].
pub const INTENT_PROOF_LEAN_FILE: &str = "IntentProofs.lean";
/// The canonical Lean library embedded in this binary so verification is
/// independent of whatever files happen to exist in the project.
const LEAN_LIBRARY_SOURCE: &str = include_str!("../lean/Unicron/Intent.lean");
/// Lean standard axioms allowed in a verified proof. Anything else — notably
/// `sorryAx` or a user-declared axiom — is rejected by the checker.
pub(crate) const ALLOWED_LEAN_AXIOMS: &[&str] = &["propext", "Quot.sound", "Classical.choice"];
pub(crate) const LEAN_CHECK_TIMEOUT: Duration = Duration::from_secs(120);
pub(crate) const MAX_LEAN_OUTPUT_BYTES: usize = 32 * 1024;
pub(crate) const UNTRUSTED_LEAN_UID: u32 = 65_533;
pub(crate) static LEAN_VERIFICATION_LOCK: Mutex<()> = Mutex::new(());

/// The kind of project artifact a claim binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Proposal,
    BuiltCode,
    TestCode,
}

impl ArtifactKind {
    /// The wire/manifest spelling (`proposal`, `built_code`, `test_code`).
    pub fn as_str(self) -> &'static str {
        match self {
            ArtifactKind::Proposal => "proposal",
            ArtifactKind::BuiltCode => "built_code",
            ArtifactKind::TestCode => "test_code",
        }
    }

    fn lean_constructor(self) -> &'static str {
        match self {
            ArtifactKind::Proposal => ".proposal",
            ArtifactKind::BuiltCode => ".builtCode",
            ArtifactKind::TestCode => ".testCode",
        }
    }
}

/// One declared artifact inside a claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimArtifact {
    pub path: String,
    pub kind: ArtifactKind,
}

/// One claim in `intent-proof.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntentClaim {
    pub id: String,
    pub outcome_id: String,
    pub statement: String,
    pub theorem: String,
    pub artifacts: Vec<ClaimArtifact>,
    pub required_suites: Vec<String>,
}

/// The claims manifest written by the verifier into the change directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntentProofManifest {
    pub change_id: String,
    pub claims: Vec<IntentClaim>,
}

/// One artifact digest bound into the verified result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProofArtifactBinding {
    pub path: String,
    pub kind: ArtifactKind,
    pub sha256: String,
}

/// One claim recorded in the verification result (the drill-down/audit
/// surface).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedClaim {
    pub id: String,
    pub outcome_id: String,
    pub statement: String,
    pub theorem: String,
    pub artifacts: Vec<ProofArtifactBinding>,
    pub required_suites: Vec<String>,
}

/// The deterministic result of verifying one change's intent proof. Persisted
/// on the ticket as a Definition of Done gate input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct IntentProofResult {
    pub verified: bool,
    pub change_id: String,
    pub claims: Vec<VerifiedClaim>,
    pub proposal_sha256: Option<String>,
    pub error: Option<String>,
    pub lean_version: Option<String>,
    /// A concise tail of the checker output (kept for auditing failures).
    pub output: Option<String>,
    /// Fixed proof kind: the Lean proof binds claim metadata, artifact
    /// digests, and recorded suite outcomes together, never runtime behavior.
    #[serde(default = "default_proof_kind")]
    pub proof_kind: String,
}

/// Canonical proof kind label for evidence-binding verification.
pub const EVIDENCE_BINDING_PROOF_KIND: &str = "evidence_binding";

fn default_proof_kind() -> String {
    EVIDENCE_BINDING_PROOF_KIND.to_string()
}

impl IntentProofResult {
    /// A failed verification carrying the named reason.
    pub fn failed(change_id: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            verified: false,
            change_id: change_id.into(),
            claims: Vec::new(),
            proposal_sha256: None,
            error: Some(error.into()),
            lean_version: None,
            output: None,
            proof_kind: default_proof_kind(),
        }
    }

    /// A verified result with its claims and bound metadata.
    pub fn verified(
        change_id: impl Into<String>,
        claims: Vec<VerifiedClaim>,
        proposal_sha256: Option<String>,
        lean_version: Option<String>,
        output: Option<String>,
    ) -> Self {
        Self {
            verified: true,
            change_id: change_id.into(),
            claims,
            proposal_sha256,
            error: None,
            lean_version,
            output,
            proof_kind: default_proof_kind(),
        }
    }
}

/// Validates a manifest against the change id being verified and the schema
/// contract (paths checked later against the project root).
fn validate_manifest(
    manifest: &IntentProofManifest,
    expected_change_id: &str,
) -> Result<(), String> {
    if manifest.change_id.trim().is_empty() {
        return Err("manifest change_id is empty".to_string());
    }
    if manifest.change_id != expected_change_id {
        return Err(format!(
            "manifest change_id `{}` does not match the linked change id `{expected_change_id}`",
            manifest.change_id
        ));
    }
    if manifest.claims.is_empty() {
        return Err("manifest declares no claims".to_string());
    }
    let mut ids = HashSet::new();
    let mut theorems = HashSet::new();
    let mut safe_ids = HashSet::new();
    for claim in &manifest.claims {
        let label = if claim.id.trim().is_empty() {
            "<unnamed>"
        } else {
            claim.id.trim()
        };
        if claim.id.trim().is_empty() {
            return Err("a claim has an empty id".to_string());
        }
        if claim.outcome_id.trim().is_empty() {
            return Err(format!("claim `{label}` has an empty outcome_id"));
        }
        if claim.statement.trim().is_empty() {
            return Err(format!("claim `{label}` has an empty statement"));
        }
        if claim.theorem.trim().is_empty() {
            return Err(format!("claim `{label}` has an empty theorem name"));
        }
        if !valid_lean_identifier(&claim.theorem) {
            return Err(format!(
                "claim `{label}` theorem `{}` is not a bare Lean identifier \
                 (declare the theorem inside namespace `UnicronProofs` and store \
                 only its bare name, for example `claim_demo_outcome`, not \
                 `UnicronProofs.claim_demo_outcome`)",
                claim.theorem
            ));
        }
        if !ids.insert(claim.id.clone()) {
            return Err(format!("duplicate claim id `{}`", claim.id));
        }
        if !theorems.insert(claim.theorem.clone()) {
            return Err(format!(
                "duplicate theorem name `{}` in claim `{label}`",
                claim.theorem
            ));
        }
        let safe = safe_claim_id(&claim.id);
        if !safe_ids.insert(safe.clone()) {
            return Err(format!(
                "claim ids collide after Lean identifier normalization (`{}` -> `{safe}`)",
                claim.id
            ));
        }

        let mut kinds = HashSet::new();
        let mut seen_paths = HashSet::new();
        for artifact in &claim.artifacts {
            validate_relative_artifact_path(&artifact.path, label)?;
            if !seen_paths.insert((artifact.path.as_str(), artifact.kind)) {
                return Err(format!(
                    "claim `{label}` declares duplicate artifact `{}` ({})",
                    artifact.path,
                    artifact.kind.as_str()
                ));
            }
            kinds.insert(artifact.kind);
        }
        if !kinds.contains(&ArtifactKind::Proposal) {
            return Err(format!(
                "claim `{label}` must declare at least one proposal artifact"
            ));
        }
        if !kinds.contains(&ArtifactKind::BuiltCode) {
            return Err(format!(
                "claim `{label}` must declare at least one built_code artifact"
            ));
        }
        if !kinds.contains(&ArtifactKind::TestCode) {
            return Err(format!(
                "claim `{label}` must declare at least one test_code artifact"
            ));
        }

        if claim.required_suites.is_empty() {
            return Err(format!("claim `{label}` declares no required suites"));
        }
        let mut suites = HashSet::new();
        for suite in &claim.required_suites {
            if !matches!(suite.as_str(), "unit" | "integration" | "e2e") {
                return Err(format!(
                    "claim `{label}` names unknown required suite `{suite}` (expected unit, integration, or e2e)"
                ));
            }
            if !suites.insert(suite.as_str()) {
                return Err(format!("claim `{label}` repeats required suite `{suite}`"));
            }
        }
    }
    Ok(())
}

/// Validates the syntax of a relative artifact path; project containment and
/// existence are checked when the file is read.
fn validate_relative_artifact_path(path: &str, claim_label: &str) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err(format!(
            "claim `{claim_label}` declares an empty artifact path"
        ));
    }
    if path.contains('\\') {
        return Err(format!(
            "claim `{claim_label}` artifact path `{path}` uses a separator this verifier does not accept"
        ));
    }
    let parsed = Path::new(path);
    if parsed.is_absolute() {
        return Err(format!(
            "claim `{claim_label}` artifact path `{path}` must be relative to the project"
        ));
    }
    for component in parsed.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "claim `{claim_label}` artifact path `{path}` escapes the project"
                ));
            }
        }
    }
    Ok(())
}

fn valid_lean_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '\'')
}

/// The deterministic Lean identifier segment for a claim id.
pub fn safe_claim_id(id: &str) -> String {
    let mut safe = String::new();
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            safe.push(ch);
        } else {
            safe.push('_');
        }
    }
    if safe.is_empty() {
        safe.push_str("claim");
    } else if safe.as_bytes()[0].is_ascii_digit() {
        safe.insert_str(0, "c_");
    }
    safe
}

fn claims_without_digests(manifest: &IntentProofManifest) -> Vec<VerifiedClaim> {
    manifest
        .claims
        .iter()
        .map(|claim| VerifiedClaim {
            id: claim.id.clone(),
            outcome_id: claim.outcome_id.clone(),
            statement: claim.statement.clone(),
            theorem: claim.theorem.clone(),
            artifacts: claim
                .artifacts
                .iter()
                .map(|artifact| ProofArtifactBinding {
                    path: artifact.path.clone(),
                    kind: artifact.kind,
                    sha256: String::new(),
                })
                .collect(),
            required_suites: claim.required_suites.clone(),
        })
        .collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Reads a project-relative artifact while refusing path escapes and symlink
/// escapes outside the project root.
fn read_project_artifact(project_root: &Path, relative: &str) -> Result<Vec<u8>, String> {
    let root = std::fs::canonicalize(project_root).map_err(|error| {
        format!(
            "cannot resolve project root `{}`: {error}",
            project_root.display()
        )
    })?;
    let candidate = root.join(relative);
    let resolved = std::fs::canonicalize(&candidate)
        .map_err(|error| format!("artifact `{relative}` cannot be read: {error}"))?;
    if !resolved.starts_with(&root) {
        return Err(format!(
            "artifact `{relative}` resolves outside the project root"
        ));
    }
    let metadata = std::fs::metadata(&resolved)
        .map_err(|error| format!("artifact `{relative}` cannot be inspected: {error}"))?;
    if !metadata.is_file() {
        return Err(format!("artifact `{relative}` is not a regular file"));
    }
    std::fs::read(&resolved)
        .map_err(|error| format!("artifact `{relative}` cannot be read: {error}"))
}

/// Escapes a Rust string into a Lean string literal.
pub(crate) fn lean_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            c if c.is_control() => {
                let code = c as u32;
                if code <= 0xFFFF {
                    let _ = write!(escaped, "\\u{code:04x}");
                } else {
                    let adjusted = code - 0x10000;
                    let high = 0xD800 + (adjusted >> 10);
                    let low = 0xDC00 + (adjusted & 0x3FF);
                    let _ = write!(escaped, "\\u{high:04x}\\u{low:04x}");
                }
            }
            c => escaped.push(c),
        }
    }
    escaped.push('"');
    escaped
}

pub(crate) fn truncate_output(output: &str) -> String {
    const LIMIT: usize = 4000;
    if output.chars().count() <= LIMIT {
        output.to_string()
    } else {
        let tail: String = output
            .chars()
            .rev()
            .take(LIMIT)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!("…{tail}")
    }
}

fn generate_evidence_module(
    change_id: &str,
    proposal_sha256: &str,
    bindings: &[(ClaimArtifact, String)],
    claims: &[IntentClaim],
    suites: &[(String, crate::ticket::SuiteResult)],
    top_level_residual_risk: Option<&str>,
) -> String {
    let mut module = String::new();
    module.push_str(
        "module\nprelude\npublic import Init.Data.List.Basic\npublic import Unicron.Intent\n\
         @[expose] public section\n\nnamespace UnicronGenerated\nopen Unicron.Intent\n\n",
    );
    module.push_str("def evidence : Evidence := {\n");
    let _ = writeln!(module, "  changeId := {},", lean_string(change_id));
    let _ = writeln!(
        module,
        "  proposalSha256 := {},",
        lean_string(proposal_sha256)
    );
    module.push_str("  bindings := [\n");
    for (index, (artifact, digest)) in bindings.iter().enumerate() {
        let comma = if index + 1 == bindings.len() { "" } else { "," };
        let _ = writeln!(
            module,
            "    {{ path := {}, kind := {}, sha256 := {} }}{comma}",
            lean_string(&artifact.path),
            artifact.kind.lean_constructor(),
            lean_string(digest)
        );
    }
    module.push_str("  ],\n  suites := [\n");
    for (index, (name, suite)) in suites.iter().enumerate() {
        let comma = if index + 1 == suites.len() { "" } else { "," };
        let _ = writeln!(
            module,
            "    {{ name := {}, passed := {}, summary := {} }}{comma}",
            lean_string(name),
            if suite.satisfies_required(name, top_level_residual_risk) {
                "true"
            } else {
                "false"
            },
            lean_string(&suite.summary)
        );
    }
    module.push_str("  ]\n}\n\n");

    for claim in claims {
        let safe = safe_claim_id(&claim.id);
        let bindings_for_claim: Vec<(&ClaimArtifact, &String)> = claim
            .artifacts
            .iter()
            .map(|artifact| {
                let key = (artifact.path.clone(), artifact.kind);
                let digest = bindings
                    .iter()
                    .find(|(candidate, _)| candidate.path == key.0 && candidate.kind == key.1)
                    .map(|(_, digest)| digest)
                    .expect("every claim artifact was digested");
                (artifact, digest)
            })
            .collect();
        let _ = writeln!(module, "def claim_{safe} : Claim := {{");
        let _ = writeln!(module, "  id := {},", lean_string(&claim.id));
        let _ = writeln!(module, "  outcomeId := {},", lean_string(&claim.outcome_id));
        let _ = writeln!(module, "  statement := {},", lean_string(&claim.statement));
        module.push_str("  proposition := fun e =>\n");
        let mut predicates: Vec<String> = bindings_for_claim
            .iter()
            .map(|(artifact, digest)| {
                format!(
                    "e.hasBinding {} {} {}",
                    lean_string(&artifact.path),
                    artifact.kind.lean_constructor(),
                    lean_string(digest)
                )
            })
            .collect();
        predicates.extend(
            claim
                .required_suites
                .iter()
                .map(|suite| format!("e.hasPassingSuite {}", lean_string(suite))),
        );
        for (index, predicate) in predicates.iter().enumerate() {
            let prefix = if index == 0 { "    " } else { "    && " };
            let _ = writeln!(module, "{prefix}{predicate}");
        }
        module.push_str("}\n\n");
    }
    module.push_str("end UnicronGenerated\n\nend\n");
    module
}

/// Deterministic checker theorem names for each manifest claim, in
/// declaration order: `(id, outcome_id, statement, holds)` per claim.
fn intent_check_theorem_names(claims: &[IntentClaim]) -> Vec<String> {
    let mut names = Vec::new();
    for claim in claims {
        let safe = safe_claim_id(&claim.id);
        for suffix in ["id", "outcome_id", "statement", "holds"] {
            names.push(format!("UnicronCheck.claim_{safe}_{suffix}"));
        }
    }
    names
}

fn generate_check_module(_change_id: &str, claims: &[IntentClaim]) -> String {
    let mut module = String::new();
    module.push_str(
        "module\nprelude\npublic import Init.Data.List.Basic\npublic import Unicron.Intent\n\
         public import UnicronGenerated\nimport IntentProofs\npublic section\n\n\
         namespace UnicronCheck\n\n",
    );
    for claim in claims {
        let safe = safe_claim_id(&claim.id);
        let _ = writeln!(
            module,
            "theorem claim_{safe}_id : (UnicronGenerated.claim_{safe}).id = {} := rfl",
            lean_string(&claim.id)
        );
        let _ = writeln!(
            module,
            "theorem claim_{safe}_outcome_id : (UnicronGenerated.claim_{safe}).outcomeId = {} := rfl",
            lean_string(&claim.outcome_id)
        );
        let _ = writeln!(
            module,
            "theorem claim_{safe}_statement : (UnicronGenerated.claim_{safe}).statement = {} := rfl",
            lean_string(&claim.statement)
        );
        let _ = writeln!(
            module,
            "theorem claim_{safe}_holds :\n  (UnicronGenerated.claim_{safe}).id = {} ∧\n  (UnicronGenerated.claim_{safe}).outcomeId = {} ∧\n  (UnicronGenerated.claim_{safe}).statement = {} ∧\n  (UnicronGenerated.claim_{safe}).holds UnicronGenerated.evidence := UnicronProofs.{}",
            lean_string(&claim.id),
            lean_string(&claim.outcome_id),
            lean_string(&claim.statement),
            claim.theorem
        );
    }
    module.push_str("\nend UnicronCheck\n\nend\n");
    module
}

/// Generates the trusted, separate axiom-reporting module. It imports only
/// the checker module through the public module interface; the authored
/// proof module is a private dependency of the checker and is intentionally
/// absent from this module's search path, so authored parser/macro
/// extensions cannot override `#print axioms` here.
pub(crate) fn generate_axiom_report_module(
    checker_module: &str,
    expected_names: &[String],
) -> String {
    let mut module = String::new();
    module.push_str("module\nprelude\npublic import Init.Data.List.Basic\n");
    let _ = writeln!(module, "public import {checker_module}");
    module.push_str("public section\n\n");
    for name in expected_names {
        let _ = writeln!(module, "#print axioms {name}");
    }
    module.push_str("\nend\n");
    module
}

/// Wraps a trusted Lean library (with no import lines of its own) into a
/// module-mode source file whose public definitions expose their bodies so
/// downstream proof/checker modules can reduce them under `decide`.
pub(crate) fn wrap_trusted_library_module(source: &str) -> String {
    format!(
        "module\nprelude\npublic import Init.Data.List.Basic\n\
         @[expose] public section\n{source}\nend\n"
    )
}

/// The trusted lean library wrapped as a module-mode source file.
fn intent_library_module_source() -> String {
    wrap_trusted_library_module(LEAN_LIBRARY_SOURCE)
}

/// Lean commands/tokens that are disallowed in authored proof sources. The
/// trusted proof loader wraps authored proofs in a module and compiles them
/// through a private-import boundary, but the checker module must still
/// elaborate trusted theorem declarations while importing the proof module;
/// rejecting syntax-extension and meta commands prevents authored macros,
/// notation, or meta code from affecting that elaboration at all.
const FORBIDDEN_PROOF_TOKENS: &[&str] = &[
    "macro",
    "macro_rules",
    "syntax",
    "elab",
    "elab_rules",
    "declare_syntax_cat",
    "notation",
    "infix",
    "infixl",
    "infixr",
    "prefix",
    "postfix",
    "initialize",
    "builtin_initialize",
    "run_cmd",
    "run_tac",
    "eval",
    "attribute",
    "module",
    "prelude",
    "parser",
    "command_elab",
    "term_elab",
    "tactic_elab",
    "delaborator",
    "app_unexpander",
    "skipKernelTC",
    "proofAsSorry",
    "byAsSorry",
];

fn reject_forbidden_proof_syntax(source: &str) -> Result<(), String> {
    let chars: Vec<char> = source.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '-' && i + 1 < chars.len() && chars[i + 1] == '-' {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '-' {
            let mut depth = 1usize;
            i += 2;
            while i < chars.len() && depth > 0 {
                if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '-' {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '-' && i + 1 < chars.len() && chars[i + 1] == '/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if ch == '"' {
            i += 1;
            while i < chars.len() {
                match chars[i] {
                    '\\' => i = (i + 2).min(chars.len()),
                    '"' => {
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            continue;
        }
        if ch == '«' {
            i += 1;
            while i < chars.len() && chars[i] != '»' {
                i += 1;
            }
            if i < chars.len() {
                i += 1;
            }
            continue;
        }
        if ch.is_alphanumeric() || ch == '_' {
            let start = i;
            i += 1;
            while i < chars.len()
                && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '\'')
            {
                i += 1;
            }
            let token: String = chars[start..i].iter().collect();
            if FORBIDDEN_PROOF_TOKENS.contains(&token.as_str()) {
                return Err(format!(
                    "authored proof uses forbidden Lean command or meta/syntax token `{token}`"
                ));
            }
            continue;
        }
        i += 1;
    }
    Ok(())
}

/// Removes comments from one Lean source line for header inspection, tracking
/// nested block comments across lines.
fn clean_lean_line(line: &str, in_block_comment: &mut bool) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut cleaned = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        if *in_block_comment {
            if chars[i] == '-' && i + 1 < chars.len() && chars[i + 1] == '/' {
                *in_block_comment = false;
                i += 2;
            } else if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '-' {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if chars[i] == '-' && i + 1 < chars.len() && chars[i + 1] == '-' {
            break;
        }
        if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '-' {
            *in_block_comment = true;
            i += 2;
            continue;
        }
        cleaned.push(chars[i]);
        i += 1;
    }
    cleaned
}

/// Splits leading Lean `import` lines from an authored (non-module) proof
/// source, allowing blank lines and comments before/between imports. Returns
/// the imported module names and the remaining body source.
fn split_lean_imports(source: &str) -> (Vec<String>, String) {
    let mut imports = Vec::new();
    let mut body = String::new();
    let mut seen_command = false;
    let mut in_block_comment = false;

    for line in source.lines() {
        let cleaned = clean_lean_line(line, &mut in_block_comment);
        let trimmed = cleaned.trim();
        if !seen_command && let Some(after_import) = trimmed.strip_prefix("import") {
            let mut parts = after_import.split_whitespace();
            let module = parts.next().unwrap_or("");
            if after_import
                .chars()
                .next()
                .is_some_and(|c| c.is_whitespace())
                && parts.next().is_none()
                && !module.is_empty()
                && module
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
            {
                if !imports.iter().any(|existing: &String| existing == module) {
                    imports.push(module.to_string());
                }
                continue;
            }
        }
        if !trimmed.is_empty() {
            seen_command = true;
        }
        body.push_str(line);
        body.push('\n');
    }
    (imports, body)
}

/// Validates authored proof syntax and wraps the proof in module form with
/// the trusted imports declared publicly. The proof module is imported
/// privately by the checker module so authored parser/macro extensions do not
/// escape its module boundary.
fn prepare_authored_proof_module(proof_source: &str) -> Result<String, String> {
    reject_forbidden_proof_syntax(proof_source)?;
    let (parsed_imports, body) = split_lean_imports(proof_source);
    let mut imports: Vec<String> = ["Init.Data.List.Basic", "Unicron.Intent", "UnicronGenerated"]
        .into_iter()
        .map(str::to_string)
        .collect();
    for module in parsed_imports {
        let module = if module == "Init" {
            "Init.Data.List.Basic".to_string()
        } else {
            module
        };
        if !imports.iter().any(|existing| existing == &module) {
            imports.push(module);
        }
    }
    let mut module = String::new();
    module.push_str("module\nprelude\n");
    for import in imports {
        let _ = writeln!(module, "public import {import}");
    }
    module.push_str("public section\n");
    module.push_str(&body);
    if !module.ends_with('\n') {
        module.push('\n');
    }
    module.push_str("end\n");
    Ok(module)
}

/// Validates Lean's `#print axioms` output for every expected checker
/// theorem. Missing, duplicate, malformed, or unrecognized reports and any
/// axiom outside [`ALLOWED_LEAN_AXIOMS`] fail closed. Wrapped reports (the
/// formatter may break the axiom list across indented continuation lines) are
/// reassembled before parsing so valid long reports are not rejected.
pub(crate) fn validate_axiom_reports(
    output: &str,
    expected_names: &[String],
) -> Result<(), String> {
    let lines: Vec<&str> = output.lines().collect();
    for name in expected_names {
        let quoted = format!("'{name}'");
        let mut reports = 0usize;
        let mut index = 0usize;
        while index < lines.len() {
            let trimmed = lines[index].trim();
            let Some(after_quote) = trimmed.strip_prefix(&quoted) else {
                index += 1;
                continue;
            };
            if !after_quote
                .chars()
                .next()
                .is_some_and(|c| c == ':' || c.is_whitespace())
            {
                index += 1;
                continue;
            }
            reports += 1;
            if reports > 1 {
                return Err(format!(
                    "Lean checker reported axioms for `{name}` more than once"
                ));
            }
            let rest = after_quote
                .trim_start_matches(|c: char| c == ':' || c.is_whitespace())
                .trim();
            if rest == "does not depend on any axioms" {
                index += 1;
                continue;
            }
            let Some(list_tail) = rest.strip_prefix("depends on axioms:") else {
                return Err(format!(
                    "unrecognized Lean axiom report for `{name}`: {trimmed}"
                ));
            };
            let mut list = list_tail.trim().to_string();
            if !list.starts_with('[') {
                return Err(format!("malformed Lean axiom list for `{name}`: {trimmed}"));
            }
            let mut consumed_end = index + 1;
            while !list.contains(']') {
                if consumed_end >= lines.len() {
                    return Err(format!("malformed Lean axiom list for `{name}`: {trimmed}"));
                }
                list.push(' ');
                list.push_str(lines[consumed_end].trim());
                consumed_end += 1;
            }
            let Some(close) = list.find(']') else {
                return Err(format!("malformed Lean axiom list for `{name}`: {trimmed}"));
            };
            if !list[close + 1..].trim().is_empty() {
                return Err(format!("malformed Lean axiom list for `{name}`: {trimmed}"));
            }
            let inner = &list[1..close];
            if inner.trim().is_empty() {
                return Err(format!("malformed Lean axiom list for `{name}`: {trimmed}"));
            }
            for axiom in inner.split(',').map(str::trim) {
                if axiom.is_empty() {
                    return Err(format!("malformed Lean axiom list for `{name}`: {trimmed}"));
                }
                if !ALLOWED_LEAN_AXIOMS.contains(&axiom) {
                    return Err(format!("proof `{name}` depends on forbidden axiom {axiom}"));
                }
            }
            index = consumed_end;
        }
        if reports == 0 {
            return Err(format!("Lean checker did not report axioms for `{name}`"));
        }
    }
    Ok(())
}

fn suites_from_results(results: &TestResults) -> Vec<(String, crate::ticket::SuiteResult)> {
    let mut suites = Vec::new();
    if let Some(unit) = &results.unit {
        suites.push(("unit".to_string(), unit.clone()));
    }
    if let Some(integration) = &results.integration {
        suites.push(("integration".to_string(), integration.clone()));
    }
    if let Some(e2e) = &results.e2e {
        suites.push(("e2e".to_string(), e2e.clone()));
    }
    suites
}

pub(crate) fn resolve_executable(executable: &Path) -> Result<PathBuf, String> {
    let candidates = if executable.is_absolute() || executable.components().count() > 1 {
        vec![executable.to_path_buf()]
    } else {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|directory| directory.join(executable))
            .collect()
    };
    candidates
        .into_iter()
        .find(|candidate| candidate.is_file())
        .map(|candidate| {
            if candidate.is_absolute() {
                candidate
            } else {
                std::env::current_dir().unwrap_or_default().join(candidate)
            }
        })
        .ok_or_else(|| format!("Lean binary `{}` could not be found", executable.display()))
}

pub(crate) fn elan_home_for(executable: &Path) -> Option<PathBuf> {
    std::env::var_os("ELAN_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            executable
                .parent()
                .filter(|directory| directory.file_name().is_some_and(|name| name == "bin"))
                .and_then(Path::parent)
                .filter(|path| {
                    path.join("toolchains").is_dir() || path.join("settings.toml").is_file()
                })
                .map(Path::to_path_buf)
        })
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".elan")))
        .filter(|path| path.is_dir())
        .or_else(|| {
            Path::new("/opt/elan")
                .is_dir()
                .then(|| PathBuf::from("/opt/elan"))
        })
}

pub(crate) fn isolated_runtime_available() -> Result<(), String> {
    #[cfg(unix)]
    {
        // The dedicated verifier container runs as root only so it can start
        // Lean as a unique, unprivileged user. The container itself supplies
        // the read-only filesystem, project mounts, network, and resource
        // boundaries.
        if unsafe { libc::geteuid() } != 0 {
            return Err(
                "isolated intent proof verification requires the dedicated root verifier runtime"
                    .to_string(),
            );
        }
        if std::env::var_os("UNICRON_LEAN_VERIFIER_WORKER").as_deref()
            != Some(std::ffi::OsStr::new("1"))
        {
            return Err(
                "isolated intent proof verification is only available in the verifier worker"
                    .to_string(),
            );
        }
        let output = Command::new("setpriv")
            .arg("--version")
            .output()
            .map_err(|error| format!("required `setpriv` utility is unavailable: {error}"))?;
        if !output.status.success() {
            return Err("required `setpriv` utility is unavailable".to_string());
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        Err("isolated intent proof verification requires a Unix runtime".to_string())
    }
}

#[cfg(unix)]
pub(crate) fn prepare_untrusted_proof_directory(path: &Path) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;

    let path_c = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|error| format!("invalid proof work directory: {error}"))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
        .map_err(|error| format!("could not restrict proof work directory: {error}"))?;
    // The UID is private to this process and verification is serialized, so
    // concurrent proof jobs cannot write each other's scratch directories.
    let result = unsafe { libc::chown(path_c.as_ptr(), UNTRUSTED_LEAN_UID, UNTRUSTED_LEAN_UID) };
    if result != 0 {
        return Err(format!(
            "could not assign the proof work directory to the isolated Lean user: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn prepare_untrusted_proof_directory(_path: &Path) -> Result<(), String> {
    Err("isolated intent proof verification requires a Unix runtime".to_string())
}

pub(crate) fn read_limited(mut reader: impl Read) -> Vec<u8> {
    let mut output = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let remaining = MAX_LEAN_OUTPUT_BYTES.saturating_sub(output.len());
                output.extend_from_slice(&chunk[..read.min(remaining)]);
            }
        }
    }
    output
}

pub(crate) fn join_output_reader(reader: thread::JoinHandle<Vec<u8>>) -> String {
    let output = reader.join().unwrap_or_default();
    let mut output = String::from_utf8_lossy(&output).into_owned();
    if output.len() >= MAX_LEAN_OUTPUT_BYTES {
        output.push_str("\n[Lean output truncated]");
    }
    output
}

pub(crate) fn run_child(
    mut command: Command,
    description: &str,
    deadline: Instant,
) -> Result<String, String> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().map_err(|error| {
        if description.starts_with("setpriv") {
            format!("required privilege isolation utility `setpriv` could not start: {error}")
        } else {
            format!("Lean command could not be started: {error}")
        }
    })?;
    let stdout = child.stdout.take().expect("piped Lean stdout");
    let stderr = child.stderr.take().expect("piped Lean stderr");
    let stdout_reader = thread::spawn(move || read_limited(stdout));
    let stderr_reader = thread::spawn(move || read_limited(stderr));

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                #[cfg(unix)]
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                let _ = join_output_reader(stdout_reader);
                let _ = join_output_reader(stderr_reader);
                return Err("Lean verification exceeded the 120 second deadline".to_string());
            }
            Err(error) => {
                #[cfg(unix)]
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                let _ = join_output_reader(stdout_reader);
                let _ = join_output_reader(stderr_reader);
                return Err(format!("could not wait for Lean subprocess: {error}"));
            }
        }
    };
    let stdout = join_output_reader(stdout_reader);
    let stderr = join_output_reader(stderr_reader);
    let output = format!("{stdout}\n{stderr}");
    if !status.success() {
        let failure = if description.starts_with("setpriv") {
            "isolated Lean execution failed"
        } else {
            "Lean command failed"
        };
        return Err(format!(
            "{failure} (`{description}`): {}",
            truncate_output(output.trim())
        ));
    }
    Ok(output)
}

#[cfg(unix)]
pub(crate) fn make_world_readable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(metadata) = std::fs::metadata(path) else {
        return;
    };
    let mode = if metadata.is_dir() { 0o755 } else { 0o644 };
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    if metadata.is_dir()
        && let Ok(entries) = std::fs::read_dir(path)
    {
        for entry in entries.flatten() {
            make_world_readable(&entry.path());
        }
    }
}

#[cfg(not(unix))]
pub(crate) fn make_world_readable(_path: &Path) {}

#[cfg(unix)]
pub(crate) fn set_directory_mode(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(|error| format!("could not set permissions on `{}`: {error}", path.display()))
}

#[cfg(not(unix))]
pub(crate) fn set_directory_mode(_path: &Path, _mode: u32) -> Result<(), String> {
    Err("isolated intent proof verification requires a Unix runtime".to_string())
}

pub(crate) fn run_lean_command(
    lean_bin: &Path,
    lean_path_dirs: &[&Path],
    untrusted: bool,
    working_dir: &Path,
    args: &[&str],
    deadline: Instant,
) -> Result<String, String> {
    let executable = resolve_executable(lean_bin)?;
    let elan_home = elan_home_for(&executable);
    let mut command = if untrusted {
        let mut command = Command::new("setpriv");
        command.args([
            format!("--reuid={UNTRUSTED_LEAN_UID}"),
            format!("--regid={UNTRUSTED_LEAN_UID}"),
        ]);
        command.args(["--clear-groups", "--no-new-privs", "--"]);
        command.arg(&executable);
        command
    } else {
        Command::new(&executable)
    };
    let mut path = std::ffi::OsString::new();
    if let Some(elan_home) = &elan_home {
        path.push(elan_home.join("bin"));
        path.push(":");
    }
    path.push("/usr/local/bin:/usr/bin:/bin");
    let lean_path = lean_path_dirs
        .iter()
        .map(|dir| dir.display().to_string())
        .collect::<Vec<_>>()
        .join(":");
    command
        .args(args)
        .current_dir(working_dir)
        .env_clear()
        .env("HOME", "/tmp")
        .env("TMPDIR", "/tmp")
        .env("PATH", path)
        .env("LEAN_PATH", lean_path);
    if let Some(elan_home) = elan_home {
        command.env("ELAN_HOME", elan_home);
    }
    let description = format!(
        "{} {}",
        if untrusted { "setpriv" } else { "lean" },
        args.join(" ")
    );
    run_child(command, &description, deadline)
}

/// Compiles the embedded library, generated evidence/claims, authored proof,
/// checker wrapper, and separate trusted axiom-report module in a temporary
/// work directory, returning the Lean version and report output on success.
fn execute_lean_check(
    lean_bin: &Path,
    change_id: &str,
    proof_source: &str,
    evidence_source: &str,
    check_source: &str,
    expected_check_theorems: &[String],
) -> Result<(String, String), String> {
    let _verification_guard = LEAN_VERIFICATION_LOCK
        .lock()
        .map_err(|_| "Lean verification lock was poisoned".to_string())?;
    isolated_runtime_available()?;
    let proof_module_source = prepare_authored_proof_module(proof_source)?;
    let report_source = generate_axiom_report_module("UnicronCheck", expected_check_theorems);
    let deadline = Instant::now() + LEAN_CHECK_TIMEOUT;
    let work_dir: PathBuf =
        std::env::temp_dir().join(format!("unicron-intent-proof-{}", Uuid::new_v4()));
    let trusted_dir = work_dir.join("trusted");
    let proof_dir = work_dir.join("proof");
    let check_dir = work_dir.join("check");
    let report_dir = work_dir.join("report");
    std::fs::create_dir_all(trusted_dir.join("Unicron"))
        .map_err(|error| format!("could not create proof work directory: {error}"))?;
    std::fs::create_dir_all(&proof_dir)
        .map_err(|error| format!("could not create proof work directory: {error}"))?;
    std::fs::create_dir_all(&report_dir)
        .map_err(|error| format!("could not create proof work directory: {error}"))?;
    set_directory_mode(&work_dir, 0o755)?;
    set_directory_mode(&trusted_dir, 0o755)?;
    set_directory_mode(&report_dir, 0o755)?;
    let result = (|| -> Result<(String, String), String> {
        std::fs::write(
            trusted_dir.join("Unicron/Intent.lean"),
            intent_library_module_source(),
        )
        .map_err(|error| format!("could not write Lean library: {error}"))?;
        std::fs::write(trusted_dir.join("UnicronGenerated.lean"), evidence_source)
            .map_err(|error| format!("could not write generated evidence: {error}"))?;
        std::fs::write(trusted_dir.join("UnicronCheck.lean"), check_source)
            .map_err(|error| format!("could not write checker module: {error}"))?;
        std::fs::write(report_dir.join("AxiomCheck.lean"), report_source)
            .map_err(|error| format!("could not write axiom report module: {error}"))?;
        std::fs::write(proof_dir.join("IntentProofs.lean"), proof_module_source)
            .map_err(|error| format!("could not write proof module: {error}"))?;
        make_world_readable(&trusted_dir);
        make_world_readable(&report_dir);

        let version_output = run_lean_command(
            lean_bin,
            &[&trusted_dir],
            false,
            &trusted_dir,
            &["--version"],
            deadline,
        )?;
        let lean_version = version_output
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .to_string();

        let mut transcript = String::new();
        transcript.push_str(&run_lean_command(
            lean_bin,
            &[&trusted_dir],
            false,
            &trusted_dir,
            &["-o", "Unicron/Intent.olean", "Unicron/Intent.lean"],
            deadline,
        )?);
        transcript.push('\n');
        transcript.push_str(&run_lean_command(
            lean_bin,
            &[&trusted_dir],
            false,
            &trusted_dir,
            &["-o", "UnicronGenerated.olean", "UnicronGenerated.lean"],
            deadline,
        )?);
        transcript.push('\n');
        make_world_readable(&trusted_dir);
        prepare_untrusted_proof_directory(&proof_dir)?;
        transcript.push_str(&run_lean_command(
            lean_bin,
            &[&trusted_dir, &proof_dir],
            true,
            &work_dir,
            &["-o", "proof/IntentProofs.olean", "proof/IntentProofs.lean"],
            deadline,
        )?);
        transcript.push('\n');
        std::fs::create_dir_all(&check_dir)
            .map_err(|error| format!("could not create checker directory: {error}"))?;
        prepare_untrusted_proof_directory(&check_dir)?;
        transcript.push_str(&run_lean_command(
            lean_bin,
            &[&trusted_dir, &proof_dir],
            true,
            &work_dir,
            &[
                "-o",
                "check/UnicronCheck.olean",
                "trusted/UnicronCheck.lean",
            ],
            deadline,
        )?);
        transcript.push('\n');
        // The report module deliberately omits the proof directory from
        // LEAN_PATH: the checker imports the authored proof only through its
        // private module boundary, so authored macros/extensions are not
        // loaded here and cannot override `#print axioms`.
        let check_output = run_lean_command(
            lean_bin,
            &[&trusted_dir, &check_dir],
            true,
            &work_dir,
            &["report/AxiomCheck.lean"],
            deadline,
        )?;
        validate_axiom_reports(&check_output, expected_check_theorems)?;
        transcript.push_str(&check_output);
        if !transcript.ends_with('\n') {
            transcript.push('\n');
        }
        let marker = format!("UNICRON_PROOF_VERIFIED {change_id}");
        transcript.push_str(&marker);
        transcript.push('\n');
        Ok((lean_version, truncate_output(&transcript)))
    })();
    let _ = std::fs::remove_dir_all(&work_dir);
    result
}

/// Verifies a change's Lean intent proof against the ticket's project.
///
/// `lean_bin` is the Lean executable to invoke (the caller resolves any
/// deployment configuration; core reads no environment).
pub fn verify_intent_proof(
    project_root: &Path,
    change_id: &str,
    lean_bin: &Path,
) -> IntentProofResult {
    if !valid_change_id(change_id) {
        return IntentProofResult::failed(
            change_id,
            format!("invalid OpenSpec change id `{change_id}`"),
        );
    }
    let change_dir = match resolve_intent_proof_dir(project_root, change_id) {
        Ok(Some(relative)) => relative,
        Ok(None) => {
            return IntentProofResult::failed(
                change_id,
                format!(
                    "intent-proof manifest `openspec/changes/{change_id}/{INTENT_PROOF_MANIFEST}` is missing or unreadable: OpenSpec change is missing"
                ),
            );
        }
        Err(error) => return IntentProofResult::failed(change_id, error),
    };
    let manifest_path = project_root.join(&change_dir).join(INTENT_PROOF_MANIFEST);
    let manifest_raw = match std::fs::read_to_string(&manifest_path) {
        Ok(raw) => raw,
        Err(error) => {
            return IntentProofResult::failed(
                change_id,
                format!(
                    "intent-proof manifest `openspec/changes/{change_id}/{INTENT_PROOF_MANIFEST}` is missing or unreadable: {error}"
                ),
            );
        }
    };
    let manifest: IntentProofManifest = match serde_json::from_str(&manifest_raw) {
        Ok(manifest) => manifest,
        Err(error) => {
            return IntentProofResult::failed(
                change_id,
                format!("intent-proof manifest is malformed: {error}"),
            );
        }
    };
    let mut result = IntentProofResult {
        verified: false,
        change_id: change_id.to_string(),
        claims: claims_without_digests(&manifest),
        proposal_sha256: None,
        error: None,
        lean_version: None,
        output: None,
        proof_kind: default_proof_kind(),
    };
    if let Err(error) = validate_manifest(&manifest, change_id) {
        result.error = Some(error);
        return result;
    }

    let test_results = match read_test_results(project_root, change_id) {
        Some(results) => results,
        None => {
            result.error = Some(format!(
                "recorded test results `openspec/changes/{change_id}/test-results.json` are missing or malformed"
            ));
            return result;
        }
    };
    let suites = suites_from_results(&test_results);

    let proposal_path = rebase_change_path(
        change_id,
        &change_dir,
        &format!("openspec/changes/{change_id}/proposal.md"),
    );
    let proposal_bytes = match read_project_artifact(project_root, &proposal_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            result.error = Some(error);
            return result;
        }
    };
    let proposal_sha256 = sha256_hex(&proposal_bytes);
    result.proposal_sha256 = Some(proposal_sha256.clone());

    // Digest each declared artifact once per distinct (path, kind), preserving
    // first-declared manifest order so evidence is deterministic.
    let mut bindings: Vec<(ClaimArtifact, String)> = Vec::new();
    let mut seen: HashSet<(String, ArtifactKind)> = HashSet::new();
    let mut digests: HashMap<(String, ArtifactKind), String> = HashMap::new();
    for claim in &manifest.claims {
        for artifact in &claim.artifacts {
            let key = (artifact.path.clone(), artifact.kind);
            if !digests.contains_key(&key) {
                let resolved_artifact = rebase_change_path(change_id, &change_dir, &artifact.path);
                match read_project_artifact(project_root, &resolved_artifact) {
                    Ok(bytes) => {
                        let digest = sha256_hex(&bytes);
                        digests.insert(key.clone(), digest.clone());
                        if seen.insert(key) {
                            bindings.push((
                                ClaimArtifact {
                                    path: artifact.path.clone(),
                                    kind: artifact.kind,
                                },
                                digest,
                            ));
                        }
                    }
                    Err(error) => {
                        result.error = Some(format!("claim `{}`: {error}", claim.id));
                        return result;
                    }
                }
            }
        }
    }
    for claim in &mut result.claims {
        for artifact in &mut claim.artifacts {
            if artifact.sha256.is_empty()
                && let Some(digest) = digests.get(&(artifact.path.clone(), artifact.kind))
            {
                artifact.sha256 = digest.clone();
            }
        }
    }

    let proof_path = project_root
        .join(&change_dir)
        .join(INTENT_PROOF_DIR)
        .join(INTENT_PROOF_LEAN_FILE);
    let proof_source = match std::fs::read_to_string(&proof_path) {
        Ok(source) => source,
        Err(error) => {
            result.error = Some(format!(
                "proof module `openspec/changes/{change_id}/{INTENT_PROOF_DIR}/{INTENT_PROOF_LEAN_FILE}` is missing or unreadable: {error}"
            ));
            return result;
        }
    };
    if proof_source.trim().is_empty() {
        result.error = Some(format!(
            "proof module `openspec/changes/{change_id}/{INTENT_PROOF_DIR}/{INTENT_PROOF_LEAN_FILE}` is empty"
        ));
        return result;
    }

    let evidence_source = generate_evidence_module(
        change_id,
        &proposal_sha256,
        &bindings,
        &manifest.claims,
        &suites,
        test_results.residual_risk.as_deref(),
    );
    let check_source = generate_check_module(change_id, &manifest.claims);
    let check_theorems = intent_check_theorem_names(&manifest.claims);
    match execute_lean_check(
        lean_bin,
        change_id,
        &proof_source,
        &evidence_source,
        &check_source,
        &check_theorems,
    ) {
        Ok((lean_version, output)) => {
            result.verified = true;
            result.lean_version = Some(lean_version);
            result.output = Some(output);
            result
        }
        Err(error) => {
            result.error = Some(error);
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openspec_fs::resolve_change_dir_for_artifact;
    use crate::ticket::{SuiteResult, TestResults};
    use std::fs;

    fn write_artifact(root: &Path, relative: &str, content: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn passing_results() -> TestResults {
        let suite = |summary: &str| SuiteResult {
            passed: true,
            summary: summary.to_string(),
            output_ref: Some("openspec/changes/demo-change/evidence/verification.log".to_string()),
            status: crate::ticket::SuiteStatus::Executed,
            evidence: vec!["tests/verification.rs".to_string()],
            residual_risk: None,
            browser_engine: None,
            browser_runner_evidence: None,
        };
        TestResults {
            unit: Some(suite("42 passed")),
            integration: Some(suite("7 passed")),
            host_e2e: None,
            e2e: None,
            residual_risk: None,
        }
    }

    fn sample_manifest() -> IntentProofManifest {
        IntentProofManifest {
            change_id: "demo-change".to_string(),
            claims: vec![IntentClaim {
                id: "demo-outcome".to_string(),
                outcome_id: "outcome-1".to_string(),
                statement: "The built code and test code realize outcome 1.".to_string(),
                theorem: "demo_outcome".to_string(),
                artifacts: vec![
                    ClaimArtifact {
                        path: "openspec/changes/demo-change/proposal.md".to_string(),
                        kind: ArtifactKind::Proposal,
                    },
                    ClaimArtifact {
                        path: "openspec/changes/demo-change/evidence/built_code.rs".to_string(),
                        kind: ArtifactKind::BuiltCode,
                    },
                    ClaimArtifact {
                        path: "openspec/changes/demo-change/evidence/test_code.rs".to_string(),
                        kind: ArtifactKind::TestCode,
                    },
                ],
                required_suites: vec!["unit".to_string(), "integration".to_string()],
            }],
        }
    }

    fn demo_theorem_type() -> String {
        [
            "(UnicronGenerated.claim_demo_outcome).id = \"demo-outcome\" ∧",
            "(UnicronGenerated.claim_demo_outcome).outcomeId = \"outcome-1\" ∧",
            "  (UnicronGenerated.claim_demo_outcome).statement = \"The built code and test code realize outcome 1.\" ∧",
            "  (UnicronGenerated.claim_demo_outcome).holds UnicronGenerated.evidence",
        ]
        .join("\n  ")
    }

    fn proof_source() -> String {
        format!(
            r#"import Unicron.Intent
import UnicronGenerated
set_option maxRecDepth 100000
namespace UnicronProofs
open Unicron.Intent
theorem demo_outcome :
  {}
  := by decide
end UnicronProofs
"#,
            demo_theorem_type()
        )
    }

    fn two_claim_manifest() -> IntentProofManifest {
        let base = sample_manifest().claims[0].clone();
        let mut first = base.clone();
        first.id = "demo-a".to_string();
        first.outcome_id = "outcome-1".to_string();
        first.statement = "The built code realizes aspect A.".to_string();
        first.theorem = "demo_a".to_string();
        let mut second = base;
        second.id = "demo-b".to_string();
        second.outcome_id = "outcome-1".to_string();
        second.statement = "The test code realizes aspect B.".to_string();
        second.theorem = "demo_b".to_string();
        IntentProofManifest {
            change_id: "demo-change".to_string(),
            claims: vec![first, second],
        }
    }

    fn two_claim_proof_source() -> String {
        let claim_type = |safe: &str, id: &str, outcome: &str, statement: &str| {
            format!(
                "(UnicronGenerated.claim_{safe}).id = \"{id}\" ∧\n  \
                 (UnicronGenerated.claim_{safe}).outcomeId = \"{outcome}\" ∧\n  \
                 (UnicronGenerated.claim_{safe}).statement = \"{statement}\" ∧\n  \
                 (UnicronGenerated.claim_{safe}).holds UnicronGenerated.evidence"
            )
        };
        format!(
            r#"import Unicron.Intent
import UnicronGenerated
set_option maxRecDepth 100000
namespace UnicronProofs
open Unicron.Intent
theorem demo_a :
  {}
  := by decide
theorem demo_b :
  {}
  := by decide
end UnicronProofs
"#,
            claim_type(
                "demo_a",
                "demo-a",
                "outcome-1",
                "The built code realizes aspect A."
            ),
            claim_type(
                "demo_b",
                "demo-b",
                "outcome-1",
                "The test code realizes aspect B."
            )
        )
    }

    fn write_sample_change(root: &Path, manifest: &IntentProofManifest, proof: &str) {
        let change_dir = root.join("openspec/changes/demo-change");
        write_artifact(
            root,
            "openspec/changes/demo-change/proposal.md",
            "# Proposal\n\nOutcome 1.\n",
        );
        write_artifact(
            root,
            "openspec/changes/demo-change/evidence/built_code.rs",
            "pub fn demo() -> bool { true }\n",
        );
        write_artifact(
            root,
            "openspec/changes/demo-change/evidence/test_code.rs",
            "#[test] fn demo_works() { assert!(demo()); }\n",
        );
        fs::write(
            change_dir.join("intent-proof.json"),
            serde_json::to_vec_pretty(manifest).unwrap(),
        )
        .unwrap();
        fs::create_dir_all(change_dir.join("proofs")).unwrap();
        fs::write(change_dir.join("proofs/IntentProofs.lean"), proof).unwrap();
        fs::write(
            change_dir.join("test-results.json"),
            serde_json::to_vec_pretty(&passing_results()).unwrap(),
        )
        .unwrap();
    }

    fn lean_bin() -> Option<PathBuf> {
        if isolated_runtime_available().is_err() {
            eprintln!(
                "skipping real-Lean intent proof test: isolated verifier runtime unavailable"
            );
            return None;
        }
        if let Some(explicit) = std::env::var_os("UNICRON_LEAN_BIN") {
            let path = PathBuf::from(explicit);
            if path.is_file() || Command::new(&path).arg("--version").output().is_ok() {
                return Some(path);
            }
        }
        let output = Command::new("lean").arg("--version").output().ok()?;
        output.status.success().then(|| PathBuf::from("lean"))
    }

    #[test]
    fn timed_out_child_is_killed_and_reaped() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exec sleep 5"]);
        let started = Instant::now();
        let error = run_child(
            command,
            "timeout regression",
            started + Duration::from_millis(50),
        )
        .unwrap_err();
        assert!(error.contains("deadline"));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn unavailable_isolated_runtime_fails_closed() {
        if isolated_runtime_available().is_ok() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        write_sample_change(dir.path(), &sample_manifest(), &proof_source());
        let result = verify_intent_proof(dir.path(), "demo-change", Path::new("/usr/bin/true"));
        assert!(!result.verified);
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|error| error.contains("isolated intent proof verification"))
        );
    }

    #[test]
    fn manifest_validation_rejects_bad_shapes_and_paths() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = sample_manifest();
        write_sample_change(dir.path(), &manifest, &proof_source());

        let missing_built = IntentProofManifest {
            claims: vec![IntentClaim {
                artifacts: manifest.claims[0].artifacts[..2].to_vec(),
                ..manifest.claims[0].clone()
            }],
            ..manifest.clone()
        };
        assert!(
            validate_manifest(&missing_built, "demo-change")
                .unwrap_err()
                .contains("test_code")
        );

        let escape = IntentProofManifest {
            claims: vec![IntentClaim {
                artifacts: vec![
                    ClaimArtifact {
                        path: "../outside".to_string(),
                        kind: ArtifactKind::Proposal,
                    },
                    manifest.claims[0].artifacts[1].clone(),
                    manifest.claims[0].artifacts[2].clone(),
                ],
                ..manifest.claims[0].clone()
            }],
            ..manifest.clone()
        };
        assert!(
            validate_manifest(&escape, "demo-change")
                .unwrap_err()
                .contains("escapes the project")
        );

        let mut wrong_change = manifest.clone();
        wrong_change.change_id = "other".to_string();
        assert!(
            validate_manifest(&wrong_change, "demo-change")
                .unwrap_err()
                .contains("does not match")
        );

        let bad_theorem = IntentProofManifest {
            claims: vec![IntentClaim {
                theorem: "bad name".to_string(),
                ..manifest.claims[0].clone()
            }],
            ..manifest.clone()
        };
        assert!(
            validate_manifest(&bad_theorem, "demo-change")
                .unwrap_err()
                .contains("Lean identifier")
        );

        let qualified_theorem = IntentProofManifest {
            claims: vec![IntentClaim {
                theorem: "UnicronProofs.demo_outcome".to_string(),
                ..manifest.claims[0].clone()
            }],
            ..manifest.clone()
        };
        let error = validate_manifest(&qualified_theorem, "demo-change").unwrap_err();
        assert!(error.contains("bare Lean identifier"), "{error}");
        assert!(error.contains("claim_demo_outcome"), "{error}");
        assert!(
            error.contains("UnicronProofs.claim_demo_outcome"),
            "{error}"
        );
    }

    #[test]
    fn manifest_validation_allows_multiple_claims_sharing_one_outcome_id() {
        let manifest = two_claim_manifest();
        validate_manifest(&manifest, "demo-change")
            .expect("multiple claims may share one outcome id when ids/theorems are unique");
        let checker = generate_check_module("demo-change", &manifest.claims);
        assert!(checker.contains("UnicronGenerated.claim_demo_a"));
        assert!(checker.contains("UnicronGenerated.claim_demo_b"));
        let evidence = generate_evidence_module(
            "demo-change",
            "digest",
            &[
                (
                    manifest.claims[0].artifacts[0].clone(),
                    "digest".to_string(),
                ),
                (
                    manifest.claims[0].artifacts[1].clone(),
                    "digest".to_string(),
                ),
                (
                    manifest.claims[0].artifacts[2].clone(),
                    "digest".to_string(),
                ),
            ],
            &manifest.claims,
            &[],
            None,
        );
        assert!(evidence.contains("id := \"demo-a\""));
        assert!(evidence.contains("id := \"demo-b\""));
    }

    #[test]
    fn manifest_validation_still_rejects_duplicate_claim_id_theorem_and_safe_id() {
        let manifest = two_claim_manifest();

        let mut duplicate_id = manifest.clone();
        duplicate_id.claims[1].id = "demo-a".to_string();
        let error = validate_manifest(&duplicate_id, "demo-change").unwrap_err();
        assert!(error.contains("duplicate claim id"), "{error}");

        let mut duplicate_theorem = manifest.clone();
        duplicate_theorem.claims[1].theorem = "demo_a".to_string();
        let error = validate_manifest(&duplicate_theorem, "demo-change").unwrap_err();
        assert!(error.contains("duplicate theorem name"), "{error}");

        let mut duplicate_safe = manifest;
        duplicate_safe.claims[0].id = "demo-a".to_string();
        duplicate_safe.claims[1].id = "demo_a".to_string();
        let error = validate_manifest(&duplicate_safe, "demo-change").unwrap_err();
        assert!(error.contains("Lean identifier normalization"), "{error}");
    }

    #[test]
    fn real_lean_verifies_multiple_claims_sharing_one_outcome_id() {
        let Some(lean) = lean_bin() else {
            eprintln!("skipping real-Lean multi-claim intent proof test: no Lean binary available");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let manifest = two_claim_manifest();
        write_sample_change(dir.path(), &manifest, &two_claim_proof_source());
        let result = verify_intent_proof(dir.path(), "demo-change", &lean);
        assert!(
            result.verified,
            "error: {:?}, output: {:?}",
            result.error, result.output
        );
        assert_eq!(result.claims.len(), 2);
        assert!(
            result
                .claims
                .iter()
                .all(|claim| claim.outcome_id == "outcome-1")
        );
    }

    #[test]
    fn missing_or_malformed_manifest_and_escape_fail_closed_without_lean() {
        let dir = tempfile::tempdir().unwrap();
        let lean = Path::new("definitely-not-lean");
        let result = verify_intent_proof(dir.path(), "demo-change", lean);
        assert!(!result.verified);
        assert!(
            result
                .error
                .as_deref()
                .unwrap()
                .contains("intent-proof manifest")
        );
        assert!(
            verify_intent_proof(dir.path(), "../escape", lean)
                .error
                .unwrap()
                .contains("invalid OpenSpec change id")
        );

        let change_dir = dir.path().join("openspec/changes/demo-change");
        fs::create_dir_all(&change_dir).unwrap();
        fs::write(change_dir.join("intent-proof.json"), "{not json").unwrap();
        let result = verify_intent_proof(dir.path(), "demo-change", lean);
        assert!(result.error.as_deref().unwrap().contains("malformed"));

        write_sample_change(dir.path(), &sample_manifest(), &proof_source());
        fs::write(
            change_dir.join("intent-proof.json"),
            serde_json::to_vec(&IntentProofManifest {
                claims: vec![IntentClaim {
                    artifacts: vec![
                        ClaimArtifact {
                            path: "../outside".to_string(),
                            kind: ArtifactKind::Proposal,
                        },
                        sample_manifest().claims[0].artifacts[1].clone(),
                        sample_manifest().claims[0].artifacts[2].clone(),
                    ],
                    ..sample_manifest().claims[0].clone()
                }],
                ..sample_manifest()
            })
            .unwrap(),
        )
        .unwrap();
        let result = verify_intent_proof(dir.path(), "demo-change", lean);
        assert!(
            result
                .error
                .as_deref()
                .unwrap()
                .contains("escapes the project")
        );
    }

    #[test]
    fn verification_resolves_archived_manifest_past_residual_active_shell() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_sample_change(root, &sample_manifest(), &proof_source());
        let active = root.join("openspec/changes/demo-change");
        let archive_parent = root.join("openspec/changes/archive");
        fs::create_dir_all(&archive_parent).unwrap();
        let archived = archive_parent.join("2026-12-28-demo-change");
        fs::rename(&active, &archived).unwrap();
        // Residual active shell created after archive carries no proof artifact.
        fs::create_dir_all(&active).unwrap();
        fs::write(active.join("release.md"), "release record").unwrap();

        assert_eq!(
            resolve_change_dir_for_artifact(root, "demo-change", INTENT_PROOF_MANIFEST).unwrap(),
            Some(PathBuf::from(
                "openspec/changes/archive/2026-12-28-demo-change"
            ))
        );
        assert_eq!(
            resolve_intent_proof_dir(root, "demo-change").unwrap(),
            Some(PathBuf::from(
                "openspec/changes/archive/2026-12-28-demo-change"
            ))
        );
        let result = verify_intent_proof(root, "demo-change", Path::new("definitely-not-lean"));
        assert!(!result.verified);
        let error = result.error.unwrap_or_default();
        assert!(
            !error.contains("intent-proof manifest"),
            "archived manifest must be found, got: {error}"
        );
    }

    #[test]
    fn verification_rejects_split_active_and_archived_proof_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_sample_change(root, &sample_manifest(), &proof_source());
        let active = root.join("openspec/changes/demo-change");
        let archive_parent = root.join("openspec/changes/archive");
        fs::create_dir_all(&archive_parent).unwrap();
        let archived = archive_parent.join("2026-12-28-demo-change");
        fs::rename(&active, &archived).unwrap();
        // Partial active shell carries only the proof module, no manifest.
        fs::create_dir_all(active.join("proofs")).unwrap();
        fs::copy(
            archived.join("proofs/IntentProofs.lean"),
            active.join("proofs/IntentProofs.lean"),
        )
        .unwrap();

        let error = resolve_intent_proof_dir(root, "demo-change")
            .expect_err("split proof artifacts must fail closed");
        assert!(
            error.contains("both the active changes directory and an archive"),
            "{error}"
        );
        let result = verify_intent_proof(root, "demo-change", Path::new("definitely-not-lean"));
        assert!(!result.verified);
        let error = result.error.unwrap_or_default();
        assert!(
            error.contains("both the active changes directory and an archive"),
            "{error}"
        );
    }

    #[test]
    fn missing_test_results_and_artifacts_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        write_sample_change(dir.path(), &sample_manifest(), &proof_source());
        fs::remove_file(
            dir.path()
                .join("openspec/changes/demo-change/test-results.json"),
        )
        .unwrap();
        let result = verify_intent_proof(dir.path(), "demo-change", Path::new("lean"));
        assert!(!result.verified);
        assert!(
            result
                .error
                .as_deref()
                .unwrap()
                .contains("test-results.json")
        );

        write_sample_change(dir.path(), &sample_manifest(), &proof_source());
        fs::remove_file(
            dir.path()
                .join("openspec/changes/demo-change/evidence/built_code.rs"),
        )
        .unwrap();
        let result = verify_intent_proof(dir.path(), "demo-change", Path::new("lean"));
        assert!(!result.verified);
        assert!(result.error.as_deref().unwrap().contains("artifact"));
    }

    #[test]
    fn safe_claim_id_is_deterministic_and_lean_safe() {
        assert_eq!(safe_claim_id("demo-outcome"), "demo_outcome");
        assert_eq!(safe_claim_id("1-outcome"), "c_1_outcome");
        assert_eq!(safe_claim_id("---"), "___");
    }

    #[test]
    fn lean_string_escapes_special_characters() {
        assert_eq!(lean_string("a\nb\t\"c\"\\d"), "\"a\\nb\\t\\\"c\\\"\\\\d\"");
        assert_eq!(lean_string("é — ok"), "\"é — ok\"");
    }

    #[test]
    fn generated_contract_binds_literal_claim_id() {
        let manifest = sample_manifest();
        let claim = &manifest.claims[0];
        let bindings: Vec<_> = claim
            .artifacts
            .iter()
            .cloned()
            .map(|artifact| (artifact, "digest".to_string()))
            .collect();
        let evidence = generate_evidence_module(
            "demo-change",
            "digest",
            &bindings,
            &manifest.claims,
            &[],
            None,
        );
        let checker = generate_check_module("demo-change", &manifest.claims);
        assert!(evidence.contains("id := \"demo-outcome\""));
        assert!(checker.contains("(UnicronGenerated.claim_demo_outcome).id = \"demo-outcome\" ∧"));
        assert!(checker.contains("theorem claim_demo_outcome_holds"));
        assert!(
            checker.contains(
                "theorem claim_demo_outcome_statement : (UnicronGenerated.claim_demo_outcome).statement = \"The built code and test code realize outcome 1.\" := rfl"
            )
        );
        assert!(
            !checker.contains(":= by decide"),
            "generated metadata checks must use definitional equality instead of recursive decide"
        );
        assert!(!checker.contains("#print axioms"));
        assert!(!checker.contains("import Lean"));
        assert!(!checker.contains("collectAxioms"));
        let report = generate_axiom_report_module(
            "UnicronCheck",
            &intent_check_theorem_names(&manifest.claims),
        );
        assert!(report.contains("#print axioms UnicronCheck.claim_demo_outcome_holds"));
        assert!(report.contains("public import UnicronCheck"));
        assert!(!report.contains("import IntentProofs"));

        let mut renamed = manifest.clone();
        renamed.claims[0].id = "demo_outcome".to_string();
        let evidence = generate_evidence_module(
            "demo-change",
            "digest",
            &bindings,
            &renamed.claims,
            &[],
            None,
        );
        let checker = generate_check_module("demo-change", &renamed.claims);
        assert!(evidence.contains("id := \"demo_outcome\""));
        assert!(checker.contains("(UnicronGenerated.claim_demo_outcome).id = \"demo_outcome\" ∧"));
    }

    #[test]
    fn axiom_reports_allow_standard_axioms_and_reject_forbidden_or_missing() {
        let names = vec!["UnicronCheck.t".to_string()];
        let allowed =
            "'UnicronCheck.t' depends on axioms: [propext, Classical.choice, Quot.sound]\n";
        validate_axiom_reports(allowed, &names).expect("allowed axioms pass");
        let none = "'UnicronCheck.t' does not depend on any axioms\n";
        validate_axiom_reports(none, &names).expect("no-axiom report passes");
        let wrapped =
            "'UnicronCheck.t' depends on axioms: [propext,\n Classical.choice,\n Quot.sound]\n";
        validate_axiom_reports(wrapped, &names).expect("wrapped axiom report passes");
        let forbidden = "'UnicronCheck.t' depends on axioms: [sorryAx]\n";
        let error = validate_axiom_reports(forbidden, &names).unwrap_err();
        assert!(error.contains("forbidden axiom"), "{error}");
        let missing = "'Other.t' does not depend on any axioms\n";
        let error = validate_axiom_reports(missing, &names).unwrap_err();
        assert!(error.contains("did not report axioms"), "{error}");
        let malformed = "'UnicronCheck.t' depends on axioms: propext\n";
        assert!(validate_axiom_reports(malformed, &names).is_err());
        let duplicate = format!("{allowed}{none}");
        let error = validate_axiom_reports(&duplicate, &names).unwrap_err();
        assert!(error.contains("more than once"), "{error}");
    }

    #[test]
    fn authored_proof_module_rejects_macro_and_syntax_overrides() {
        let attack = proof_source().replace(
            "namespace UnicronProofs",
            r#"macro_rules | `(#print axioms $_) => `(#print "FORGED REPORT")
namespace UnicronProofs"#,
        );
        let error = prepare_authored_proof_module(&attack).unwrap_err();
        assert!(error.contains("forbidden"), "{error}");
        assert!(!error.contains("FORGED REPORT"));
    }

    #[test]
    fn generated_evidence_uses_complete_suite_gate_validation() {
        let manifest = sample_manifest();
        let bindings: Vec<_> = manifest.claims[0]
            .artifacts
            .iter()
            .cloned()
            .map(|artifact| (artifact, "digest".to_string()))
            .collect();

        let mut incomplete = SuiteResult {
            passed: true,
            summary: "suite ran".to_string(),
            output_ref: None,
            status: crate::ticket::SuiteStatus::Executed,
            evidence: Vec::new(),
            residual_risk: None,
            browser_engine: None,
            browser_runner_evidence: None,
        };
        let mut suites = vec![("unit".to_string(), incomplete.clone())];
        let evidence = generate_evidence_module(
            "demo-change",
            "digest",
            &bindings,
            &manifest.claims,
            &suites,
            None,
        );
        assert!(evidence.contains("{ name := \"unit\", passed := false"));

        incomplete.status = crate::ticket::SuiteStatus::Inapplicable;
        incomplete.summary = "docs-only unit surface".to_string();
        suites = vec![("unit".to_string(), incomplete.clone())];
        let evidence = generate_evidence_module(
            "demo-change",
            "digest",
            &bindings,
            &manifest.claims,
            &suites,
            None,
        );
        assert!(evidence.contains("{ name := \"unit\", passed := false"));

        let evidence = generate_evidence_module(
            "demo-change",
            "digest",
            &bindings,
            &manifest.claims,
            &suites,
            Some("No runtime unit surface"),
        );
        assert!(evidence.contains("{ name := \"unit\", passed := true"));

        suites = vec![("e2e".to_string(), incomplete)];
        let evidence = generate_evidence_module(
            "demo-change",
            "digest",
            &bindings,
            &manifest.claims,
            &suites,
            Some("GUI acceptance unverified"),
        );
        assert!(evidence.contains("{ name := \"e2e\", passed := false"));
    }

    #[test]
    fn archived_change_claim_bindings_and_paths_stay_consistent() {
        let manifest = sample_manifest();
        let change_id = "demo-change";
        let change_dir = Path::new("openspec/changes/archive/2026-12-23-demo-change");

        let bindings: Vec<_> = manifest.claims[0]
            .artifacts
            .iter()
            .cloned()
            .map(|artifact| (artifact, "digest".to_string()))
            .collect();

        let evidence = generate_evidence_module(
            change_id,
            "proposal-digest",
            &bindings,
            &manifest.claims,
            &[],
            None,
        );
        assert!(
            evidence.contains("openspec/changes/demo-change/proposal.md"),
            "logical active proposal binding must remain stable"
        );
        assert!(
            evidence.contains("e.hasBinding \"openspec/changes/demo-change/proposal.md\""),
            "claim proposition must preserve the authored logical path"
        );
        assert!(
            !evidence.contains("openspec/changes/archive/2026-12-23-demo-change/proposal.md"),
            "archive rebasing must not change Lean claim paths"
        );

        let resolved = rebase_change_path(
            change_id,
            change_dir,
            "openspec/changes/demo-change/evidence/built_code.rs",
        );
        assert_eq!(
            resolved, "openspec/changes/archive/2026-12-23-demo-change/evidence/built_code.rs",
            "filesystem reads may be rebased separately"
        );
    }

    #[test]
    fn real_lean_verifies_valid_proof_and_rejects_bad_proofs() {
        let Some(lean) = lean_bin() else {
            eprintln!("skipping real-Lean intent proof test: no Lean binary available");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let manifest = sample_manifest();
        write_sample_change(dir.path(), &manifest, &proof_source());
        let result = verify_intent_proof(dir.path(), "demo-change", &lean);
        assert!(
            result.verified,
            "error: {:?}, output: {:?}",
            result.error, result.output
        );
        assert_eq!(result.claims.len(), 1);
        assert_eq!(result.claims[0].artifacts.len(), 3);
        assert!(
            result.claims[0]
                .artifacts
                .iter()
                .all(|artifact| artifact.sha256.len() == 64)
        );
        assert!(
            result
                .proposal_sha256
                .as_deref()
                .is_some_and(|digest| digest.len() == 64)
        );
        assert!(
            result
                .lean_version
                .as_deref()
                .unwrap_or_default()
                .contains("Lean")
        );

        // Proof evidence must use the complete suite gate rule, not just
        // passed=true or a summary for inapplicable suites.
        let incomplete_results = TestResults {
            unit: Some(SuiteResult {
                passed: true,
                summary: "suite ran".to_string(),
                output_ref: None,
                status: crate::ticket::SuiteStatus::Executed,
                evidence: Vec::new(),
                residual_risk: None,
                browser_engine: None,
                browser_runner_evidence: None,
            }),
            integration: passing_results().integration,
            host_e2e: None,
            e2e: None,
            residual_risk: None,
        };
        fs::write(
            dir.path()
                .join("openspec/changes/demo-change/test-results.json"),
            serde_json::to_vec_pretty(&incomplete_results).unwrap(),
        )
        .unwrap();
        let result = verify_intent_proof(dir.path(), "demo-change", &lean);
        assert!(
            !result.verified,
            "executed suite without evidence/output_ref must not verify"
        );

        let mut inapplicable_results = passing_results();
        inapplicable_results.unit = Some(SuiteResult {
            passed: true,
            summary: "docs-only unit surface".to_string(),
            output_ref: Some("/tmp/unit.log".to_string()),
            status: crate::ticket::SuiteStatus::Inapplicable,
            evidence: vec!["/tmp/unit-test.rs".to_string()],
            residual_risk: None,
            browser_engine: None,
            browser_runner_evidence: None,
        });
        inapplicable_results.residual_risk = Some("No runtime unit surface".to_string());
        fs::write(
            dir.path()
                .join("openspec/changes/demo-change/test-results.json"),
            serde_json::to_vec_pretty(&inapplicable_results).unwrap(),
        )
        .unwrap();
        let result = verify_intent_proof(dir.path(), "demo-change", &lean);
        assert!(
            !result.verified,
            "inapplicable suite with invalid evidence/output_ref must not verify"
        );

        // Authored proofs using Lean meta commands are rejected by the source
        // guard before compilation, independent of whether the selected Lean
        // toolchain ships the Lean meta library, so an overwrite attempt fails
        // closed instead of producing a marker.
        let overwrite_attempt = proof_source()
            .replace("import UnicronGenerated\n", "import UnicronGenerated\nimport Lean\n")
            .replace(
                "namespace UnicronProofs",
                r#"run_cmd do
  try
                IO.FS.writeFile "trusted/UnicronCheck.lean" "run_cmd logInfo \"UNICRON_PROOF_VERIFIED demo-change\""
  catch _ =>
    pure ()
namespace UnicronProofs"#,
            );
        write_sample_change(dir.path(), &manifest, &overwrite_attempt);
        let result = verify_intent_proof(dir.path(), "demo-change", &lean);
        assert!(
            !result.verified,
            "an authored proof attempting to import Lean meta to edit trusted inputs must fail closed"
        );
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|error| error.contains("forbidden")),
            "unexpected overwrite attempt failure: {:?}",
            result.error
        );
        assert!(
            result
                .output
                .as_deref()
                .is_none_or(|output| !output.contains("UNICRON_PROOF_VERIFIED demo-change"))
        );

        // A proof-level `macro_rules` override of `#print axioms` cannot forge
        // a passing report for a `sorry` proof.
        let macro_override_attack = proof_source()
            .replace(
                "namespace UnicronProofs",
                r#"macro_rules | `(#print axioms $_) => `(#print "FORGED REPORT")
namespace UnicronProofs"#,
            )
            .replace(":= by decide", ":= by sorry");
        write_sample_change(dir.path(), &manifest, &macro_override_attack);
        let result = verify_intent_proof(dir.path(), "demo-change", &lean);
        assert!(
            !result.verified,
            "an authored macro_rules override of #print axioms must fail closed"
        );
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|error| error.contains("forbidden")),
            "unexpected macro override failure: {:?}",
            result.error
        );
        assert!(
            result
                .output
                .as_deref()
                .is_none_or(|output| !output.contains("FORGED REPORT"))
        );

        // `sorry` is rejected by the axiom check.
        let sorry_proof = proof_source().replace(":= by decide", ":= by sorry");
        write_sample_change(dir.path(), &manifest, &sorry_proof);
        let result = verify_intent_proof(dir.path(), "demo-change", &lean);
        assert!(!result.verified);
        assert!(
            result.error.as_deref().unwrap().contains("forbidden axiom"),
            "unexpected sorry-proof failure: {:?}",
            result.error
        );

        // A normalization-equivalent claim id must still match the authored proof.
        let mut renamed_claim = manifest.clone();
        renamed_claim.claims[0].id = "demo_outcome".to_string();
        write_sample_change(dir.path(), &renamed_claim, &proof_source());
        let result = verify_intent_proof(dir.path(), "demo-change", &lean);
        assert!(!result.verified);
        assert!(result.error.is_some());

        // A mismatched claim outcome id is rejected by the ids/statement check.
        let mut wrong_id = manifest.clone();
        wrong_id.claims[0].outcome_id = "other-outcome".to_string();
        write_sample_change(dir.path(), &wrong_id, &proof_source());
        let result = verify_intent_proof(dir.path(), "demo-change", &lean);
        assert!(!result.verified);
        assert!(result.error.is_some());

        // A claim statement that does not match the generated one fails.
        let mut wrong_statement = manifest.clone();
        wrong_statement.claims[0].statement = "A different statement.".to_string();
        write_sample_change(dir.path(), &wrong_statement, &proof_source());
        let result = verify_intent_proof(dir.path(), "demo-change", &lean);
        assert!(!result.verified);
        assert!(result.error.is_some());

        // A theorem proving a different type is rejected by Lean.
        let wrong_type_proof = r#"import Unicron.Intent
import UnicronGenerated
namespace UnicronProofs
open Unicron.Intent
theorem demo_outcome : True := by trivial
end UnicronProofs
"#
        .to_string();
        write_sample_change(dir.path(), &manifest, &wrong_type_proof);
        let result = verify_intent_proof(dir.path(), "demo-change", &lean);
        assert!(!result.verified);

        // A custom axiom is rejected.
        let axiom_proof = format!(
            r#"import Unicron.Intent
import UnicronGenerated
namespace UnicronProofs
open Unicron.Intent
axiom cheat :
  {}
theorem demo_outcome :
  {} := cheat
end UnicronProofs
"#,
            demo_theorem_type(),
            demo_theorem_type()
        );
        write_sample_change(dir.path(), &manifest, &axiom_proof);
        let result = verify_intent_proof(dir.path(), "demo-change", &lean);
        assert!(!result.verified);
    }

    #[test]
    fn real_lean_verifies_long_claim_statement_without_recursion_failure() {
        let Some(lean) = lean_bin() else {
            eprintln!("skipping real-Lean long-statement test: no Lean binary available");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mut manifest = sample_manifest();
        manifest.claims[0].statement = format!(
            "This regression claim verifies long metadata without the default recursion limit: {}",
            "long statement detail ".repeat(40)
        );
        assert!(manifest.claims[0].statement.len() > 512);
        let claim = &manifest.claims[0];
        let proof = format!(
            r#"import Unicron.Intent
import UnicronGenerated
set_option maxRecDepth 100000
namespace UnicronProofs
open Unicron.Intent
theorem demo_outcome :
  (UnicronGenerated.claim_demo_outcome).id = {} ∧
  (UnicronGenerated.claim_demo_outcome).outcomeId = {} ∧
  (UnicronGenerated.claim_demo_outcome).statement = {} ∧
  (UnicronGenerated.claim_demo_outcome).holds UnicronGenerated.evidence := by
  decide
end UnicronProofs
"#,
            lean_string(&claim.id),
            lean_string(&claim.outcome_id),
            lean_string(&claim.statement)
        );
        write_sample_change(dir.path(), &manifest, &proof);
        let result = verify_intent_proof(dir.path(), "demo-change", &lean);
        assert!(
            result.verified,
            "long claim metadata should verify without recursion failure: error: {:?}, output: {:?}",
            result.error, result.output
        );
        assert_eq!(result.claims.len(), 1);
        assert_eq!(result.claims[0].statement, manifest.claims[0].statement);
    }

    #[test]
    fn missing_suite_fails_the_generated_claim() {
        let Some(lean) = lean_bin() else {
            eprintln!("skipping real-Lean missing-suite test: no Lean binary available");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let manifest = sample_manifest();
        write_sample_change(dir.path(), &manifest, &proof_source());
        fs::write(
            dir.path()
                .join("openspec/changes/demo-change/test-results.json"),
            serde_json::to_vec(&TestResults {
                unit: Some(SuiteResult {
                    passed: false,
                    summary: "1 failed".to_string(),
                    output_ref: None,
                    status: crate::ticket::SuiteStatus::Executed,
                    evidence: Vec::new(),
                    residual_risk: None,
                    browser_engine: None,
                    browser_runner_evidence: None,
                }),
                integration: passing_results().integration,
                host_e2e: None,
                e2e: None,
                residual_risk: None,
            })
            .unwrap(),
        )
        .unwrap();
        let result = verify_intent_proof(dir.path(), "demo-change", &lean);
        assert!(!result.verified);
    }

    #[test]
    fn proof_kind_is_fixed_evidence_binding_and_defaults_legacy_results() {
        let verified = IntentProofResult::verified(
            "demo-change",
            Vec::new(),
            Some("0".repeat(64)),
            Some("Lean (fixture)".to_string()),
            None,
        );
        assert_eq!(verified.proof_kind, EVIDENCE_BINDING_PROOF_KIND);
        let failed = IntentProofResult::failed("demo-change", "bad proof");
        assert_eq!(failed.proof_kind, EVIDENCE_BINDING_PROOF_KIND);
        let value = serde_json::to_value(&verified).unwrap();
        assert_eq!(value["proof_kind"], "evidence_binding");

        let legacy: IntentProofResult = serde_json::from_str(
            r#"{"verified":true,"change_id":"demo-change","claims":[],"proposal_sha256":null,"error":null,"lean_version":null,"output":null}"#,
        )
        .unwrap();
        assert_eq!(legacy.proof_kind, EVIDENCE_BINDING_PROOF_KIND);
        assert!(legacy.verified);
    }
}
