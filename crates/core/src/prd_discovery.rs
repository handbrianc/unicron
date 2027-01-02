//! PRD discovery: deterministic document extraction, atomic idea drafting,
//! and Lean 4 coverage proof verification.
//!
//! The discovery pipeline accepts the provided PRD documents, extracts stable
//! requirement intent atoms from the actual bytes, drafts atomic idea
//! candidates under the bestpractices requirements-to-epics/story-mapping
//! guidance, and proves in Lean that the ideas completely meet the document
//! intents. A verified proof is the quality gate that promotes candidates to
//! `idea` tickets.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use base64::Engine as _;
use flate2::read::DeflateDecoder;
use quick_xml::Reader;
use quick_xml::XmlVersion;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::intent_proof::{
    LEAN_CHECK_TIMEOUT, generate_axiom_report_module, isolated_runtime_available, lean_string,
    make_world_readable, prepare_untrusted_proof_directory, run_lean_command, set_directory_mode,
    truncate_output, validate_axiom_reports, wrap_trusted_library_module,
};

/// Project-relative root holding discovery directories.
pub const PRD_DISCOVERY_ROOT: &str = "openspec/prd-discovery";
/// Manifest filename inside one discovery directory.
pub const PRD_DISCOVERY_MANIFEST: &str = "manifest.json";
/// Generated proof module filename inside the discovery directory.
pub const PRD_DISCOVERY_PROOF_FILE: &str = "proofs/PrdDiscoveryProofs.lean";
/// Canonical bestpractices guideline documents for discovery.
pub const GUIDELINE_DOCUMENTS: [&str; 2] = ["vol-16-requirements-to-epics", "vol-17-story-mapping"];

/// Upload-set bounds (fail closed before any manifest/ticket is committed).
pub const MAX_PRD_FILES: usize = 20;
pub const MAX_PRD_FILE_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_PRD_TOTAL_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_PRD_DOCUMENT_INTENTS: usize = 2000;
pub const MAX_PRD_IDEA_CANDIDATES: usize = 512;
/// Maximum number of idea candidates a single promotion request may select.
pub const MAX_PRD_PROMOTE_IDEAS: usize = 32;
const MAX_EXTRACTED_PART_BYTES: usize = 64 * 1024 * 1024;
const MAX_EXTRACTED_TOTAL_BYTES: usize = MAX_EXTRACTED_PART_BYTES;
const MAX_EXTRACTED_PARTS: usize = 1024;

/// The embedded Lean library shared with the dedicated verifier.
const PRD_LEAN_LIBRARY_SOURCE: &str = include_str!("../lean/Unicron/PrdDiscovery.lean");

static PRD_VERIFICATION_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static DISCOVERY_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The supported PRD source formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceFormat {
    Markdown,
    Pdf,
    Word,
    Powerpoint,
    Excel,
    Drawio,
    Web,
    Xml,
}

impl SourceFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            SourceFormat::Markdown => "markdown",
            SourceFormat::Pdf => "pdf",
            SourceFormat::Word => "word",
            SourceFormat::Powerpoint => "powerpoint",
            SourceFormat::Excel => "excel",
            SourceFormat::Drawio => "drawio",
            SourceFormat::Web => "web",
            SourceFormat::Xml => "xml",
        }
    }

    pub fn lean_constructor(self) -> &'static str {
        match self {
            SourceFormat::Markdown => ".markdown",
            SourceFormat::Pdf => ".pdf",
            SourceFormat::Word => ".word",
            SourceFormat::Powerpoint => ".powerpoint",
            SourceFormat::Excel => ".excel",
            SourceFormat::Drawio => ".drawio",
            SourceFormat::Web => ".web",
            SourceFormat::Xml => ".xml",
        }
    }

    /// Detect the format from a filename extension.
    pub fn from_filename(filename: &str) -> Option<Self> {
        let extension = Path::new(filename)
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)?;
        match extension.as_str() {
            "md" | "markdown" => Some(SourceFormat::Markdown),
            "pdf" => Some(SourceFormat::Pdf),
            "docx" => Some(SourceFormat::Word),
            "pptx" => Some(SourceFormat::Powerpoint),
            "xlsx" => Some(SourceFormat::Excel),
            "drawio" => Some(SourceFormat::Drawio),
            "html" | "htm" | "xhtml" => Some(SourceFormat::Web),
            "xml" => Some(SourceFormat::Xml),
            _ => None,
        }
    }
}

/// Named PRD discovery failures (fail closed with an actionable reason).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PrdError {
    #[error(
        "no PRD documents were uploaded; provide at least one of Markdown, PDF, Word (.docx), PowerPoint (.pptx), Excel (.xlsx), draw.io (.drawio), web (.html/.htm/.xhtml), or XML (.xml)"
    )]
    NoFiles,
    #[error(
        "unsupported PRD document `{filename}` (extension `{extension}`); supported formats: Markdown (.md/.markdown), PDF (.pdf), Word (.docx), PowerPoint (.pptx), Excel (.xlsx), draw.io (.drawio), web (.html/.htm/.xhtml), and XML (.xml)"
    )]
    UnsupportedFormat { filename: String, extension: String },
    #[error("PRD upload has too many files: {count} exceeds the limit of {MAX_PRD_FILES}")]
    TooManyFiles { count: usize },
    #[error("PRD document `{filename}` is empty")]
    EmptyFile { filename: String },
    #[error(
        "PRD document `{filename}` is too large: {bytes} bytes exceeds the {MAX_PRD_FILE_BYTES}-byte per-file limit"
    )]
    FileTooLarge { filename: String, bytes: usize },
    #[error(
        "PRD upload is too large: {bytes} total bytes exceeds the {MAX_PRD_TOTAL_BYTES}-byte total limit"
    )]
    TotalTooLarge { bytes: usize },
    #[error(
        "PRD discovery extracted too many document intents: {count} exceeds the limit of {MAX_PRD_DOCUMENT_INTENTS}"
    )]
    TooManyIntents { count: usize },
    #[error(
        "PRD discovery drafted too many idea candidates: {count} exceeds the limit of {MAX_PRD_IDEA_CANDIDATES}"
    )]
    TooManyIdeas { count: usize },
    #[error(
        "PRD discovery extracted no tangible-outcome requirement intents from the uploaded documents; requirements must request a concrete deliverable such as code behavior, tests, documentation, assets, configuration, schemas/APIs/CLI/UI, or data/log/report artifacts"
    )]
    NoTangibleIntents,
    #[error("could not extract PRD document `{filename}`: {reason}")]
    Extraction { filename: String, reason: String },
    #[error("invalid PRD discovery id `{id}`")]
    InvalidDiscoveryId { id: String },
    #[error("PRD discovery `{discovery_id}` failed: {reason}")]
    InvalidManifest {
        discovery_id: String,
        reason: String,
    },
    #[error("PRD discovery storage failure: {0}")]
    Storage(String),
}

/// One uploaded PRD file before extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrdFile {
    pub filename: String,
    pub bytes: Vec<u8>,
}

/// One source document recorded in the discovery manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceDocument {
    pub id: String,
    pub filename: String,
    /// Discovery-dir-relative path of the stored raw bytes (e.g. `sources/01-prd.md`).
    pub stored_path: String,
    pub format: SourceFormat,
    pub sha256: String,
    pub byte_len: usize,
}

/// One atomic requirement intent extracted from a source document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentIntent {
    pub id: String,
    pub source_id: String,
    pub locator: String,
    pub statement: String,
}

/// One atomic idea candidate covering one or more equivalent document intents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeaCandidate {
    pub id: String,
    pub title: String,
    pub intent: String,
    pub covers: Vec<String>,
    #[serde(default)]
    pub acceptance: Vec<String>,
}

/// A discovered source file to persist by the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSourceFile {
    pub stored_path: String,
    pub bytes: Vec<u8>,
}

fn default_extraction_version() -> u32 {
    1
}

/// Current extraction version for new PRD uploads.
const CURRENT_EXTRACTION_VERSION: u32 = 2;

/// The discovery manifest persisted under
/// `openspec/prd-discovery/<discovery-id>/manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrdDiscoveryManifest {
    pub discovery_id: String,
    /// Extraction algorithm version used to produce `document_intents`.
    /// Legacy manifests without the field default to version 1.
    #[serde(default = "default_extraction_version")]
    pub extraction_version: u32,
    pub sources: Vec<SourceDocument>,
    #[serde(default)]
    pub guideline_documents: Vec<String>,
    pub document_intents: Vec<DocumentIntent>,
    pub ideas: Vec<IdeaCandidate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<PrdDiscoveryProofResult>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_tickets: Vec<CreatedDiscoveryTicket>,
    /// Idea candidate ids deleted from the active preview before promotion.
    /// Deletion is an overlay on the proof-bound partition: `document_intents`,
    /// `ideas`, and `proof` remain intact so the original coverage proof stays
    /// valid and re-verifiable against the stored sources.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_idea_ids: Vec<String>,
}

/// One idea ticket promoted after proof success.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedDiscoveryTicket {
    pub id: String,
    pub title: String,
    /// Legacy anchor idea id (the first idea of the promoted group).
    pub idea_id: String,
    /// All idea candidates carried by this ticket when promoted as a group.
    #[serde(default)]
    pub idea_ids: Vec<String>,
    /// Deterministic group id when promoted as a group.
    #[serde(default)]
    pub group_id: Option<String>,
}

impl CreatedDiscoveryTicket {
    /// Returns all promoted idea ids, falling back to the legacy `idea_id`
    /// anchor when older tickets carry no `idea_ids` list.
    pub fn promoted_idea_ids(&self) -> Vec<String> {
        if self.idea_ids.is_empty() {
            vec![self.idea_id.clone()]
        } else {
            self.idea_ids.clone()
        }
    }

    /// True when this ticket represents the given idea candidate.
    pub fn covers_idea(&self, idea_id: &str) -> bool {
        if self.idea_ids.is_empty() {
            self.idea_id == idea_id
        } else {
            self.idea_ids.iter().any(|id| id == idea_id)
        }
    }
}

/// Maximum number of atomic ideas merged into one deterministic group.
pub const MAX_IDEA_GROUP_SIZE: usize = 8;

/// A deterministic promotion group derived from atomic idea candidates.
/// Grouping never changes the atomic idea partition or Lean proof inputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeaGroup {
    pub id: String,
    pub title: String,
    pub idea_ids: Vec<String>,
    pub covers: Vec<String>,
    pub intents: Vec<String>,
    pub acceptance: Vec<String>,
    /// 1-based position of this group in evaluated work order.
    pub work_order: u32,
    pub work_stage: String,
    pub work_rationale: String,
}

/// The declaration that one source digest was bound into the verified proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrdSourceBinding {
    pub id: String,
    pub filename: String,
    pub format: SourceFormat,
    pub sha256: String,
}

/// The deterministic Lean (or structural test-harness) proof result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PrdDiscoveryProofResult {
    pub verified: bool,
    pub discovery_id: String,
    #[serde(default)]
    pub theorems: Vec<String>,
    #[serde(default)]
    pub sources: Vec<PrdSourceBinding>,
    #[serde(default)]
    pub document_intents: usize,
    #[serde(default)]
    pub ideas: usize,
    pub error: Option<String>,
    pub lean_version: Option<String>,
    pub output: Option<String>,
}

impl PrdDiscoveryProofResult {
    pub fn failed(discovery_id: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            verified: false,
            discovery_id: discovery_id.into(),
            theorems: Vec::new(),
            sources: Vec::new(),
            document_intents: 0,
            ideas: 0,
            error: Some(error.into()),
            lean_version: None,
            output: None,
        }
    }

    pub fn verified(
        discovery_id: impl Into<String>,
        theorems: Vec<String>,
        sources: Vec<PrdSourceBinding>,
        document_intents: usize,
        ideas: usize,
        lean_version: Option<String>,
        output: Option<String>,
    ) -> Self {
        Self {
            verified: true,
            discovery_id: discovery_id.into(),
            theorems,
            sources,
            document_intents,
            ideas,
            error: None,
            lean_version,
            output,
        }
    }
}

/// One extracted block with its source locator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedBlock {
    pub locator: String,
    pub text: String,
    pub explicit_requirement: bool,
    pub heading: bool,
    /// True when extraction established that this block is a structured
    /// table row (a Markdown table body/header row with delimiter context or
    /// a spreadsheet row), rather than ordinary prose containing pipes.
    pub table_row: bool,
}

/// Deterministic extraction result for one document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedDocument {
    pub text: String,
    pub blocks: Vec<ExtractedBlock>,
}

/// A prepared discovery ready to be written to disk and proven.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedDiscovery {
    pub manifest: PrdDiscoveryManifest,
    pub source_files: Vec<StoredSourceFile>,
}

/// A new discovery id (`prd-<uuid>`); globally unique and filesystem-safe.
pub fn new_discovery_id() -> String {
    let counter = DISCOVERY_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("prd-{}-{counter}", Uuid::now_v7().simple())
}

/// Validates a discovery id used as a single directory name.
pub fn valid_discovery_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && !id.contains("..")
}

fn invalid_discovery_id(id: &str) -> PrdError {
    PrdError::InvalidDiscoveryId { id: id.to_string() }
}

/// The absolute project-local discovery directory.
pub fn discovery_dir(project_root: &Path, discovery_id: &str) -> Result<PathBuf, PrdError> {
    if !valid_discovery_id(discovery_id) {
        return Err(invalid_discovery_id(discovery_id));
    }
    Ok(project_root.join(PRD_DISCOVERY_ROOT).join(discovery_id))
}

/// Sanitises an uploaded filename into one safe stored basename (no path
/// separators or traversal), preserving its extension.
pub fn safe_stored_name(index: usize, filename: &str) -> String {
    let base = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(filename)
        .trim();
    let path = Path::new(base);
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .filter(|ext| !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric()));
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("document");
    let mut safe_stem = String::new();
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            safe_stem.push(ch);
        } else {
            safe_stem.push('_');
        }
    }
    while safe_stem.contains("..") {
        safe_stem = safe_stem.replace("..", "_");
    }
    let safe_stem = safe_stem.trim_matches('.').trim_matches('-');
    let safe_stem = if safe_stem.is_empty() {
        "document"
    } else {
        safe_stem
    };
    match extension {
        Some(extension) => format!("sources/{:02.}-{safe_stem}.{extension}", index + 1),
        None => format!("sources/{:02.}-{safe_stem}", index + 1),
    }
}

/// SHA-256 hex digest of raw bytes.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn source_id_for(index: usize) -> String {
    format!("src-{:02}", index + 1)
}

fn normalize_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn decode_entity(entity: &str) -> String {
    match entity {
        "amp" => "&".to_string(),
        "lt" => "<".to_string(),
        "gt" => ">".to_string(),
        "quot" => "\"".to_string(),
        "apos" => "'".to_string(),
        "nbsp" => " ".to_string(),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            u32::from_str_radix(&entity[2..], 16)
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string())
                .unwrap_or_else(|| format!("&{entity};"))
        }
        _ if entity.starts_with('#') => entity[1..]
            .parse::<u32>()
            .ok()
            .and_then(char::from_u32)
            .map(|c| c.to_string())
            .unwrap_or_else(|| format!("&{entity};")),
        _ => format!("&{entity};"),
    }
}

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '&' {
            let mut entity = String::new();
            while let Some(&next) = chars.peek() {
                chars.next();
                if next == ';' {
                    out.push_str(&decode_entity(&entity));
                    entity.clear();
                    break;
                }
                if entity.len() > 16 || next.is_whitespace() || next == '&' {
                    out.push('&');
                    out.push_str(&entity);
                    if next == '&' {
                        // Re-process this ampersand by pushing it and dropping it.
                        out.pop();
                        out.push('&');
                    } else {
                        out.push(next);
                    }
                    entity.clear();
                    break;
                }
                entity.push(next);
            }
            if !entity.is_empty() {
                out.push('&');
                out.push_str(&entity);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    decode_html_entities(&out)
}

fn starts_with_ascii_ignore_case(input: &str, prefix: &str) -> bool {
    let bytes = input.as_bytes();
    let prefix = prefix.as_bytes();
    bytes.len() >= prefix.len() && bytes[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn find_ascii_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    let haystack = haystack.as_bytes();
    let needle = needle.as_bytes();
    if needle.is_empty() {
        return Some(0);
    }
    if haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
}

/// Internal marker placed before HTML-generated heading text so heading
/// provenance survives normalization without treating ordinary paragraphs as
/// Markdown ATX headings.
const HTML_HEADING_SENTINEL: char = '\u{1}';

struct HtmlText {
    text: String,
    heading_lines: Vec<usize>,
}

fn push_html_boundary(out: &mut String) {
    if out.is_empty() {
        return;
    }
    while matches!(out.chars().last(), Some(' ' | '\t' | '\r')) {
        out.pop();
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    if !out.ends_with("\n\n") {
        out.push('\n');
    }
}

fn push_html_char(out: &mut String, ch: char) {
    if ch.is_whitespace() {
        if !out.ends_with(' ') && !out.ends_with('\n') {
            out.push(' ');
        }
    } else {
        out.push(ch);
    }
}

fn html_to_text(input: &str) -> HtmlText {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut skip_until: Option<&'static str> = None;
    let mut heading_level: Option<usize> = None;
    while i < bytes.len() {
        if let Some(tag) = skip_until {
            let needle = format!("</{tag}");
            if let Some(pos) = find_ascii_ignore_case(&input[i..], &needle)
                && let Some(end) = input[i + pos..].find('>')
            {
                i += pos + end + 1;
                skip_until = None;
                continue;
            }
            break;
        }
        if bytes[i] == b'<' {
            let rest = &input[i..];
            if rest.starts_with("<!--") {
                if let Some(end) = rest.find("-->") {
                    i += end + 3;
                } else {
                    break;
                }
                continue;
            }
            if starts_with_ascii_ignore_case(rest, "<script") {
                skip_until = Some("script");
                if let Some(end) = rest.find('>') {
                    i += end + 1;
                } else {
                    break;
                }
                continue;
            }
            if starts_with_ascii_ignore_case(rest, "<style") {
                skip_until = Some("style");
                if let Some(end) = rest.find('>') {
                    i += end + 1;
                } else {
                    break;
                }
                continue;
            }
            if starts_with_ascii_ignore_case(rest, "<noscript") {
                skip_until = Some("noscript");
                if let Some(end) = rest.find('>') {
                    i += end + 1;
                } else {
                    break;
                }
                continue;
            }
            if let Some(end) = rest.find('>') {
                let tag_content = &rest[1..end];
                let trimmed = tag_content.trim_start();
                let closing = trimmed.starts_with('/');
                let tag_name = trimmed
                    .trim_start_matches('/')
                    .split(|c: char| c.is_whitespace() || c == '/')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if tag_name == "li" {
                    push_html_boundary(&mut out);
                    if !closing {
                        out.push_str("- ");
                    }
                } else if matches!(tag_name.as_str(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
                    if closing {
                        heading_level = None;
                        push_html_boundary(&mut out);
                    } else {
                        let level = tag_name[1..].parse::<usize>().unwrap_or(1);
                        heading_level = Some(level);
                        push_html_boundary(&mut out);
                        out.push(HTML_HEADING_SENTINEL);
                        for _ in 0..level.max(1) {
                            out.push('#');
                        }
                        out.push(' ');
                    }
                } else if matches!(
                    tag_name.as_str(),
                    "br" | "p"
                        | "div"
                        | "tr"
                        | "section"
                        | "article"
                        | "header"
                        | "footer"
                        | "table"
                        | "ul"
                        | "ol"
                        | "blockquote"
                        | "pre"
                        | "td"
                        | "th"
                ) {
                    if heading_level.is_some() {
                        if tag_name == "br" && !out.ends_with(' ') {
                            out.push(' ');
                        }
                    } else if tag_name == "br" {
                        out.push('\n');
                    } else {
                        push_html_boundary(&mut out);
                    }
                }
                i += end + 1;
                continue;
            }
        }
        // Decode entities incrementally when encountering '&'.
        if bytes[i] == b'&'
            && let Some(end) = input[i..].find(';')
            && end <= 16
        {
            let entity = &input[i + 1..i + end];
            let decoded = decode_entity(entity);
            for ch in decoded.chars() {
                push_html_char(&mut out, ch);
            }
            i += end + 1;
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        push_html_char(&mut out, ch);
        i += ch.len_utf8();
    }
    let mut lines = Vec::new();
    let mut headings = Vec::new();
    for raw_line in out.lines() {
        let trimmed = raw_line.trim();
        let (is_heading, content) = match trimmed.strip_prefix(HTML_HEADING_SENTINEL) {
            Some(rest) => (true, rest.trim()),
            None => (false, trimmed),
        };
        lines.push(content.to_string());
        headings.push(is_heading);
    }
    let first = lines.iter().position(|line| !line.is_empty());
    let last = lines.iter().rposition(|line| !line.is_empty());
    match (first, last) {
        (Some(first), Some(last)) => {
            let heading_lines = (first..=last)
                .filter(|&index| headings[index])
                .map(|index| index - first + 1)
                .collect();
            HtmlText {
                text: lines[first..=last].join("\n"),
                heading_lines,
            }
        }
        _ => HtmlText {
            text: String::new(),
            heading_lines: Vec::new(),
        },
    }
}

fn fence_open(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    let marker = trimmed.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let len = trimmed.chars().take_while(|&ch| ch == marker).count();
    if len < 3 {
        return None;
    }
    let rest = &trimmed[len..];
    if marker == '`' && rest.contains('`') {
        return None;
    }
    Some((marker, len))
}

fn fence_closes(line: &str, marker: char, min_len: usize) -> bool {
    let trimmed = line.trim_start();
    let run = trimmed.chars().take_while(|&ch| ch == marker).count();
    run >= min_len && trimmed[run..].trim().is_empty()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FenceContainerToken {
    Blockquote,
    List { content_indent: usize },
}

#[derive(Debug, Clone)]
struct OpenFence {
    marker: char,
    len: usize,
    container: Vec<FenceContainerToken>,
}

const FENCE_TAB_WIDTH: usize = 4;

fn advance_columns(column: usize, ch: char) -> usize {
    if ch == '\t' {
        column + (FENCE_TAB_WIDTH - column % FENCE_TAB_WIDTH)
    } else {
        column + 1
    }
}

fn prefix_columns(prefix: &str) -> usize {
    prefix.chars().fold(0, advance_columns)
}

/// Consumes leading whitespace up to a column indentation without slicing
/// inside a UTF-8 character. A tab or wide whitespace character that crosses
/// the target column is consumed whole, then the remaining content is checked
/// by the caller.
fn strip_indent_columns(rest: &str, required: usize) -> Option<&str> {
    if required == 0 {
        return Some(rest);
    }
    let mut column = 0usize;
    for (offset, ch) in rest.char_indices() {
        if !ch.is_whitespace() {
            break;
        }
        column = advance_columns(column, ch);
        if column >= required {
            return Some(&rest[offset + ch.len_utf8()..]);
        }
    }
    None
}

impl OpenFence {
    fn open(raw_line: &str) -> Option<Self> {
        let (container, content) = split_fence_container_prefix(raw_line);
        let (marker, len) = fence_open(content)?;
        Some(Self {
            marker,
            len,
            container,
        })
    }

    /// Returns the line with only the opening container context stripped, or
    /// `None` when the line has left that container.
    fn closer_content<'a>(&self, raw_line: &'a str) -> Option<&'a str> {
        let mut rest = raw_line;
        for token in &self.container {
            match *token {
                FenceContainerToken::Blockquote => {
                    rest = rest.trim_start().strip_prefix('>')?;
                }
                FenceContainerToken::List { content_indent } => {
                    rest = strip_indent_columns(rest, content_indent)?;
                }
            }
        }
        Some(rest)
    }
}

fn split_fence_container_prefix(mut raw_line: &str) -> (Vec<FenceContainerToken>, &str) {
    let mut container = Vec::new();
    loop {
        let trimmed = raw_line.trim_start();
        if let Some(rest) = trimmed.strip_prefix('>') {
            container.push(FenceContainerToken::Blockquote);
            raw_line = rest;
            continue;
        }
        let (stripped, list_like) = strip_list_prefix(trimmed);
        if list_like {
            let leading_bytes = trimmed.as_ptr() as usize - raw_line.as_ptr() as usize;
            let marker_bytes = stripped.as_ptr() as usize - trimmed.as_ptr() as usize;
            let consumed_bytes = leading_bytes + marker_bytes;
            let content_indent = prefix_columns(&raw_line[..consumed_bytes]);
            container.push(FenceContainerToken::List { content_indent });
            raw_line = &raw_line[consumed_bytes..];
            continue;
        }
        return (container, trimmed);
    }
}

fn is_horizontal_rule(line: &str) -> bool {
    let compact: String = line
        .trim()
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    compact.len() >= 3 && compact.chars().all(|ch| matches!(ch, '-' | '*' | '_'))
}

fn is_setext_underline(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty()
        && (trimmed.chars().all(|ch| ch == '=') || trimmed.chars().all(|ch| ch == '-'))
}

fn is_atx_heading(line: &str) -> bool {
    let trimmed = line.trim_start();
    let hashes = trimmed.chars().take_while(|&ch| ch == '#').count();
    if hashes == 0 || hashes > 6 {
        return false;
    }
    let rest = &trimmed[hashes..];
    rest.is_empty() || rest.chars().next().is_some_and(char::is_whitespace)
}

fn is_table_separator_row(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return false;
    }
    let mut saw_cell = false;
    for cell in trimmed.split('|').map(str::trim) {
        if cell.is_empty() {
            continue;
        }
        saw_cell = true;
        let core = cell.trim_matches(':');
        if core.len() < 3 || !core.chars().all(|ch| ch == '-') {
            return false;
        }
    }
    saw_cell
}

/// Returns source-line indexes that belong to actual Markdown tables: a
/// header line containing an unescaped pipe followed by a delimiter row, plus
/// contiguous piped body rows. Multi-pipe prose lines outside such a table are
/// intentionally not marked.
fn markdown_table_line_indices(lines: &[&str]) -> HashSet<usize> {
    let mut indices = HashSet::new();
    let mut index = 0usize;
    while index + 1 < lines.len() {
        let header = lines[index].trim();
        if header.is_empty()
            || unescaped_pipe_positions(header).is_empty()
            || !is_table_separator_row(lines[index + 1].trim())
        {
            index += 1;
            continue;
        }
        indices.insert(index);
        indices.insert(index + 1);
        let mut row = index + 2;
        while row < lines.len() {
            let trimmed = lines[row].trim();
            if trimmed.is_empty() || unescaped_pipe_positions(trimmed).is_empty() {
                break;
            }
            indices.insert(row);
            row += 1;
        }
        index = row.max(index + 1);
    }
    indices
}

fn starts_new_block(line: &str) -> bool {
    let (_, list_like) = strip_list_prefix(line);
    list_like
        || line.contains('|')
        || is_atx_heading(line)
        || is_horizontal_rule(line)
        || is_setext_underline(line)
}

/// Builds logical blocks from line-oriented text. Blank lines delimit
/// paragraphs, wrapped continuation lines join the open paragraph or list item,
/// Markdown fences/table delimiter rows/horizontal rules/headings are skipped,
/// and table rows stay individual blocks. Rendered HTML passes its heading line
/// provenance separately instead of enabling Markdown heading/fence/setext
/// parsing for all text.
fn line_blocks(
    text: &str,
    locator_prefix: &str,
    markdown_syntax: bool,
    heading_lines: Option<&[usize]>,
) -> Vec<ExtractedBlock> {
    let mut blocks: Vec<ExtractedBlock> = Vec::new();
    let mut open: Option<usize> = None;
    let mut open_list_indent: Option<usize> = None;
    let mut fence: Option<OpenFence> = None;
    let text_lines: Vec<&str> = text.lines().collect();
    let table_lines = if markdown_syntax {
        markdown_table_line_indices(&text_lines)
    } else {
        HashSet::new()
    };
    for (line_index, raw_line) in text_lines.into_iter().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            open = None;
            open_list_indent = None;
            continue;
        }
        if markdown_syntax {
            let fence_state = fence
                .as_ref()
                .map(|active| match active.closer_content(raw_line) {
                    Some(closer_line) => {
                        (true, fence_closes(closer_line, active.marker, active.len))
                    }
                    None => (false, false),
                });
            match fence_state {
                Some((true, true)) => {
                    fence = None;
                    open = None;
                    open_list_indent = None;
                    continue;
                }
                Some((true, false)) => continue,
                Some((false, _)) => {
                    fence = None;
                    open = None;
                    open_list_indent = None;
                    // Fall through so the line that exited the container is
                    // processed normally (including opening a new fence).
                }
                None => {}
            }
            if fence.is_none()
                && let Some(open_fence) = OpenFence::open(raw_line)
            {
                fence = Some(open_fence);
                open = None;
                open_list_indent = None;
                continue;
            }
        }
        if markdown_syntax && is_table_separator_row(line) {
            open = None;
            open_list_indent = None;
            continue;
        }
        if markdown_syntax && is_setext_underline(line) {
            if let Some(index) = open
                && blocks.get(index).is_some_and(|block| {
                    !block.heading && !starts_new_block(&block.text) && !block.text.contains('|')
                })
            {
                blocks[index].heading = true;
                open = None;
                open_list_indent = None;
                continue;
            }
            if is_horizontal_rule(line) {
                open = None;
                open_list_indent = None;
                continue;
            }
        }
        if is_horizontal_rule(line) {
            open = None;
            open_list_indent = None;
            continue;
        }
        let html_heading =
            heading_lines.is_some_and(|lines| lines.binary_search(&(line_index + 1)).is_ok());
        let heading = html_heading || (markdown_syntax && is_atx_heading(line));
        if heading {
            blocks.push(ExtractedBlock {
                locator: format!("{locator_prefix}:L{}", line_index + 1),
                text: line.to_string(),
                explicit_requirement: false,
                heading: true,
                table_row: false,
            });
            open = None;
            open_list_indent = None;
            continue;
        }
        let raw_indent = raw_line.len() - raw_line.trim_start().len();
        let (_, list_like) = strip_list_prefix(line);
        let is_row = line.contains('|');
        let is_list_continuation = is_row
            && !list_like
            && open.is_some()
            && open_list_indent.is_some_and(|indent| raw_indent > indent);
        if list_like || (is_row && !is_list_continuation) {
            blocks.push(ExtractedBlock {
                locator: format!("{locator_prefix}:L{}", line_index + 1),
                text: line.to_string(),
                explicit_requirement: false,
                heading: false,
                table_row: table_lines.contains(&line_index),
            });
            open = if list_like {
                Some(blocks.len() - 1)
            } else {
                None
            };
            open_list_indent = if list_like { Some(raw_indent) } else { None };
            continue;
        }
        if let Some(index) = open
            && let Some(block) = blocks.get_mut(index)
        {
            block.text.push(' ');
            block.text.push_str(line);
            continue;
        }
        blocks.push(ExtractedBlock {
            locator: format!("{locator_prefix}:L{}", line_index + 1),
            text: line.to_string(),
            explicit_requirement: false,
            heading: false,
            table_row: false,
        });
        open = Some(blocks.len() - 1);
        open_list_indent = None;
    }
    blocks
}

fn parse_utf8(bytes: &[u8], filename: &str) -> Result<String, PrdError> {
    String::from_utf8(bytes.to_vec()).map_err(|error| PrdError::Extraction {
        filename: filename.to_string(),
        reason: format!("document is not valid UTF-8: {error}"),
    })
}

fn local_name(name: &str) -> String {
    name.rsplit(':').next().unwrap_or(name).to_ascii_lowercase()
}

#[derive(Default)]
struct ExtractionBudget {
    decoded_bytes: usize,
    parts: usize,
}

fn read_zip_entry_limited(
    filename: &str,
    archive: &mut zip::ZipArchive<Cursor<&[u8]>>,
    name: &str,
    budget: &mut ExtractionBudget,
) -> Result<Option<String>, PrdError> {
    let mut entry = match archive.by_name(name) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => {
            return Err(PrdError::Extraction {
                filename: filename.to_string(),
                reason: format!("could not open archive part `{name}`: {error}"),
            });
        }
    };
    if budget.parts >= MAX_EXTRACTED_PARTS {
        return Err(PrdError::Extraction {
            filename: filename.to_string(),
            reason: format!("archive carries more than {MAX_EXTRACTED_PARTS} extractable parts"),
        });
    }
    budget.parts += 1;
    let remaining_total = MAX_EXTRACTED_TOTAL_BYTES.saturating_sub(budget.decoded_bytes);
    let limit = MAX_EXTRACTED_PART_BYTES.min(remaining_total);
    let mut bytes = Vec::new();
    let mut take = Read::take(&mut entry, (limit as u64).saturating_add(1));
    take.read_to_end(&mut bytes)
        .map_err(|error| PrdError::Extraction {
            filename: filename.to_string(),
            reason: format!("could not read archive part `{name}`: {error}"),
        })?;
    if bytes.len() > MAX_EXTRACTED_PART_BYTES {
        return Err(PrdError::Extraction {
            filename: filename.to_string(),
            reason: format!(
                "archive part `{name}` exceeds the {MAX_EXTRACTED_PART_BYTES}-byte extraction limit"
            ),
        });
    }
    if budget.decoded_bytes.saturating_add(bytes.len()) > MAX_EXTRACTED_TOTAL_BYTES {
        return Err(PrdError::Extraction {
            filename: filename.to_string(),
            reason: format!(
                "archive decoded parts exceed the {MAX_EXTRACTED_TOTAL_BYTES}-byte extraction budget"
            ),
        });
    }
    budget.decoded_bytes += bytes.len();
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|error| PrdError::Extraction {
            filename: filename.to_string(),
            reason: format!("archive part `{name}` is not valid UTF-8: {error}"),
        })
}

fn zip_entry_names(archive: &mut zip::ZipArchive<Cursor<&[u8]>>, prefix: &str) -> Vec<String> {
    let mut names: Vec<String> = archive
        .file_names()
        .filter(|name| name.starts_with(prefix) && name.ends_with(".xml"))
        .map(str::to_string)
        .collect();
    names.sort();
    names
}

fn parse_docx_part(
    filename: &str,
    part: &str,
    xml: &str,
    blocks: &mut Vec<ExtractedBlock>,
    all_text: &mut String,
) -> Result<(), PrdError> {
    let mut reader = Reader::from_str(xml);
    let mut in_paragraph = false;
    let mut paragraph_index = 0usize;
    let mut current = String::new();
    let mut in_text = false;
    let mut paragraph_heading = false;
    let is_heading_style = |value: &str| {
        let lower = value.trim().to_ascii_lowercase();
        lower.starts_with("heading") || matches!(lower.as_str(), "title" | "subtitle")
    };
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => {
                let local = local_name(event.name().as_ref());
                if local == "p" {
                    in_paragraph = true;
                    paragraph_index += 1;
                    current.clear();
                    paragraph_heading = false;
                } else if local == "pstyle" && in_paragraph {
                    for attr in event.attributes().flatten() {
                        if local_name(attr.key.as_ref()) == "val"
                            && let Ok(value) = attr.normalized_value(XmlVersion::Implicit1_0)
                            && is_heading_style(&value)
                        {
                            paragraph_heading = true;
                        }
                    }
                } else if local == "t" && in_paragraph {
                    in_text = true;
                } else if local == "tab" && in_paragraph {
                    current.push('\t');
                } else if local == "br" && in_paragraph {
                    current.push('\n');
                }
            }
            Ok(Event::Empty(event)) => {
                let local = local_name(event.name().as_ref());
                if local == "pstyle" && in_paragraph {
                    for attr in event.attributes().flatten() {
                        if local_name(attr.key.as_ref()) == "val"
                            && let Ok(value) = attr.normalized_value(XmlVersion::Implicit1_0)
                            && is_heading_style(&value)
                        {
                            paragraph_heading = true;
                        }
                    }
                } else if local == "tab" && in_paragraph {
                    current.push('\t');
                } else if local == "br" && in_paragraph {
                    current.push('\n');
                }
            }
            Ok(Event::Text(event)) if in_text => {
                let text = event.xml10_content().into_owned();
                current.push_str(&text);
            }
            Ok(Event::End(event)) => {
                let local = local_name(event.name().as_ref());
                if local == "t" {
                    in_text = false;
                } else if local == "p" {
                    in_paragraph = false;
                    let text = normalize_ws(&current);
                    if !text.is_empty() {
                        all_text.push_str(&text);
                        all_text.push('\n');
                        blocks.push(ExtractedBlock {
                            locator: format!("{part}#p{paragraph_index}"),
                            text,
                            explicit_requirement: false,
                            heading: paragraph_heading,
                            table_row: false,
                        });
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(error) => {
                return Err(PrdError::Extraction {
                    filename: filename.to_string(),
                    reason: format!("malformed Word XML `{part}`: {error}"),
                });
            }
            _ => {}
        }
    }
    Ok(())
}

fn extract_docx(filename: &str, bytes: &[u8]) -> Result<ExtractedDocument, PrdError> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|error| PrdError::Extraction {
            filename: filename.to_string(),
            reason: format!("invalid Word archive: {error}"),
        })?;
    let header_footer_names: Vec<String> = zip_entry_names(&mut archive, "word/header")
        .into_iter()
        .chain(zip_entry_names(&mut archive, "word/footer"))
        .collect();
    let mut budget = ExtractionBudget::default();
    let document_xml =
        read_zip_entry_limited(filename, &mut archive, "word/document.xml", &mut budget)?
            .ok_or_else(|| PrdError::Extraction {
                filename: filename.to_string(),
                reason: "Word archive carries no word/document.xml".to_string(),
            })?;
    let mut blocks = Vec::new();
    let mut all_text = String::new();
    parse_docx_part(
        filename,
        "word/document.xml",
        &document_xml,
        &mut blocks,
        &mut all_text,
    )?;
    drop(document_xml);
    for name in header_footer_names {
        if let Some(xml) = read_zip_entry_limited(filename, &mut archive, &name, &mut budget)? {
            parse_docx_part(filename, &name, &xml, &mut blocks, &mut all_text)?;
        }
    }
    Ok(ExtractedDocument {
        text: all_text.trim().to_string(),
        blocks,
    })
}

fn numbered_entries(names: &[String]) -> Vec<String> {
    let mut entries: Vec<(usize, String)> = names
        .iter()
        .cloned()
        .map(|name| {
            let number = name
                .chars()
                .filter(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<usize>()
                .unwrap_or(0);
            (number, name)
        })
        .collect();
    entries.sort_by_key(|(number, _)| *number);
    entries.into_iter().map(|(_, name)| name).collect()
}

fn extract_pptx(filename: &str, bytes: &[u8]) -> Result<ExtractedDocument, PrdError> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|error| PrdError::Extraction {
            filename: filename.to_string(),
            reason: format!("invalid PowerPoint archive: {error}"),
        })?;
    let slides = numbered_entries(&zip_entry_names(&mut archive, "ppt/slides/slide"));
    let notes = numbered_entries(&zip_entry_names(&mut archive, "ppt/notesSlides/notesSlide"));
    if slides.is_empty() && notes.is_empty() {
        return Err(PrdError::Extraction {
            filename: filename.to_string(),
            reason: "PowerPoint archive carries no slides".to_string(),
        });
    }
    let mut blocks = Vec::new();
    let mut all_text = String::new();
    let mut process = |part: String, xml: String| -> Result<(), PrdError> {
        let mut reader = Reader::from_str(&xml);
        let mut in_paragraph = false;
        let mut in_text = false;
        let mut paragraph_index = 0usize;
        let mut current = String::new();
        let flush = |paragraph_index: usize,
                     current: &mut String,
                     blocks: &mut Vec<ExtractedBlock>,
                     all_text: &mut String| {
            let text = normalize_ws(current);
            current.clear();
            if !text.is_empty() {
                let locator = format!("{part}#p{paragraph_index}");
                all_text.push_str(&text);
                all_text.push('\n');
                blocks.push(ExtractedBlock {
                    locator,
                    text,
                    explicit_requirement: false,
                    heading: false,
                    table_row: false,
                });
            }
        };
        loop {
            match reader.read_event() {
                Ok(Event::Start(event)) => {
                    let local = local_name(event.name().as_ref());
                    if local == "p" {
                        in_paragraph = true;
                        paragraph_index += 1;
                        current.clear();
                    } else if local == "t" && in_paragraph {
                        in_text = true;
                    }
                }
                Ok(Event::Text(event)) if in_text => {
                    current.push_str(&event.xml10_content());
                }
                Ok(Event::End(event)) => {
                    let local = local_name(event.name().as_ref());
                    if local == "t" {
                        in_text = false;
                    } else if local == "p" {
                        in_paragraph = false;
                        flush(paragraph_index, &mut current, &mut blocks, &mut all_text);
                    }
                }
                Ok(Event::Eof) => break,
                Err(error) => {
                    return Err(PrdError::Extraction {
                        filename: filename.to_string(),
                        reason: format!("malformed PowerPoint XML `{part}`: {error}"),
                    });
                }
                _ => {}
            }
        }
        Ok(())
    };
    let mut budget = ExtractionBudget::default();
    for part in slides {
        if let Some(xml) = read_zip_entry_limited(filename, &mut archive, &part, &mut budget)? {
            process(part, xml)?;
        }
    }
    for part in notes {
        if let Some(xml) = read_zip_entry_limited(filename, &mut archive, &part, &mut budget)? {
            process(part, xml)?;
        }
    }
    Ok(ExtractedDocument {
        text: all_text.trim().to_string(),
        blocks,
    })
}

fn extract_xlsx(filename: &str, bytes: &[u8]) -> Result<ExtractedDocument, PrdError> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|error| PrdError::Extraction {
            filename: filename.to_string(),
            reason: format!("invalid Excel archive: {error}"),
        })?;
    let mut budget = ExtractionBudget::default();
    let mut shared_strings: Vec<String> = Vec::new();
    if let Some(xml) =
        read_zip_entry_limited(filename, &mut archive, "xl/sharedStrings.xml", &mut budget)?
    {
        let mut reader = Reader::from_str(&xml);
        let mut current = String::new();
        let mut in_text = false;
        loop {
            match reader.read_event() {
                Ok(Event::Start(event)) => {
                    let local = local_name(event.name().as_ref());
                    if local == "si" {
                        current.clear();
                    } else if local == "t" {
                        in_text = true;
                    }
                }
                Ok(Event::Text(event)) if in_text => {
                    current.push_str(&event.xml10_content());
                }
                Ok(Event::End(event)) => {
                    let local = local_name(event.name().as_ref());
                    if local == "t" {
                        in_text = false;
                    } else if local == "si" {
                        shared_strings.push(normalize_ws(&current));
                        current.clear();
                    }
                }
                Ok(Event::Eof) => break,
                Err(error) => {
                    return Err(PrdError::Extraction {
                        filename: filename.to_string(),
                        reason: format!("malformed Excel shared strings: {error}"),
                    });
                }
                _ => {}
            }
        }
    }
    let sheets = numbered_entries(&zip_entry_names(&mut archive, "xl/worksheets/sheet"));
    if sheets.is_empty() {
        return Err(PrdError::Extraction {
            filename: filename.to_string(),
            reason: "Excel archive carries no worksheets".to_string(),
        });
    }
    let mut blocks = Vec::new();
    let mut all_text = String::new();
    for (sheet_number, part) in sheets.iter().enumerate() {
        let Some(xml) = read_zip_entry_limited(filename, &mut archive, part, &mut budget)? else {
            continue;
        };
        let mut reader = Reader::from_str(&xml);
        let mut in_row = false;
        let mut in_cell = false;
        let mut in_value = false;
        let mut in_inline_text = false;
        let mut cell_type = String::new();
        let mut cell_ref = String::new();
        let mut cell_value = String::new();
        let mut row_values: Vec<String> = Vec::new();
        let mut row_ref = String::new();
        loop {
            match reader.read_event() {
                Ok(Event::Start(event)) => {
                    let local = local_name(event.name().as_ref());
                    if local == "row" {
                        in_row = true;
                        row_values.clear();
                        row_ref = "row".to_string();
                        for attr in event.attributes().flatten() {
                            if attr.key.as_ref() == "r"
                                && let Ok(value) = attr.normalized_value(XmlVersion::Implicit1_0)
                            {
                                row_ref = value.trim().to_string();
                            }
                        }
                    } else if local == "c" && in_row {
                        in_cell = true;
                        cell_type.clear();
                        cell_ref.clear();
                        cell_value.clear();
                        for attr in event.attributes().flatten() {
                            match attr.key.as_ref() {
                                "r" => {
                                    if let Ok(value) =
                                        attr.normalized_value(XmlVersion::Implicit1_0)
                                    {
                                        cell_ref = value.trim().to_string();
                                    }
                                }
                                "t" => {
                                    if let Ok(value) =
                                        attr.normalized_value(XmlVersion::Implicit1_0)
                                    {
                                        cell_type = value.trim().to_string();
                                    }
                                }
                                _ => {}
                            }
                        }
                    } else if local == "v" && in_cell {
                        in_value = true;
                    } else if local == "is" && in_cell {
                        in_inline_text = true;
                    } else if local == "t" && (in_inline_text || in_cell) {
                        in_value = true;
                    }
                }
                Ok(Event::Empty(event)) if in_row => {
                    let local = local_name(event.name().as_ref());
                    if local == "c" {
                        let mut reference = String::new();
                        let mut kind = String::new();
                        for attr in event.attributes().flatten() {
                            match attr.key.as_ref() {
                                "r" => {
                                    if let Ok(value) =
                                        attr.normalized_value(XmlVersion::Implicit1_0)
                                    {
                                        reference = value.trim().to_string();
                                    }
                                }
                                "t" => {
                                    if let Ok(value) =
                                        attr.normalized_value(XmlVersion::Implicit1_0)
                                    {
                                        kind = value.trim().to_string();
                                    }
                                }
                                _ => {}
                            }
                        }
                        let _ = (reference, kind);
                    }
                }
                Ok(Event::Text(event)) if in_value => {
                    cell_value.push_str(&event.xml10_content());
                }
                Ok(Event::End(event)) => {
                    let local = local_name(event.name().as_ref());
                    if (local == "v" || local == "t") && in_value {
                        in_value = false;
                    } else if local == "is" {
                        in_inline_text = false;
                    } else if local == "c" && in_cell {
                        in_cell = false;
                        let mut value = normalize_ws(&cell_value);
                        if cell_type == "s"
                            && let Ok(index) = value.parse::<usize>()
                            && let Some(shared) = shared_strings.get(index)
                        {
                            value = shared.clone();
                        }
                        if !value.is_empty() {
                            let label = if cell_ref.is_empty() {
                                "cell".to_string()
                            } else {
                                cell_ref.clone()
                            };
                            row_values.push(format!("{label}={value}"));
                        }
                    } else if local == "row" && in_row {
                        in_row = false;
                        if !row_values.is_empty() {
                            let text = row_values.join(" | ");
                            let locator = format!("sheet{}!{}", sheet_number + 1, row_ref);
                            all_text.push_str(&text);
                            all_text.push('\n');
                            blocks.push(ExtractedBlock {
                                locator,
                                text,
                                explicit_requirement: false,
                                heading: false,
                                table_row: true,
                            });
                        }
                    }
                }
                Ok(Event::Eof) => break,
                Err(error) => {
                    return Err(PrdError::Extraction {
                        filename: filename.to_string(),
                        reason: format!("malformed Excel worksheet `{part}`: {error}"),
                    });
                }
                _ => {}
            }
        }
    }
    Ok(ExtractedDocument {
        text: all_text.trim().to_string(),
        blocks,
    })
}

fn extract_xml_requirements(
    filename: &str,
    xml: &str,
    locator_prefix: &str,
) -> Result<ExtractedDocument, PrdError> {
    let requirement_names = [
        "requirement",
        "intent",
        "story",
        "userstory",
        "user-story",
        "feature",
        "capability",
        "acceptancecriterion",
        "acceptance-criterion",
    ];
    let mut explicit_blocks = Vec::new();
    let mut fallback_blocks = Vec::new();
    let mut reader = Reader::from_str(xml);
    let mut path: Vec<String> = Vec::new();
    let mut occurrences: HashMap<String, usize> = HashMap::new();
    let mut requirement_stack: Vec<(String, usize, String, bool)> = Vec::new();
    let mut current_text = String::new();
    let mut all_text = String::new();
    let mut element_text = String::new();
    let mut depth = 0usize;
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => {
                depth += 1;
                let local = local_name(event.name().as_ref());
                let count = occurrences.entry(local.clone()).or_insert(0);
                *count += 1;
                let locator_segment = if *count > 1 {
                    format!("{local}[{}]", *count)
                } else {
                    local.clone()
                };
                path.push(locator_segment);
                let locator = format!("{locator_prefix}/{}", path.join("/"));
                let is_requirement = requirement_names.contains(&local.as_str());
                let mut attr_text = String::new();
                for attr in event.attributes().flatten() {
                    let key = local_name(attr.key.as_ref());
                    if matches!(
                        key.as_str(),
                        "text" | "statement" | "description" | "title" | "name" | "summary"
                    ) && let Ok(value) = attr.normalized_value(XmlVersion::Implicit1_0)
                    {
                        let value = normalize_ws(&value);
                        if !value.is_empty() {
                            if !attr_text.is_empty() {
                                attr_text.push(' ');
                            }
                            attr_text.push_str(&value);
                        }
                    }
                }
                if is_requirement || !requirement_stack.is_empty() {
                    requirement_stack.push((locator.clone(), depth, attr_text, is_requirement));
                } else if !attr_text.is_empty() {
                    fallback_blocks.push(ExtractedBlock {
                        locator: locator.clone(),
                        text: attr_text,
                        explicit_requirement: false,
                        heading: false,
                        table_row: false,
                    });
                }
                element_text.clear();
            }
            Ok(Event::Empty(event)) => {
                let local = local_name(event.name().as_ref());
                let count = occurrences.entry(local.clone()).or_insert(0);
                *count += 1;
                let locator_segment = if *count > 1 {
                    format!("{local}[{}]", *count)
                } else {
                    local.clone()
                };
                let mut temp_path = path.clone();
                temp_path.push(locator_segment);
                let locator = format!("{locator_prefix}/{}", temp_path.join("/"));
                let mut attr_text = String::new();
                for attr in event.attributes().flatten() {
                    let key = local_name(attr.key.as_ref());
                    if matches!(
                        key.as_str(),
                        "text"
                            | "statement"
                            | "description"
                            | "title"
                            | "name"
                            | "summary"
                            | "value"
                            | "label"
                    ) && let Ok(value) = attr.normalized_value(XmlVersion::Implicit1_0)
                    {
                        let value = normalize_ws(&value);
                        if !value.is_empty() {
                            if !attr_text.is_empty() {
                                attr_text.push(' ');
                            }
                            attr_text.push_str(&value);
                        }
                    }
                }
                if !attr_text.is_empty() {
                    explicit_blocks.push(ExtractedBlock {
                        locator,
                        text: attr_text,
                        explicit_requirement: requirement_names.contains(&local.as_str()),
                        heading: false,
                        table_row: false,
                    });
                }
            }
            Ok(Event::Text(event)) => {
                let text = event.xml10_content().into_owned();
                let text = normalize_ws(&text);
                if !text.is_empty() {
                    all_text.push_str(&text);
                    all_text.push('\n');
                    if !requirement_stack.is_empty() {
                        current_text.push(' ');
                        current_text.push_str(&text);
                    } else {
                        element_text = text;
                    }
                }
            }
            Ok(Event::End(event)) => {
                let end_local = local_name(event.name().as_ref());
                if let Some((locator, start_depth, attr_text, is_requirement)) =
                    requirement_stack.last().cloned()
                {
                    if start_depth == depth {
                        requirement_stack.pop();
                        let mut statement = normalize_ws(&current_text);
                        current_text.clear();
                        if statement.is_empty() {
                            statement = attr_text;
                        }
                        if requirement_stack.is_empty()
                            && requirement_names.contains(&end_local.as_str())
                            && !statement.is_empty()
                        {
                            explicit_blocks.push(ExtractedBlock {
                                locator,
                                text: statement,
                                explicit_requirement: is_requirement,
                                heading: false,
                                table_row: false,
                            });
                        } else if !requirement_stack.is_empty() && !statement.is_empty() {
                            current_text = statement;
                        }
                    }
                } else if !element_text.is_empty() {
                    let locator = format!("{locator_prefix}/{}", path.join("/"));
                    fallback_blocks.push(ExtractedBlock {
                        locator,
                        text: element_text.clone(),
                        explicit_requirement: false,
                        heading: false,
                        table_row: false,
                    });
                    element_text.clear();
                }
                path.pop();
                depth = depth.saturating_sub(1);
            }
            Ok(Event::CData(event)) => {
                let text = normalize_ws(event.as_ref());
                if !text.is_empty() {
                    all_text.push_str(&text);
                    all_text.push('\n');
                    if !requirement_stack.is_empty() {
                        current_text.push(' ');
                        current_text.push_str(&text);
                    } else {
                        element_text = text;
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(error) => {
                return Err(PrdError::Extraction {
                    filename: filename.to_string(),
                    reason: format!("malformed XML: {error}"),
                });
            }
            _ => {}
        }
    }
    let blocks = if !explicit_blocks.is_empty() {
        explicit_blocks
    } else {
        fallback_blocks
    };
    Ok(ExtractedDocument {
        text: if all_text.trim().is_empty() {
            blocks
                .iter()
                .map(|block| block.text.clone())
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            all_text.trim().to_string()
        },
        blocks,
    })
}

fn extract_drawio(filename: &str, bytes: &[u8]) -> Result<ExtractedDocument, PrdError> {
    let xml = parse_utf8(bytes, filename)?;
    let mut blocks = Vec::new();
    let mut all_text = String::new();
    let mut reader = Reader::from_str(&xml);
    let mut in_diagram = false;
    let mut diagram_text = String::new();
    let mut cell_index = 0usize;
    let mut diagram_index = 0usize;
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => {
                let local = local_name(event.name().as_ref());
                if local == "diagram" {
                    in_diagram = true;
                    diagram_index += 1;
                    diagram_text.clear();
                } else if in_diagram {
                    for attr in event.attributes().flatten() {
                        let key = local_name(attr.key.as_ref());
                        if matches!(key.as_str(), "value" | "label")
                            && let Ok(value) = attr.normalized_value(XmlVersion::Implicit1_0)
                        {
                            let text = normalize_ws(&strip_html_tags(&value));
                            if !text.is_empty() {
                                cell_index += 1;
                                blocks.push(ExtractedBlock {
                                    locator: format!("{filename}:/diagram/{}", cell_index),
                                    text: text.clone(),
                                    explicit_requirement: true,
                                    heading: false,
                                    table_row: false,
                                });
                                all_text.push_str(&text);
                                all_text.push('\n');
                            }
                        }
                    }
                }
                if !in_diagram || local == "diagram" {
                    for attr in event.attributes().flatten() {
                        let key = local_name(attr.key.as_ref());
                        if matches!(key.as_str(), "value" | "label")
                            && local != "diagram"
                            && let Ok(value) = attr.normalized_value(XmlVersion::Implicit1_0)
                        {
                            let text = normalize_ws(&strip_html_tags(&value));
                            if !text.is_empty() {
                                cell_index += 1;
                                blocks.push(ExtractedBlock {
                                    locator: format!("{filename}:/node/{cell_index}"),
                                    text: text.clone(),
                                    explicit_requirement: true,
                                    heading: false,
                                    table_row: false,
                                });
                                all_text.push_str(&text);
                                all_text.push('\n');
                            }
                        }
                    }
                }
            }
            Ok(Event::Empty(event)) => {
                let local = local_name(event.name().as_ref());
                for attr in event.attributes().flatten() {
                    let key = local_name(attr.key.as_ref());
                    if matches!(key.as_str(), "value" | "label")
                        && local != "diagram"
                        && let Ok(value) = attr.normalized_value(XmlVersion::Implicit1_0)
                    {
                        let text = normalize_ws(&strip_html_tags(&value));
                        if !text.is_empty() {
                            cell_index += 1;
                            blocks.push(ExtractedBlock {
                                locator: format!("{filename}:/node/{cell_index}"),
                                text: text.clone(),
                                explicit_requirement: true,
                                heading: false,
                                table_row: false,
                            });
                            all_text.push_str(&text);
                            all_text.push('\n');
                        }
                    }
                }
            }
            Ok(Event::Text(event)) if in_diagram => {
                diagram_text.push_str(&event.xml10_content());
            }
            Ok(Event::End(event)) if local_name(event.name().as_ref()) == "diagram" => {
                in_diagram = false;
                let compressed = diagram_text.trim();
                if !compressed.is_empty() && !compressed.starts_with('<') {
                    let decoded = decode_compressed_drawio(compressed).map_err(|reason| {
                        PrdError::Extraction {
                            filename: filename.to_string(),
                            reason,
                        }
                    })?;
                    let page_locator = format!("{filename}/diagram-{diagram_index}");
                    let inner = extract_drawio(&page_locator, decoded.as_bytes())?;
                    blocks.extend(inner.blocks);
                    if !inner.text.is_empty() {
                        all_text.push_str(&inner.text);
                        all_text.push('\n');
                    }
                }
                diagram_text.clear();
            }
            Ok(Event::Eof) => break,
            Err(error) => {
                return Err(PrdError::Extraction {
                    filename: filename.to_string(),
                    reason: format!("malformed draw.io XML: {error}"),
                });
            }
            _ => {}
        }
    }
    if blocks.is_empty() {
        return Err(PrdError::Extraction {
            filename: filename.to_string(),
            reason: "draw.io document carries no labelled nodes".to_string(),
        });
    }
    Ok(ExtractedDocument {
        text: all_text.trim().to_string(),
        blocks,
    })
}

fn decode_compressed_drawio(input: &str) -> Result<String, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(input.trim())
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(input.trim()))
        .map_err(|error| format!("draw.io compressed diagram is not valid base64: {error}"))?;
    let mut decoder = DeflateDecoder::new(bytes.as_slice());
    let mut decoded_bytes = Vec::new();
    let mut limited = Read::take(&mut decoder, MAX_EXTRACTED_PART_BYTES as u64 + 1);
    limited
        .read_to_end(&mut decoded_bytes)
        .map_err(|error| format!("draw.io diagram deflate failed: {error}"))?;
    if decoded_bytes.len() > MAX_EXTRACTED_PART_BYTES {
        return Err(format!(
            "draw.io compressed diagram exceeds the {MAX_EXTRACTED_PART_BYTES}-byte extraction limit"
        ));
    }
    let decoded = String::from_utf8(decoded_bytes)
        .map_err(|error| format!("draw.io compressed diagram is not valid UTF-8: {error}"))?;
    let percent_decoded = percent_decode(&decoded);
    if percent_decoded.trim_start().starts_with('<') {
        Ok(percent_decoded)
    } else {
        Ok(decoded)
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
            && let Ok(value) = u8::from_str_radix(hex, 16)
        {
            out.push(value);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn extract_pdf(filename: &str, bytes: &[u8]) -> Result<ExtractedDocument, PrdError> {
    let text = pdf_extract::extract_text_from_mem(bytes).map_err(|error| PrdError::Extraction {
        filename: filename.to_string(),
        reason: format!("PDF text extraction failed: {error}"),
    })?;
    let normalized = text
        .lines()
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();
    if normalized.is_empty() {
        return Err(PrdError::Extraction {
            filename: filename.to_string(),
            reason: "PDF contains no extractable text (scanned/image PDFs are not supported)"
                .to_string(),
        });
    }
    let blocks = line_blocks(&normalized, filename, false, None);
    Ok(ExtractedDocument {
        text: normalized,
        blocks,
    })
}

/// Extracts normalized text and locator blocks from one document.
pub fn extract_document_text(filename: &str, bytes: &[u8]) -> Result<ExtractedDocument, PrdError> {
    if bytes.is_empty() {
        return Err(PrdError::EmptyFile {
            filename: filename.to_string(),
        });
    }
    if bytes.len() > MAX_PRD_FILE_BYTES {
        return Err(PrdError::FileTooLarge {
            filename: filename.to_string(),
            bytes: bytes.len(),
        });
    }
    let format = SourceFormat::from_filename(filename).ok_or_else(|| {
        let extension = Path::new(filename)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_string();
        PrdError::UnsupportedFormat {
            filename: filename.to_string(),
            extension,
        }
    })?;
    match format {
        SourceFormat::Markdown => {
            let text = parse_utf8(bytes, filename)?;
            let blocks = line_blocks(&text, filename, true, None);
            Ok(ExtractedDocument {
                text: text.trim().to_string(),
                blocks,
            })
        }
        SourceFormat::Pdf => extract_pdf(filename, bytes),
        SourceFormat::Word => extract_docx(filename, bytes),
        SourceFormat::Powerpoint => extract_pptx(filename, bytes),
        SourceFormat::Excel => extract_xlsx(filename, bytes),
        SourceFormat::Drawio => extract_drawio(filename, bytes),
        SourceFormat::Web => {
            let text = parse_utf8(bytes, filename)?;
            let extracted = html_to_text(&text);
            if extracted.text.trim().is_empty() {
                return Err(PrdError::Extraction {
                    filename: filename.to_string(),
                    reason: "web document contains no extractable text".to_string(),
                });
            }
            let blocks = line_blocks(
                &extracted.text,
                filename,
                false,
                Some(&extracted.heading_lines),
            );
            Ok(ExtractedDocument {
                text: extracted.text,
                blocks,
            })
        }
        SourceFormat::Xml => {
            let text = parse_utf8(bytes, filename)?;
            extract_xml_requirements(filename, &text, filename)
        }
    }
}

fn strip_list_prefix(line: &str) -> (&str, bool) {
    let trimmed = line.trim();
    if let Some(first) = trimmed.chars().next() {
        let is_bullet = matches!(
            first,
            '-' | '*' | '+' | '•' | '‣' | '◦' | '▪' | '▫' | '–' | '—'
        );
        let rest = &trimmed[first.len_utf8()..];
        if is_bullet && (rest.is_empty() || rest.chars().next().is_some_and(char::is_whitespace)) {
            return (rest.trim(), true);
        }
    }
    let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() {
        let rest = &trimmed[digits.len()..];
        if let Some(after) = rest.strip_prefix('.').or_else(|| rest.strip_prefix(')'))
            && (after.is_empty() || after.chars().next().is_some_and(char::is_whitespace))
        {
            return (after.trim(), true);
        }
    }
    (trimmed, false)
}

fn split_sentences(text: &str) -> Vec<String> {
    let mut sentences = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (index, ch) in chars.iter().copied().enumerate() {
        current.push(ch);
        if matches!(ch, '.' | '!' | '?') {
            let next = chars.get(index + 1).copied();
            if next.is_none() || next.is_some_and(|c| c.is_whitespace()) {
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    sentences.push(trimmed.to_string());
                }
                current.clear();
            }
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        sentences.push(trimmed.to_string());
    }
    if sentences.is_empty() {
        sentences.push(text.trim().to_string());
    }
    sentences
}

fn is_normative(statement: &str) -> bool {
    let upper = statement.to_ascii_uppercase();
    ["SHALL", "MUST", "MUST NOT", "SHOULD", "REQUIRED", "WILL"]
        .iter()
        .any(|needle| {
            upper
                .split(|c: char| !c.is_ascii_alphanumeric() && c != ' ')
                .any(|word| word.trim() == *needle)
                || upper.contains(&format!(" {needle} "))
                || upper.starts_with(&format!("{needle} "))
        })
}

fn atomize_blocks_filtered<F>(blocks: &[ExtractedBlock], accept: F) -> Vec<(String, String)>
where
    F: Fn(&str, bool) -> bool,
{
    let explicit: Vec<&ExtractedBlock> = blocks
        .iter()
        .filter(|block| block.explicit_requirement)
        .collect();
    if !explicit.is_empty() {
        let mut atoms = Vec::new();
        for block in explicit {
            let statement = normalize_ws(&block.text);
            if !statement.is_empty() && accept(&statement, block.table_row) {
                atoms.push((block.locator.clone(), statement));
            }
        }
        if !atoms.is_empty() {
            return atoms;
        }
    }

    // locator, text, is_list_like, table_row
    let mut units: Vec<(String, String, bool, bool)> = Vec::new();
    for block in blocks.iter().filter(|block| !block.heading) {
        let (stripped, list_like) = strip_list_prefix(&block.text);
        if stripped.is_empty() {
            continue;
        }
        let is_row = block.text.contains('|');
        if list_like || is_row {
            units.push((
                block.locator.clone(),
                normalize_ws(stripped),
                true,
                block.table_row,
            ));
        } else {
            for (sentence_index, sentence) in split_sentences(stripped).into_iter().enumerate() {
                units.push((
                    format!("{}#s{}", block.locator, sentence_index + 1),
                    normalize_ws(&sentence),
                    false,
                    block.table_row,
                ));
            }
        }
    }
    let selected: Vec<(String, String)> = units
        .iter()
        .filter(|(_, text, is_list_like, table_row)| {
            (*is_list_like || is_normative(text)) && accept(text, *table_row)
        })
        .map(|(locator, text, _, _)| (locator.clone(), text.clone()))
        .collect();
    if !selected.is_empty() {
        return selected;
    }
    // Fall back to all accepted non-empty units so accepted content is not
    // suppressed by discarded preferred atoms.
    units
        .into_iter()
        .map(|(locator, text, _, table_row)| (locator, text, table_row))
        .filter(|(_, text, table_row)| !text.is_empty() && accept(text, *table_row))
        .map(|(locator, text, _)| (locator, text))
        .collect::<Vec<_>>()
}

fn atomize_blocks(blocks: &[ExtractedBlock]) -> Vec<(String, String)> {
    atomize_blocks_filtered(blocks, |_, _| true)
}

/// Extracts deterministic atomic document intents for one source id.
pub fn extract_document_intents(
    source_id: &str,
    filename: &str,
    bytes: &[u8],
) -> Result<Vec<DocumentIntent>, PrdError> {
    let extracted = extract_document_text(filename, bytes)?;
    let atoms = atomize_blocks(&extracted.blocks);
    Ok(atoms
        .into_iter()
        .enumerate()
        .map(|(index, (locator, statement))| DocumentIntent {
            id: format!("{source_id}-i{}", index + 1),
            source_id: source_id.to_string(),
            locator,
            statement,
        })
        .collect())
}

fn normalized_words(text: &str) -> Vec<String> {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

/// Scans a CommonMark inline code span beginning at `start` (which must point
/// at a backtick). Returns `(end, inner)` where `end` is the index just past
/// the matching closing run of backticks with the same delimiter length.
fn scan_inline_code_span(chars: &[char], start: usize) -> Option<(usize, String)> {
    if chars.get(start) != Some(&'`') {
        return None;
    }
    let mut delimiter_len = 0usize;
    while start + delimiter_len < chars.len() && chars[start + delimiter_len] == '`' {
        delimiter_len += 1;
    }
    let content_start = start + delimiter_len;
    let mut j = content_start;
    while j < chars.len() {
        if chars[j] == '`' {
            let mut run_len = 0usize;
            while j + run_len < chars.len() && chars[j + run_len] == '`' {
                run_len += 1;
            }
            if run_len == delimiter_len {
                let inner: String = chars[content_start..j].iter().collect();
                return Some((j + delimiter_len, inner));
            }
            j += run_len;
        } else {
            j += 1;
        }
    }
    None
}

/// Canonical case/presentation-insensitive token sequence used to group
/// near-identical requirement statements. Meaningful Unicode text, operators,
/// grouping delimiters, unary negation, signed numbers, quoted literal values,
/// and Markdown inline code-span contents are preserved verbatim apart from
/// case folding outside literals and code spans.
fn encode_canonical_token(kind: &str, value: &str) -> String {
    // Length-prefixing every token makes token boundaries unambiguous even
    // when a literal/code-span value contains whitespace or token-like text.
    format!("{kind}:{}:{value}", value.chars().count())
}

fn canonical_statement_key(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch == '`' {
            if let Some((end, inner)) = scan_inline_code_span(&chars, i) {
                tokens.push(encode_canonical_token("code", &inner));
                i = end;
                continue;
            }
            // An unmatched backtick run is presentation punctuation.
            let mut run_len = 0usize;
            while i + run_len < chars.len() && chars[i + run_len] == '`' {
                run_len += 1;
            }
            i += run_len.max(1);
            continue;
        }
        if ch == '"' || ch == '\'' {
            let is_apostrophe = ch == '\'' && i > 0 && chars[i - 1].is_alphanumeric();
            if !is_apostrophe && let Some(offset) = chars[i + 1..].iter().position(|&c| c == ch) {
                let end = i + 1 + offset;
                let inner: String = chars[i + 1..end].iter().collect();
                tokens.push(encode_canonical_token("lit", &inner));
                i = end + 1;
                continue;
            }
            i += 1;
            continue;
        }
        let prev_alnum = i > 0 && chars[i - 1].is_alphanumeric();
        let signed_number = (ch == '-' || ch == '+' || ch == '−')
            && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit())
            && !prev_alnum;
        let signed_leading_dot_decimal = (ch == '-' || ch == '+' || ch == '−')
            && !prev_alnum
            && chars.get(i + 1) == Some(&'.')
            && chars.get(i + 2).is_some_and(|c| c.is_ascii_digit());
        let leading_dot_decimal =
            ch == '.' && !prev_alnum && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit());
        if signed_number || signed_leading_dot_decimal || leading_dot_decimal || ch.is_ascii_digit()
        {
            let start = i;
            if ch == '-' || ch == '+' || ch == '−' {
                i += 1;
            }
            if chars.get(i) == Some(&'.') {
                i += 1;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
            } else {
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
                    i += 1;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let number: String = chars[start..i].iter().collect();
            tokens.push(encode_canonical_token("num", &number));
            continue;
        }
        if ch.is_alphanumeric() {
            let start = i;
            i += 1;
            while i < chars.len() && chars[i].is_alphanumeric() {
                i += 1;
            }
            let word: String = chars[start..i]
                .iter()
                .flat_map(|c| c.to_lowercase())
                .collect();
            tokens.push(encode_canonical_token("word", &word));
            continue;
        }
        let next_alnum = chars.get(i + 1).is_some_and(|c| c.is_alphanumeric());
        // Hyphens and underscores between alphanumeric characters only join
        // presentation variants such as `session-state` / `session state`.
        if (ch == '-' || ch == '_') && prev_alnum && next_alnum {
            i += 1;
            continue;
        }
        if ch == '_' {
            i += 1;
            continue;
        }
        if matches!(ch, '(' | ')' | '[' | ']' | '{' | '}') {
            tokens.push(encode_canonical_token("group", &ch.to_string()));
            i += 1;
            continue;
        }
        if ch == '!' && chars.get(i + 1) != Some(&'=') {
            let next = chars.get(i + 1).copied();
            let prev = i.checked_sub(1).map(|index| chars[index]);
            let unary_follows = next.is_some_and(|c| {
                c.is_alphanumeric()
                    || matches!(
                        c,
                        '(' | '[' | '{' | '!' | '~' | '-' | '+' | '`' | '"' | '\''
                    )
            });
            let unary_position = prev.is_none_or(|c| {
                !c.is_alphanumeric() && !matches!(c, ')' | ']' | '}' | '`' | '"' | '\'')
            });
            if unary_follows && unary_position {
                tokens.push(encode_canonical_token("unary", "!"));
                i += 1;
                continue;
            }
            // A sentence-final `!` is presentation punctuation, not an operator.
            i += 1;
            continue;
        }
        if matches!(
            ch,
            '<' | '>' | '=' | '!' | '+' | '-' | '*' | '/' | '%' | '&' | '|' | '^' | '~'
        ) {
            let start = i;
            while i < chars.len()
                && matches!(
                    chars[i],
                    '<' | '>' | '=' | '!' | '+' | '-' | '*' | '/' | '%' | '&' | '|' | '^' | '~'
                )
                && !(chars[i] == '!' && chars.get(i + 1) != Some(&'='))
            {
                i += 1;
            }
            let operator: String = chars[start..i].iter().collect();
            tokens.push(encode_canonical_token("op", &operator));
            continue;
        }
        if !ch.is_ascii() {
            tokens.push(encode_canonical_token("char", &ch.to_string()));
            i += 1;
            continue;
        }
        i += 1;
    }
    tokens.join(" ")
}

/// Encodes a canonical statement key as a lossless Lean `Nat` hex literal.
///
/// Lean 4.37's kernel `String` equality reduces through `ByteArray` per byte
/// and becomes slow and memory-hungry on long canonical keys. A sentinel-
/// prefixed fixed-width hex encoding of the complete canonical key bytes is
/// injective (leading zero bytes stay significant) and compares using Lean's
/// native big-`Nat` equality. The empty key maps to `0` to match `statementId`.
fn canonical_statement_key_literal(key: &str) -> String {
    if key.is_empty() {
        return "0".to_string();
    }
    let mut literal = String::from("0x01");
    for byte in key.as_bytes() {
        let _ = write!(literal, "{byte:02x}");
    }
    literal
}

fn word_has_root(word: &str, root: &str) -> bool {
    word == root || (root.len() >= 4 && word.starts_with(root))
}

fn is_metadata_key(cell: &str) -> bool {
    let normalized = clean_inline_markdown(cell)
        .trim_end_matches(':')
        .trim()
        .to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "field"
            | "fields"
            | "value"
            | "values"
            | "name"
            | "title"
            | "document title"
            | "doc title"
            | "document version"
            | "doc version"
            | "document id"
            | "doc id"
            | "description"
            | "summary"
            | "status"
            | "owner"
            | "owners"
            | "author"
            | "authors"
            | "date"
            | "change"
            | "created"
            | "created by"
            | "updated"
            | "updated by"
            | "modified"
            | "last modified"
            | "last updated"
            | "version"
            | "revision"
            | "revision history"
            | "change history"
            | "document history"
            | "version history"
            | "open questions"
            | "open question"
            | "table of contents"
            | "toc"
            | "overview"
            | "scope"
            | "audience"
            | "category"
            | "type"
            | "note"
            | "notes"
            | "reference"
    )
}

/// Detects an acceptance column header or an acceptance-labelled cell. Matches
/// leading labels such as `Acceptance:`, `Acceptance - ...`, `Acceptance
/// criteria`, and `Acceptance test(s)` so genuine requirement prose mentioning
/// acceptance feedback is not filtered out.
fn is_acceptance_cell(cell: &str) -> bool {
    let normalized = clean_inline_markdown(cell)
        .trim()
        .trim_end_matches(':')
        .trim()
        .to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    let starts_labelled = |label: &str| -> bool {
        normalized.strip_prefix(label).is_some_and(|rest| {
            if rest.is_empty() {
                return true;
            }
            let rest = rest.trim_start();
            rest.starts_with(':')
                || rest.starts_with('-')
                || rest.starts_with('—')
                || rest.starts_with('–')
        })
    };
    if starts_labelled("acceptance") || starts_labelled("criteria") {
        return true;
    }
    for phrase in [
        "acceptance criteria",
        "acceptance criterion",
        "acceptance test",
        "acceptance tests",
        "acceptance scenario",
        "acceptance scenarios",
    ] {
        if let Some(rest) = normalized.strip_prefix(phrase) {
            let next = rest.chars().next();
            if next.is_none() || next.is_some_and(|ch| !ch.is_alphanumeric()) {
                return true;
            }
        }
    }
    false
}

fn is_table_header_cell(cell: &str) -> bool {
    let normalized = clean_inline_markdown(cell)
        .trim_end_matches(':')
        .trim()
        .to_ascii_lowercase();
    is_header_label(&normalized)
        || is_metadata_key(&normalized)
        || matches!(
            normalized.as_str(),
            "id" | "req id"
                | "requirement id"
                | "priority"
                | "acceptance criteria"
                | "acceptance criterion"
                | "acceptance"
                | "change"
                | "date"
                | "modified"
                | "updated"
                | "reviewer"
                | "assignee"
                | "tags"
                | "tag"
                | "goal"
                | "metrics"
                | "user story"
                | "constraint"
                | "constraints"
                | "dependencies"
                | "dependency"
                | "risks"
                | "risk"
                | "mitigation"
                | "impact"
                | "effort"
                | "estimate"
                | "comments"
                | "comment"
                | "overview"
        )
}

fn table_row_is_metadata(statement: &str) -> bool {
    let raw_cells: Vec<String> = table_raw_cells(statement)
        .into_iter()
        .map(|cell| clean_inline_markdown(&cell))
        .filter(|cell| !cell.is_empty())
        .collect();
    if raw_cells.len() < 2 {
        return false;
    }
    let all_header_like = raw_cells.iter().all(|cell| {
        is_separator_cell(cell)
            || is_id_or_data_cell(cell)
            || is_priority_keyword(cell)
            || is_table_header_cell(cell)
    }) && raw_cells.iter().any(|cell| {
        is_table_header_cell(cell) || is_separator_cell(cell) || is_id_or_data_cell(cell)
    });
    if all_header_like {
        return true;
    }
    let meaningful: Vec<String> = raw_cells
        .into_iter()
        .filter(|cell| {
            !is_separator_cell(cell) && !is_id_or_data_cell(cell) && !is_priority_keyword(cell)
        })
        .collect();
    if meaningful.is_empty() {
        return true;
    }
    if meaningful.iter().all(|cell| is_table_header_cell(cell)) {
        return true;
    }
    // A normative requirement row that happens to name its first cell like a
    // metadata key (e.g. `| Status | The UI MUST render a status badge. |`)
    // is still deliverable behavior, not a metadata row. Header rows remain
    // detected by the all-header/metadata checks above.
    if has_table_normative_modal(statement) {
        return false;
    }
    meaningful
        .first()
        .is_some_and(|first| is_metadata_key(first))
}

/// Returns char positions of unescaped pipes outside Markdown inline code
/// spans, so prose literals such as `a\|b` and `` `a|b` `` are not mistaken for
/// table cell separators.
fn unescaped_pipe_positions(text: &str) -> Vec<usize> {
    let chars: Vec<char> = text.chars().collect();
    let mut positions = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '\\' => {
                i += 2;
            }
            '`' => {
                if let Some((end, _)) = scan_inline_code_span(&chars, i) {
                    i = end;
                } else {
                    let mut run_len = 0usize;
                    while i + run_len < chars.len() && chars[i + run_len] == '`' {
                        run_len += 1;
                    }
                    i += run_len.max(1);
                }
            }
            '|' => {
                positions.push(i);
                i += 1;
            }
            _ => i += 1,
        }
    }
    positions
}

fn table_raw_cells(statement: &str) -> Vec<String> {
    let chars: Vec<char> = statement.chars().collect();
    let positions = unescaped_pipe_positions(statement);
    let mut cells = Vec::new();
    let mut start = 0usize;
    for position in positions {
        let cell: String = chars[start..position].iter().collect();
        let trimmed = cell.trim();
        if !trimmed.is_empty() {
            cells.push(trimmed.to_string());
        }
        start = position + 1;
    }
    let tail: String = chars[start..].iter().collect();
    let trimmed = tail.trim();
    if !trimmed.is_empty() {
        cells.push(trimmed.to_string());
    }
    cells
}

fn is_markdown_table_row(statement: &str) -> bool {
    let trimmed = statement.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    let positions = unescaped_pipe_positions(trimmed);
    if positions.is_empty() {
        return false;
    }
    if chars.first() == Some(&'|') || chars.last() == Some(&'|') {
        return true;
    }
    // Unpiped rows are accepted only when the leading cell has explicit
    // table/metadata-key shape. Multi-pipe prose such as
    // `The parser must accept a||b as logical alternation.` or
    // `The CLI must support foo | bar | baz pipelines.` is not a table row
    // solely because it contains two delimiters.
    let cells = table_raw_cells(trimmed);
    let Some(first) = cells.first() else {
        return false;
    };
    let first = clean_inline_markdown(first);
    if is_table_header_cell(&first)
        || is_metadata_key(&first)
        || is_id_or_data_cell(&first)
        || is_priority_keyword(&first)
        || is_separator_cell(&first)
    {
        return true;
    }
    // A two-column unpiped row may put the ID/priority cell on either side
    // (`Accept uploads | P0` as well as `REQ-1 | Accept uploads`). Longer
    // unpiped prose with multiple pipes keeps requiring a table-shaped leading
    // cell so expressions such as `foo | bar | baz` stay prose.
    if cells.len() == 2 {
        let second = clean_inline_markdown(&cells[1]);
        return is_id_or_data_cell(&second) || is_priority_keyword(&second);
    }
    false
}

fn has_table_normative_modal(statement: &str) -> bool {
    let cleaned = clean_inline_markdown(statement);
    cleaned
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| matches!(token, "MUST" | "SHALL" | "SHOULD" | "MAY"))
}

/// Rejects non-deliverable Markdown table rows: test-case rows (`TC-…` in the
/// first raw cell) and definition/fact/glossary rows that carry no uppercase
/// normative modal (`MUST`, `MUST NOT`, `SHALL`, `SHALL NOT`, `SHOULD`,
/// `SHOULD NOT`, `MAY`).
#[cfg(test)]
fn is_non_deliverable_table_row(statement: &str) -> bool {
    is_non_deliverable_table_row_with_context(statement, is_markdown_table_row(statement))
}

fn is_non_deliverable_table_row_with_context(statement: &str, table_row: bool) -> bool {
    if !table_row {
        return false;
    }
    if let Some(first) = table_raw_cells(statement).first() {
        let first = first
            .trim()
            .trim_matches(|c: char| matches!(c, '*' | '_' | '`'))
            .trim();
        if first.to_ascii_uppercase().starts_with("TC-") {
            return true;
        }
    }
    !has_table_normative_modal(statement)
}

/// Rejects acceptance-test scenario/spec fragments outright.
fn is_scenario_fragment(statement: &str) -> bool {
    let cleaned = clean_inline_markdown(statement);
    let lower = cleaned.to_ascii_lowercase();
    lower == "scenario"
        || lower.starts_with("scenario:")
        || lower.starts_with("given ")
        || lower.starts_with("when ")
        || lower.starts_with("then ")
}

fn is_navigation_or_metadata_statement(
    statement: &str,
    cleaned: &str,
    words: &[String],
    table_row: bool,
) -> bool {
    if table_row && table_row_is_metadata(statement) {
        return true;
    }
    let normalized = words.join(" ");
    let exact_navigation = [
        "table of contents",
        "contents",
        "toc",
        "revision history",
        "change history",
        "document history",
        "version history",
        "open questions",
        "open question",
        "document title",
        "document description",
        "document overview",
        "document summary",
        "document purpose",
        "overview",
    ];
    if exact_navigation.contains(&normalized.as_str()) {
        return true;
    }
    let navigation_prefixes = [
        "table of contents",
        "revision history",
        "change history",
        "document history",
        "version history",
        "open questions",
        "open question",
        "document title",
        "doc title",
        "document description",
        "document overview",
        "document summary",
        "document purpose",
    ];
    if navigation_prefixes
        .iter()
        .any(|prefix| normalized == *prefix || normalized.starts_with(&format!("{prefix} ")))
    {
        return true;
    }
    // `Owner: ...`, `Date: ...`, `Status: ...` key/value metadata prose.
    if let Some((key, _)) = cleaned.split_once(':')
        && is_metadata_key(key)
    {
        return true;
    }
    // Document-meta prose such as "This document describes ..." is not a
    // deliverable requirement.
    if words.len() >= 3
        && words[0] == "this"
        && matches!(
            words[1].as_str(),
            "document" | "doc" | "prd" | "specification" | "spec"
        )
    {
        let meta_verbs = [
            "describe", "outline", "summariz", "summaris", "explain", "captur", "cover",
            "introduc", "defin", "present", "provid", "contain", "includ", "list", "give", "serve",
            "is", "are", "was", "were",
        ];
        if meta_verbs.iter().any(|root| word_has_root(&words[2], root)) {
            return true;
        }
    }
    // A bare table-of-contents/navigation link row.
    let (without_bullet, _) = strip_list_prefix(statement.trim());
    let without_bullet = without_bullet.trim();
    without_bullet.starts_with('[')
        && without_bullet.contains("](")
        && without_bullet.ends_with(')')
}

const CONCRETE_ACTION_ROOTS: &[&str] = &[
    "implement",
    "creat",
    "build",
    "render",
    "display",
    "config",
    "test",
    "verif",
    "valid",
    "document",
    "includ",
    "accept",
    "parse",
    "pars",
    "store",
    "storag",
    "persist",
    "model",
    "simulat",
    "export",
    "import",
    "generat",
    "writ",
    "add",
    "design",
    "record",
    "move",
    "approv",
    "reject",
    "deny",
    "send",
    "receive",
    "press",
    "pause",
    "resume",
    "return",
    "respond",
    "emit",
];

// Exact concrete request predicates whose simple prefixes would also match
// nouns/adjectives such as `provider` or `server`/`exposure`.
const CONCRETE_EXACT_ACTION_WORDS: &[&str] = &[
    "provide",
    "provides",
    "provided",
    "providing",
    "serve",
    "serves",
    "served",
    "serving",
    "expose",
    "exposes",
    "exposed",
    "exposing",
];

// Additional explicit behavior predicates recognized when an experiential
// adjective (e.g. `friendly`/`simple`) appears in the same statement. These
// only override the experiential exclusion for modal/imperative requests.
const REQUESTED_CONCRETE_PREDICATE_ROOTS: &[&str] = &[
    "show",
    "present",
    "print",
    "log",
    "logs",
    "logg",
    "track",
    "save",
    "saving",
    "updat",
    "delet",
    "remov",
    "fetch",
    "load",
    "search",
    "filter",
    "publish",
    "notif",
    "register",
    "subscrib",
    "redirect",
    "handl",
    "process",
    "execut",
    "invok",
    "encrypt",
    "decrypt",
    "hash",
    "encod",
    "decod",
    "quer",
    "convert",
    "comput",
    "collect",
    "maintain",
    "schedul",
    "backup",
    "cach",
    "sync",
    "transform",
    "monitor",
    "measur",
    "allow",
    "enabl",
    "enforc",
    "prevent",
];

fn matches_concrete_action_word(word: &str) -> bool {
    CONCRETE_EXACT_ACTION_WORDS.contains(&word)
        || CONCRETE_ACTION_ROOTS
            .iter()
            .any(|root| word_has_root(word, root))
}

fn has_concrete_action(words: &[String]) -> bool {
    words.iter().any(|word| matches_concrete_action_word(word))
}

fn has_normative_modal(words: &[String]) -> bool {
    words.iter().any(|word| {
        matches!(
            word.as_str(),
            "must" | "shall" | "should" | "may" | "will" | "required"
        )
    })
}

fn strip_quoted_literals(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '"' || ch == '\'' {
            let is_apostrophe = ch == '\'' && i > 0 && chars[i - 1].is_alphanumeric();
            if !is_apostrophe && let Some(offset) = chars[i + 1..].iter().position(|&c| c == ch) {
                out.push(' ');
                i = i + 1 + offset + 1;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn is_behavior_root_word(word: &str) -> bool {
    const BEHAVIOR_ROOTS: &[&str] = &[
        "accept",
        "advance",
        "allow",
        "approv",
        "audit",
        "authentic",
        "authoriz",
        "backup",
        "broadcast",
        "build",
        "cache",
        "call",
        "chase",
        "cipher",
        "click",
        "collect",
        "compress",
        "comput",
        "config",
        "consume",
        "convert",
        "creat",
        "decode",
        "decrypt",
        "delete",
        "deny",
        "deserial",
        "digest",
        "display",
        "download",
        "draw",
        "emit",
        "encode",
        "encrypt",
        "enforc",
        "ensure",
        "ensur",
        "execute",
        "expose",
        "expos",
        "export",
        "fetch",
        "filter",
        "generate",
        "generat",
        "handle",
        "hash",
        "implement",
        "import",
        "includ",
        "index",
        "ingest",
        "initiali",
        "init",
        "install",
        "invoke",
        "load",
        "maintain",
        "migrat",
        "monitor",
        "move",
        "navigate",
        "notif",
        "parse",
        "pars",
        "pause",
        "persist",
        "play",
        "press",
        "prevent",
        "process",
        "protect",
        "provid",
        "publish",
        "query",
        "record",
        "redirect",
        "register",
        "reject",
        "remove",
        "render",
        "replicat",
        "reset",
        "respond",
        "restore",
        "resume",
        "return",
        "sanitiz",
        "save",
        "schedul",
        "search",
        "secur",
        "send",
        "show",
        "sign",
        "sort",
        "split",
        "store",
        "subscribe",
        "support",
        "sync",
        "track",
        "transform",
        "update",
        "upload",
        "validate",
        "verif",
        "verify",
        "write",
        "writ",
    ];
    BEHAVIOR_ROOTS.iter().any(|root| word_has_root(word, root))
}

fn looks_like_behavior_predicate(word: &str) -> bool {
    is_behavior_root_word(word)
        || (word.len() >= 4 && word.ends_with("ed"))
        || (word.len() >= 5 && word.ends_with("en"))
}

const EXPERIENTIAL_TERMS: &[&str] = &[
    "fun",
    "funny",
    "enjoyable",
    "enjoyment",
    "immersive",
    "immersion",
    "immersed",
    "nostalgic",
    "nostalgia",
    "engaging",
    "exciting",
    "excited",
    "excitement",
    "thrilling",
    "thrill",
    "joy",
    "joyful",
    "satisfying",
    "satisfaction",
    "rewarding",
    "polished",
    "beautiful",
    "charming",
    "delightful",
    "atmospheric",
    "addictive",
    "compelling",
    "memorable",
    "pleasant",
    "captivating",
    "entertaining",
    "entertainment",
    "intuitive",
    "friendly",
    "seamless",
    "smooth",
    "responsive",
    "easy",
    "simple",
    "feel",
    "feels",
    "feeling",
    "feelings",
    "felt",
    "experience",
    "experiences",
    "experienced",
    "experiencing",
    "happy",
    "happier",
    "happiest",
    "happiness",
    "happily",
    "glad",
    "pleased",
    "pleasure",
    "comfortable",
];

fn is_experiential_term(word: &str) -> bool {
    EXPERIENTIAL_TERMS.contains(&word)
}

fn has_active_or_passive_modal_behavior(words: &[String]) -> bool {
    const SKIPPABLE: &[&str] = &[
        "not",
        "never",
        "always",
        "also",
        "only",
        "still",
        "properly",
        "securely",
        "safely",
        "first",
        "then",
        "automatically",
        "correctly",
        "consistently",
        "immediately",
        "explicitly",
        "to",
    ];
    const AUXILIARIES: &[&str] = &[
        "be", "is", "are", "was", "were", "been", "being", "am", "have", "has", "had", "do",
        "does", "did", "can", "could", "would", "might", "remain", "stay", "become", "seem",
        "appear",
    ];
    const DETERMINERS: &[&str] = &[
        "a", "an", "the", "this", "that", "these", "those", "it", "they", "we", "you", "he", "she",
        "i",
    ];
    for (index, word) in words.iter().enumerate() {
        if !matches!(
            word.as_str(),
            "must" | "shall" | "should" | "may" | "will" | "required"
        ) {
            continue;
        }
        let mut j = index + 1;
        let mut saw_auxiliary = false;
        while j < words.len() {
            let current = words[j].as_str();
            if SKIPPABLE.contains(&current) {
                j += 1;
                continue;
            }
            // Experiential predicates (`feel`, `experience`, ...) do not count
            // as requested behavior merely because a modal precedes them.
            if AUXILIARIES.contains(&current) || is_experiential_term(current) {
                saw_auxiliary = true;
                j += 1;
                continue;
            }
            if saw_auxiliary {
                if DETERMINERS.contains(&current) {
                    break;
                }
                if looks_like_behavior_predicate(current) && !is_experiential_term(current) {
                    return true;
                }
                j += 1;
                continue;
            }
            if !DETERMINERS.contains(&current) {
                // A main verb directly after a normative modal is an explicit
                // requested behavior, even outside the tangible allowlist.
                return true;
            }
            j += 1;
        }
    }
    false
}

fn has_explicit_behavior_requirement(words: &[String]) -> bool {
    words.iter().any(|word| is_behavior_root_word(word))
        || (has_normative_modal(words) && has_active_or_passive_modal_behavior(words))
}

fn starts_with_imperative_action_word(words: &[String]) -> bool {
    let first = match words.first().map(String::as_str) {
        Some("please") => words.get(1).map(String::as_str),
        other => other,
    };
    first.is_some_and(|word| matches_concrete_action_word(word) || is_behavior_root_word(word))
}

fn has_requested_concrete_predicate(words: &[String]) -> bool {
    if has_concrete_action(words) {
        return true;
    }
    if !has_normative_modal(words) && !starts_with_imperative_action_word(words) {
        return false;
    }
    words.iter().any(|word| {
        REQUESTED_CONCRETE_PREDICATE_ROOTS
            .iter()
            .any(|root| word_has_root(word, root))
    })
}

fn has_narrative_content_delivery_request(words: &[String]) -> bool {
    const DELIVERY_ROOTS: &[&str] = &[
        "display", "render", "show", "document", "includ", "present", "writ", "print", "export",
        "import", "describ", "descript", "depict", "quot", "mention", "store", "save", "publish",
        "produce", "emit",
    ];
    let delivers = words
        .iter()
        .any(|word| DELIVERY_ROOTS.iter().any(|root| word_has_root(word, root)));
    delivers && (has_normative_modal(words) || starts_with_imperative_action_word(words))
}

fn is_narrative_or_lore_statement(normalized: &str, words: &[String]) -> bool {
    // Always narrative: unambiguous lore/story/description markers unless the
    // statement requests rendering/displaying/documenting that content.
    const STRONG_NARRATIVE_PHRASES: &[&str] = &[
        "once upon a time",
        "the story follows",
        "story follows",
        "backstory",
        "in a world",
        "a long time ago",
        "is a classic",
        "is an classic",
        "the game features",
        "is set in",
        "takes place",
        "depicts",
        "centers on",
    ];
    // Weak markers can also appear inside a concrete requirement ("the hero
    // controller MUST ...", "the game is configurable via ..."). They count as
    // narrative only when the statement is descriptive: no normative modal
    // and no concrete action verb.
    const WEAK_NARRATIVE_PHRASES: &[&str] = &[
        "the protagonist",
        "the hero",
        "the heroine",
        "the villain",
        "the game is",
    ];
    let content_delivery = has_narrative_content_delivery_request(words);
    if !content_delivery && normalized.starts_with("the story ") {
        return true;
    }
    if !content_delivery
        && STRONG_NARRATIVE_PHRASES
            .iter()
            .any(|phrase| normalized.contains(phrase))
    {
        return true;
    }
    const WEAK_CHARACTER_PHRASES: &[&str] =
        &["the protagonist", "the hero", "the heroine", "the villain"];
    if !content_delivery
        && WEAK_CHARACTER_PHRASES
            .iter()
            .any(|phrase| normalized.contains(phrase))
        && !has_normative_modal(words)
        && !starts_with_imperative_action_word(words)
    {
        return true;
    }
    WEAK_NARRATIVE_PHRASES
        .iter()
        .any(|phrase| normalized.contains(phrase))
        && !has_normative_modal(words)
        && !has_concrete_action(words)
        && !content_delivery
}

fn has_measurement_unit(word: &str) -> bool {
    const UNIT_WORDS: &[&str] = &[
        "ms",
        "msec",
        "msecs",
        "millisecond",
        "milliseconds",
        "s",
        "sec",
        "secs",
        "second",
        "seconds",
        "minute",
        "minutes",
        "min",
        "mins",
        "hour",
        "hours",
        "hr",
        "hrs",
        "day",
        "days",
        "fps",
        "frame",
        "frames",
        "hz",
        "khz",
        "mhz",
        "ghz",
        "kb",
        "mb",
        "gb",
        "tb",
        "kib",
        "mib",
        "gib",
        "byte",
        "bytes",
        "bit",
        "bits",
        "px",
        "pixel",
        "pixels",
        "percent",
        "pct",
        "db",
        "degree",
        "degrees",
        "celsius",
        "fahrenheit",
        "kelvin",
        "meter",
        "meters",
        "km",
        "kg",
        "gram",
        "grams",
        "megabyte",
        "megabytes",
        "gigabyte",
        "gigabytes",
        "rps",
        "qps",
        "tps",
        "request",
        "requests",
        "user",
        "users",
        "item",
        "items",
        "concurrent",
        "connection",
        "connections",
        "cycle",
        "cycles",
        "times",
        "fold",
    ];
    if UNIT_WORDS.contains(&word) {
        return true;
    }
    let suffix: String = word
        .chars()
        .skip_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    !suffix.is_empty() && suffix != word && UNIT_WORDS.contains(&suffix.as_str())
}

fn has_measurable_constraint(cleaned: &str, words: &[String]) -> bool {
    let has_number = words
        .iter()
        .any(|word| word.chars().any(|c| c.is_ascii_digit()));
    if !has_number {
        return false;
    }
    let lower = cleaned.to_ascii_lowercase();
    if lower
        .chars()
        .any(|c| matches!(c, '<' | '>' | '≤' | '≥' | '%' | '±'))
    {
        return true;
    }
    const COMPARATOR_WORDS: &[&str] = &[
        "within",
        "under",
        "below",
        "above",
        "over",
        "less",
        "greater",
        "more",
        "faster",
        "slower",
        "max",
        "maximum",
        "min",
        "minimum",
        "limit",
        "threshold",
        "timeout",
        "deadline",
        "exceed",
        "exceeds",
        "exceeding",
        "budget",
        "cap",
        "between",
        "approximately",
        "around",
    ];
    const COMPARATOR_PHRASES: &[&str] = &[
        "at least",
        "at most",
        "no more than",
        "no less than",
        "less than",
        "greater than",
        "more than",
        "up to",
        "within",
    ];
    let has_comparator = words
        .iter()
        .any(|word| COMPARATOR_WORDS.contains(&word.as_str()))
        || COMPARATOR_PHRASES
            .iter()
            .any(|phrase| lower.contains(phrase));
    let has_unit = words.iter().any(|word| has_measurement_unit(word));
    has_comparator || has_unit
}

fn is_aspirational_or_experiential_statement(cleaned: &str, words: &[String]) -> bool {
    if !words.iter().any(|word| is_experiential_term(word)) {
        return false;
    }
    // Explicit concrete requested behavior (including `return`/`provide`/
    // `respond`/`emit`/`expose`/`serve` and other concrete predicates) takes
    // precedence over experiential adjectives such as `friendly`/`simple`.
    if has_concrete_action(words)
        || has_requested_concrete_predicate(words)
        || has_measurable_constraint(cleaned, words)
    {
        return false;
    }
    true
}

fn is_descriptive_definition(words: &[String]) -> bool {
    if has_normative_modal(words) || starts_with_imperative_action_word(words) {
        return false;
    }
    for (index, word) in words.iter().enumerate() {
        if !matches!(word.as_str(), "is" | "are" | "was" | "were") {
            continue;
        }
        let mut j = index + 1;
        while let Some(next) = words.get(j) {
            if matches!(
                next.as_str(),
                "not" | "also" | "currently" | "now" | "simply" | "still"
            ) {
                j += 1;
                continue;
            }
            if matches!(
                next.as_str(),
                "a" | "an" | "the" | "this" | "that" | "these" | "those"
            ) {
                return true;
            }
            break;
        }
    }
    false
}

fn has_requested_deliverable(words: &[String]) -> bool {
    has_normative_modal(words)
        || starts_with_imperative_action_word(words)
        || has_concrete_action(words)
        || has_explicit_behavior_requirement(words)
}

fn has_tangible_term(words: &[String]) -> bool {
    const TANGIBLE_ROOTS: &[&str] = &[
        "accept",
        "accessib",
        "add",
        "algorithm",
        "animation",
        "api",
        "apis",
        "app",
        "application",
        "approv",
        "reject",
        "deny",
        "art",
        "artwork",
        "asset",
        "audio",
        "authenticate",
        "backup",
        "behavio",
        "buffer",
        "build",
        "button",
        "cache",
        "calculate",
        "changelog",
        "check",
        "cli",
        "click",
        "code",
        "coding",
        "collision",
        "command",
        "communicat",
        "compile",
        "component",
        "compute",
        "config",
        "connect",
        "content",
        "control",
        "convert",
        "copy",
        "copies",
        "copywriting",
        "creat",
        "cue",
        "cues",
        "dashboard",
        "data",
        "database",
        "db",
        "delete",
        "design",
        "detect",
        "dialog",
        "directional",
        "display",
        "doc",
        "docs",
        "document",
        "download",
        "draw",
        "engine",
        "endpoint",
        "event",
        "execute",
        "export",
        "file",
        "filter",
        "font",
        "form",
        "function",
        "gameplay",
        "generate",
        "glossary",
        "graphic",
        "guide",
        "handle",
        "harness",
        "health",
        "icon",
        "image",
        "import",
        "ingest",
        "initiali",
        "init",
        "input",
        "inspect",
        "install",
        "integrat",
        "interface",
        "inventory",
        "json",
        "layout",
        "level",
        "lifecycle",
        "link",
        "log",
        "logs",
        "logging",
        "logo",
        "logic",
        "manual",
        "mechanic",
        "media",
        "menu",
        "metric",
        "migration",
        "model",
        "module",
        "movement",
        "move",
        "network",
        "notif",
        "output",
        "package",
        "page",
        "panel",
        "pars",
        "parse",
        "persist",
        "physics",
        "pitch",
        "play",
        "playback",
        "plugin",
        "present",
        "process",
        "program",
        "proof",
        "protocol",
        "provider",
        "qa",
        "query",
        "queue",
        "read",
        "readme",
        "record",
        "render",
        "report",
        "repositor",
        "repo",
        "request",
        "reset",
        "response",
        "result",
        "route",
        "rule",
        "run",
        "save",
        "scaffold",
        "schema",
        "schedule",
        "score",
        "send",
        "receive",
        "pause",
        "resume",
        "press",
        "session",
        "email",
        "scoring",
        "screen",
        "script",
        "search",
        "service",
        "setup",
        "shell",
        "show",
        "simulat",
        "socket",
        "sound",
        "source",
        "spec",
        "sprite",
        "state",
        "statistic",
        "storag",
        "store",
        "storing",
        "style",
        "support",
        "sync",
        "synthesi",
        "template",
        "test",
        "texture",
        "theme",
        "timer",
        "toml",
        "tool",
        "tooling",
        "track",
        "tutorial",
        "turn",
        "ui",
        "ux",
        "upgrade",
        "upload",
        "valid",
        "verif",
        "verify",
        "video",
        "view",
        "visual",
        "widget",
        "window",
        "workspace",
        "writ",
        "yaml",
        "music",
        "encrypt",
        "decrypt",
        "hash",
        "password",
        "passwords",
        "credential",
        "credentials",
        "secur",
        "sanitiz",
        "authoriz",
        "protect",
        "token",
        "tokens",
        "cipher",
        "digest",
    ];
    if has_explicit_behavior_requirement(words) {
        return true;
    }
    if words
        .iter()
        .any(|word| TANGIBLE_ROOTS.iter().any(|root| word_has_root(word, root)))
    {
        return true;
    }
    words
        .windows(2)
        .any(|pair| pair[0] == "set" && pair[1] == "up")
}

/// Deterministic classifier deciding whether a requirement statement implies
/// at least one tangible deliverable (code/behavior, tests, requested
/// documentation, assets, configuration/build scripts, schemas/APIs/CLI/UI,
/// or data/log/report artifacts). Metadata/navigation rows, document-meta
/// prose, narrative/lore descriptions, and purely aspirational or experiential
/// outcomes are rejected.
pub fn is_tangible_outcome(statement: &str) -> bool {
    is_tangible_outcome_with_context(statement, false)
}

fn is_tangible_outcome_with_context(statement: &str, known_table_row: bool) -> bool {
    let trimmed = statement.trim();
    if trimmed.is_empty() {
        return false;
    }
    let cleaned = clean_inline_markdown(trimmed);
    if cleaned.is_empty() {
        return false;
    }
    let words = normalized_words(&cleaned);
    if words.is_empty() {
        return false;
    }
    let table_row = known_table_row || is_markdown_table_row(trimmed);
    if is_non_deliverable_table_row_with_context(trimmed, table_row)
        || is_scenario_fragment(trimmed)
    {
        return false;
    }
    if is_navigation_or_metadata_statement(trimmed, &cleaned, &words, table_row) {
        return false;
    }
    let narrative_text = strip_quoted_literals(&cleaned);
    let narrative_words = normalized_words(&narrative_text);
    let normalized = narrative_words.join(" ");
    if is_narrative_or_lore_statement(&normalized, &words) {
        return false;
    }
    if is_aspirational_or_experiential_statement(&cleaned, &words) {
        return false;
    }
    if is_descriptive_definition(&words) || !has_requested_deliverable(&words) {
        return false;
    }
    if has_normative_modal(&words) && has_measurable_constraint(&cleaned, &words) {
        return true;
    }
    has_tangible_term(&words)
}

/// Extracts only tangible-outcome document intents from one source's actual
/// bytes, deterministically renumbering retained intents contiguously per
/// source (`src-XX-i1`, `src-XX-i2`, ...). Tangible filtering is applied before
/// deciding whether preferred atom sets are non-empty, so discarded metadata
/// bullets cannot suppress paragraph fallback.
pub fn extract_tangible_document_intents(
    source_id: &str,
    filename: &str,
    bytes: &[u8],
) -> Result<Vec<DocumentIntent>, PrdError> {
    let extracted = extract_document_text(filename, bytes)?;
    let atoms = atomize_blocks_filtered(&extracted.blocks, |statement, table_row| {
        is_tangible_outcome_with_context(statement, table_row)
    });
    Ok(atoms
        .into_iter()
        .enumerate()
        .map(|(index, (locator, statement))| DocumentIntent {
            id: format!("{source_id}-i{}", index + 1),
            source_id: source_id.to_string(),
            locator,
            statement,
        })
        .collect())
}

/// Version-2 tangible extraction: filters glossary term definitions,
/// RFC-2119/meta-language explanations, and reference-only or metadata table
/// rows before tangible acceptance while retaining concrete implementable
/// requirements (including requirements that cite RFCs or standards).
pub fn extract_tangible_document_intents_v2(
    source_id: &str,
    filename: &str,
    bytes: &[u8],
) -> Result<Vec<DocumentIntent>, PrdError> {
    let extracted = extract_document_text(filename, bytes)?;
    let atoms = atomize_blocks_filtered(&extracted.blocks, |statement, table_row| {
        !is_v2_boilerplate_statement(statement, table_row)
            && is_tangible_outcome_with_context(statement, table_row)
    });
    Ok(atoms
        .into_iter()
        .enumerate()
        .map(|(index, (locator, statement))| DocumentIntent {
            id: format!("{source_id}-i{}", index + 1),
            source_id: source_id.to_string(),
            locator,
            statement,
        })
        .collect())
}

/// Dispatches tangible intent extraction by stored manifest extraction version.
/// Version 1 preserves the legacy extraction behavior exactly; version 2 filters
/// boilerplate definitions and meta-language before tangible acceptance.
pub fn extract_tangible_document_intents_versioned(
    source_id: &str,
    filename: &str,
    bytes: &[u8],
    extraction_version: u32,
) -> Result<Vec<DocumentIntent>, PrdError> {
    match extraction_version {
        1 => extract_tangible_document_intents(source_id, filename, bytes),
        2 => extract_tangible_document_intents_v2(source_id, filename, bytes),
        version => Err(PrdError::Extraction {
            filename: filename.to_string(),
            reason: format!("unsupported PRD extraction version {version}"),
        }),
    }
}

fn table_row_has_requirement_content(statement: &str) -> bool {
    let cells: Vec<String> = table_raw_cells(statement)
        .into_iter()
        .map(|cell| clean_inline_markdown(&cell))
        .filter(|cell| !cell.is_empty())
        .collect();
    if cells.is_empty() {
        return false;
    }
    for cell in &cells {
        if is_separator_cell(cell)
            || is_id_or_data_cell(cell)
            || is_priority_keyword(cell)
            || is_table_header_cell(cell)
        {
            continue;
        }
        let cell_words = normalized_words(cell);
        if cell_words.is_empty() {
            continue;
        }
        if has_normative_modal(&cell_words) || starts_with_explicit_imperative_word(&cell_words) {
            return true;
        }
    }
    false
}

fn word_matches_v2_action_root(word: &str, root: &str) -> bool {
    if word == root {
        return true;
    }
    if root.len() < 3 {
        return false;
    }
    word.strip_prefix(root).is_some_and(|rest| {
        matches!(
            rest,
            "" | "s" | "es" | "d" | "ed" | "e" | "ing" | "y" | "ied" | "ying" | "ure" | "ate"
        )
    })
}

fn matches_v2_explicit_action_word(word: &str) -> bool {
    CONCRETE_EXACT_ACTION_WORDS.contains(&word)
        || CONCRETE_ACTION_ROOTS
            .iter()
            .any(|root| word_matches_v2_action_root(word, root))
        || REQUESTED_CONCRETE_PREDICATE_ROOTS
            .iter()
            .any(|root| word_matches_v2_action_root(word, root))
        || ["follow", "comply", "conform", "honor", "honour", "adhere"]
            .iter()
            .any(|root| word_matches_v2_action_root(word, root))
}

fn starts_with_explicit_imperative_word(words: &[String]) -> bool {
    let first = match words.first().map(String::as_str) {
        Some("please") => words.get(1).map(String::as_str),
        other => other,
    };
    first.is_some_and(matches_v2_explicit_action_word)
}

fn is_v2_requirement_verb(word: &str) -> bool {
    matches_v2_explicit_action_word(word)
        || is_behavior_root_word(word)
        || [
            "follow", "comply", "conform", "honor", "honour", "adhere", "apply", "enforce",
        ]
        .iter()
        .any(|root| word_has_root(word, root))
}

fn has_v2_requirement_signal(words: &[String]) -> bool {
    if starts_with_explicit_imperative_word(words) {
        return true;
    }
    for (index, word) in words.iter().enumerate() {
        if !matches!(
            word.as_str(),
            "must" | "shall" | "should" | "may" | "will" | "required"
        ) {
            continue;
        }
        let mut next = index + 1;
        while let Some(current) = words.get(next) {
            if matches!(
                current.as_str(),
                "not"
                    | "never"
                    | "always"
                    | "also"
                    | "only"
                    | "still"
                    | "properly"
                    | "securely"
                    | "safely"
                    | "automatically"
                    | "correctly"
                    | "consistently"
                    | "immediately"
            ) {
                next += 1;
                continue;
            }
            break;
        }
        if words
            .get(next)
            .is_some_and(|word| is_v2_requirement_verb(word))
        {
            return true;
        }
        while let Some(current) = words.get(next) {
            if matches!(
                current.as_str(),
                "be" | "is"
                    | "are"
                    | "was"
                    | "were"
                    | "have"
                    | "has"
                    | "had"
                    | "do"
                    | "does"
                    | "did"
                    | "remain"
                    | "stay"
                    | "become"
            ) {
                next += 1;
                continue;
            }
            break;
        }
        if words
            .get(next)
            .is_some_and(|word| is_v2_requirement_verb(word))
        {
            return true;
        }
    }
    false
}

/// Splits a `Term: definition` or `Term — definition` statement into its label
/// and definition body, respecting inline-code spans.
fn split_definition_label(text: &str) -> Option<(String, String)> {
    let mut in_code = false;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        match ch {
            '\\' => {
                let _ = chars.next();
            }
            '`' => in_code = !in_code,
            ':' if !in_code => {
                let label = text[..index].trim();
                let rest = text[index + 1..].trim();
                if !label.is_empty() && !rest.is_empty() {
                    return Some((label.to_string(), rest.to_string()));
                }
            }
            '—' | '–' if !in_code => {
                let label = text[..index].trim();
                let rest = text[index + ch.len_utf8()..].trim();
                if !label.is_empty() && !rest.is_empty() {
                    return Some((label.to_string(), rest.to_string()));
                }
            }
            '-' if !in_code => {
                let prev_space = text[..index]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace);
                let next = chars.peek().map(|(_, ch)| *ch);
                let next_space = next.is_some_and(char::is_whitespace);
                if prev_space && next_space {
                    let label = text[..index].trim();
                    let rest = text[index + ch.len_utf8()..].trim();
                    if !label.is_empty() && !rest.is_empty() {
                        return Some((label.to_string(), rest.to_string()));
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn looks_like_term_label(label: &str) -> bool {
    let cleaned = clean_inline_markdown(label)
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '*' | '_' | '[' | ']'))
        .trim()
        .trim_end_matches(['.', ':', ';', '!', '?'])
        .trim()
        .to_string();
    let words = normalized_words(&cleaned);
    !words.is_empty()
        && words.len() <= 6
        && cleaned.chars().count() <= 80
        && cleaned.chars().any(|ch| ch.is_alphabetic())
        && !cleaned.contains(['.', '!', '?', ';'])
        && !words.iter().any(|word| {
            matches!(
                word.as_str(),
                "must" | "shall" | "should" | "may" | "will" | "required"
            )
        })
}

fn looks_like_definition_rest(_rest: &str, rest_words: &[String]) -> bool {
    if rest_words.is_empty() {
        return false;
    }
    if has_normative_modal(rest_words) || starts_with_explicit_imperative_word(rest_words) {
        return false;
    }
    let normalized = rest_words.join(" ");
    let starts_definition = [
        "a ",
        "an ",
        "the ",
        "this ",
        "that ",
        "these ",
        "those ",
        "one ",
        "any ",
        "each ",
        "every ",
        "single ",
        "some ",
        "multiple ",
        "set of ",
        "process of ",
        "act of ",
        "state of ",
        "ability to ",
        "instance of ",
        "sequence of ",
        "collection of ",
        "representation of ",
        "value that ",
        "object that ",
        "component that ",
        "element that ",
        "type of ",
        "kind of ",
        "part of ",
        "unit of ",
        "measure of ",
        "quantity ",
        "change in ",
        "absence of ",
        "presence of ",
        "period of ",
        "duration ",
        "amount of ",
        "number of ",
        "list of ",
        "map of ",
        "array of ",
        "result of ",
        "effect of ",
        "purpose of ",
        "definition of ",
        "situation ",
        "condition where ",
        "condition in which ",
        "status of ",
        "to ",
    ]
    .iter()
    .any(|prefix| normalized.starts_with(prefix));
    if starts_definition {
        return true;
    }
    if rest_words
        .first()
        .is_some_and(|word| word.len() > 4 && word.ends_with("ing"))
    {
        return true;
    }
    let padded = format!(" {normalized} ");
    [
        " is ",
        " are ",
        " was ",
        " were ",
        " refers to ",
        " means ",
        " denotes ",
        " represents ",
        " describes ",
        " defined as ",
        " definition of ",
        " known as ",
        " called ",
    ]
    .iter()
    .any(|marker| padded.contains(marker))
}

fn bold_lead_term_and_rest(statement: &str) -> Option<(String, String)> {
    let (stripped, _) = strip_list_prefix(statement.trim());
    let stripped = stripped.trim();
    for marker in ["**", "__"] {
        if let Some(rest) = stripped.strip_prefix(marker)
            && let Some(end) = rest.find(marker)
        {
            let label = rest[..end]
                .trim()
                .trim_end_matches(['.', ':', ';', '!', '?'])
                .trim();
            let remainder = rest[end + marker.len()..].trim();
            let remainder = remainder
                .trim_start_matches(['.', ':', '-', '—', '–'])
                .trim();
            if !label.is_empty() && !remainder.is_empty() {
                return Some((label.to_string(), remainder.to_string()));
            }
        }
    }
    None
}

fn is_glossary_or_definition_statement(statement: &str, cleaned: &str, words: &[String]) -> bool {
    if words.is_empty() {
        return false;
    }
    let normalized = words.join(" ");
    if !has_normative_modal(words)
        && (normalized == "glossary"
            || normalized.starts_with("glossary ")
            || normalized.starts_with("glossary:")
            || normalized.starts_with("definitions")
            || normalized.starts_with("definition ")
            || normalized.starts_with("definition:")
            || normalized.starts_with("terminology")
            || normalized.starts_with("terms and definitions"))
    {
        return true;
    }
    if let Some((label, rest)) = split_definition_label(cleaned)
        && looks_like_term_label(&label)
        && !has_normative_modal(words)
    {
        let rest_clean = clean_inline_markdown(&rest);
        let rest_words = normalized_words(&rest_clean);
        if looks_like_definition_rest(&rest_clean, &rest_words) {
            return true;
        }
    }
    if let Some((label, rest)) = bold_lead_term_and_rest(statement)
        && looks_like_term_label(&label)
        && !has_normative_modal(words)
    {
        let rest_clean = clean_inline_markdown(&rest);
        let rest_words = normalized_words(&rest_clean);
        if looks_like_definition_rest(&rest_clean, &rest_words) {
            return true;
        }
    }
    if (normalized.starts_with("the term ")
        || normalized.starts_with("a term ")
        || normalized.starts_with("term "))
        && [
            " means ",
            " refers to ",
            " is defined as ",
            " denotes ",
            " describes ",
        ]
        .iter()
        .any(|marker| format!(" {normalized} ").contains(marker))
    {
        return true;
    }
    if !has_normative_modal(words) && normalized.contains(" is defined as ") {
        return true;
    }
    false
}

fn is_reference_or_bibliography_statement(
    statement: &str,
    cleaned: &str,
    words: &[String],
) -> bool {
    if words.is_empty() {
        return false;
    }
    let normalized = words.join(" ");
    if !has_normative_modal(words) && !has_v2_requirement_signal(words) {
        for prefix in [
            "references",
            "reference list",
            "bibliography",
            "works cited",
            "further reading",
            "citations",
            "external references",
            "normative references",
            "informative references",
            "see also",
        ] {
            if normalized == prefix
                || normalized.starts_with(&format!("{prefix} "))
                || normalized.starts_with(&format!("{prefix}:"))
            {
                return true;
            }
        }
    }
    let (without_bullet, _) = strip_list_prefix(statement.trim());
    let without_bullet = without_bullet.trim();
    if without_bullet.starts_with('[') {
        if without_bullet.contains("](") {
            return true;
        }
        if let Some(close) = without_bullet.find(']') {
            let inner = &without_bullet[1..close];
            if !inner.is_empty()
                && inner.len() <= 16
                && inner.chars().all(|ch| ch.is_ascii_alphanumeric())
                && !has_normative_modal(words)
                && !has_v2_requirement_signal(words)
            {
                return true;
            }
        }
    }
    let lower = cleaned.to_ascii_lowercase();
    if (lower.contains("http://") || lower.contains("https://") || lower.contains("doi:"))
        && !has_normative_modal(words)
        && !has_v2_requirement_signal(words)
    {
        return true;
    }
    if (normalized.starts_with("rfc ")
        || normalized.starts_with("bcp ")
        || normalized.starts_with("w3c ")
        || normalized.starts_with("ietf "))
        && !has_normative_modal(words)
        && !has_v2_requirement_signal(words)
    {
        return true;
    }
    false
}

fn is_rfc_or_meta_language_explanation(cleaned: &str, words: &[String]) -> bool {
    if words.is_empty() {
        return false;
    }
    let normalized = words.join(" ");
    let lower = cleaned.to_ascii_lowercase();
    let mentions_keyword_rfc = lower.contains("rfc 2119")
        || lower.contains("rfc2119")
        || lower.contains("rfc 8174")
        || lower.contains("rfc8174")
        || lower.contains("bcp 14")
        || lower.contains("bcp14");
    let mut keyword_kinds: HashSet<&str> = HashSet::new();
    for word in words {
        match word.as_str() {
            "must" => {
                keyword_kinds.insert("must");
            }
            "shall" => {
                keyword_kinds.insert("shall");
            }
            "should" => {
                keyword_kinds.insert("should");
            }
            "may" => {
                keyword_kinds.insert("may");
            }
            "required" => {
                keyword_kinds.insert("required");
            }
            "optional" => {
                keyword_kinds.insert("optional");
            }
            "recommended" => {
                keyword_kinds.insert("recommended");
            }
            _ => {}
        }
    }
    let strong_meta = [
        "key words",
        "key word",
        "normative language",
        "normative keyword",
        "normative keywords",
        "normative terminology",
        "normative terms",
        "requirement levels",
        "requirement level",
        "are to be interpreted",
        "is to be interpreted",
        "interpreted as described",
        "conventions used in this document",
        "following keywords",
        "keyword definitions",
    ]
    .iter()
    .any(|phrase| normalized.contains(phrase) || lower.contains(phrase));
    let weak_meta = [
        "interpreted",
        "interpretation",
        "terminology",
        "conventions",
        "keywords",
        "keyword",
        "normative",
        "means",
        "denote",
        "denotes",
        "indicates",
        "indicate",
        "as described in rfc",
        "as defined in rfc",
        "defined in rfc",
        "described in rfc",
    ]
    .iter()
    .any(|phrase| normalized.contains(phrase) || lower.contains(phrase));
    let keyword_count = keyword_kinds.len();
    let concrete = has_v2_requirement_signal(words);
    if strong_meta && !concrete {
        return true;
    }
    if mentions_keyword_rfc && (keyword_count >= 2 || weak_meta) && !concrete {
        return true;
    }
    if keyword_count >= 2
        && (normalized.contains("this document")
            || normalized.contains("in this document")
            || normalized.contains("requirement")
            || normalized.contains("normative"))
        && weak_meta
        && !concrete
    {
        return true;
    }
    if (normalized.contains("must means")
        || normalized.contains("shall means")
        || normalized.contains("should means")
        || normalized.contains("must indicates")
        || normalized.contains("shall indicates"))
        && !concrete
    {
        return true;
    }
    false
}

fn is_v2_boilerplate_statement(statement: &str, table_row: bool) -> bool {
    let trimmed = statement.trim();
    if trimmed.is_empty() {
        return true;
    }
    let cleaned = clean_inline_markdown(trimmed);
    if cleaned.is_empty() {
        return true;
    }
    let words = normalized_words(&cleaned);
    if words.is_empty() {
        return true;
    }
    let is_table =
        table_row || is_markdown_table_row(trimmed) || cleaned.trim_start().starts_with('|');
    if is_table {
        if !table_row_has_requirement_content(trimmed) {
            return true;
        }
    } else {
        if is_glossary_or_definition_statement(trimmed, &cleaned, &words) {
            return true;
        }
        if is_reference_or_bibliography_statement(trimmed, &cleaned, &words) {
            return true;
        }
    }
    is_rfc_or_meta_language_explanation(&cleaned, &words)
}

fn markdown_links_to_labels(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let Some(open) = rest.find('[') else {
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        // If no closing link marker exists after this bracket, no later bracket
        // can form a link either: append the untouched remainder once and stop.
        let Some(close) = after_open.find("](") else {
            out.push('[');
            out.push_str(after_open);
            return out;
        };
        let label = &after_open[..close];
        let after_url_start = &after_open[close + 2..];
        // No closing URL parenthesis remains anywhere in the suffix, so no link
        // can be completed from here on; append the untouched remainder once.
        let Some(end) = after_url_start.find(')') else {
            out.push('[');
            out.push_str(after_open);
            return out;
        };
        out.push_str(label);
        rest = &after_url_start[end + 1..];
    }
}

fn clean_inline_markdown(text: &str) -> String {
    let linked = markdown_links_to_labels(text);
    let without_markers = linked.replace("**", "").replace("__", "").replace('`', "");
    let unescaped = without_markers.replace("\\|", "|");
    let (stripped, _) = strip_list_prefix(&unescaped);
    normalize_ws(stripped)
}

fn is_priority_keyword(text: &str) -> bool {
    let normalized = normalize_ws(text)
        .trim_matches(|c: char| {
            matches!(
                c,
                '.' | ',' | ';' | ':' | '!' | '?' | '*' | '_' | '`' | '[' | ']' | '(' | ')'
            )
        })
        .to_ascii_uppercase();
    if matches!(
        normalized.as_str(),
        "MUST"
            | "MUST NOT"
            | "SHALL"
            | "SHALL NOT"
            | "SHOULD"
            | "SHOULD NOT"
            | "MAY"
            | "REQUIRED"
            | "OPTIONAL"
            | "WILL"
            | "HIGH"
            | "MEDIUM"
            | "LOW"
    ) {
        return true;
    }
    // Numeric priority codes (P0–P3, and ranges such as `P0-P3`) are priority
    // metadata too: they must not leak into requirement titles or be mistaken
    // for a metadata value to append.
    let parts: Vec<&str> = normalized.split(['-', '–']).map(str::trim).collect();
    !parts.is_empty()
        && parts.iter().all(|part| {
            let mut chars = part.chars();
            matches!(chars.next(), Some('P'))
                && matches!(chars.next(), Some('0'..='3'))
                && chars.next().is_none()
        })
}

/// Splits `statement` on delimiters that occur outside inline-code spans and
/// are not backslash-escaped. Inline-code pipes and clause punctuation are
/// literal text, not delimiters.
fn split_outside_code(statement: &str, is_delimiter: impl Fn(char) -> bool) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut in_code = false;
    let mut chars = statement.char_indices();
    while let Some((index, ch)) = chars.next() {
        match ch {
            '\\' => {
                // Skip the escaped character so `\|`, escaped backticks, and
                // escaped clause punctuation cannot act as delimiters or
                // code-span toggles.
                let _ = chars.next();
            }
            '`' => in_code = !in_code,
            _ if !in_code && is_delimiter(ch) => {
                segments.push(&statement[start..index]);
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    segments.push(&statement[start..]);
    segments
}

/// Splits pipe-delimited row text on unescaped `|` delimiters outside inline-code spans.
fn split_table_pipe_segments(statement: &str) -> Vec<&str> {
    let byte_offsets: Vec<usize> = statement.char_indices().map(|(index, _)| index).collect();
    let mut segments = Vec::new();
    let mut start = 0usize;
    for position in unescaped_pipe_positions(statement) {
        let byte = byte_offsets
            .get(position)
            .copied()
            .unwrap_or(statement.len());
        segments.push(&statement[start..byte]);
        start = byte + 1;
    }
    segments.push(&statement[start..]);
    segments
}

fn is_separator_cell(cell: &str) -> bool {
    let trimmed = cell.trim();
    !trimmed.is_empty()
        && trimmed.contains('-')
        && trimmed.chars().all(|c| matches!(c, '-' | ':' | '=' | ' '))
}

fn is_id_or_data_cell(cell: &str) -> bool {
    let trimmed = cell.trim();
    if trimmed.is_empty() {
        return true;
    }
    if is_separator_cell(trimmed) || is_priority_keyword(trimmed) {
        return true;
    }
    let bracketed = trimmed.starts_with('[') && trimmed.ends_with(']');
    let core = trimmed
        .trim_matches(|c: char| matches!(c, '[' | ']' | '(' | ')' | '{' | '}' | '<' | '>'))
        .trim();
    if core.is_empty() {
        return true;
    }
    let lower = core.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "id" | "priority" | "no" | "number" | "#" | "ref"
    ) {
        return true;
    }
    let numericish = core.chars().all(|c| {
        c.is_ascii_digit()
            || matches!(
                c,
                '.' | ',' | '%' | '+' | '-' | ':' | '/' | '#' | 'x' | 'X' | 'e' | 'E'
            )
    }) && core.chars().any(|c| c.is_ascii_digit());
    if numericish {
        return true;
    }
    let has_whitespace = core.chars().any(char::is_whitespace);
    if !has_whitespace {
        let token_chars_ok = core.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '#' | ':' | '\\')
        });
        let has_digit = core.chars().any(|c| c.is_ascii_digit());
        if token_chars_ok && has_digit {
            return true;
        }
        if bracketed && core.chars().count() <= 8 {
            return true;
        }
        if core.chars().all(|c| c.is_ascii_hexdigit())
            && core.chars().count() >= 4
            && !core.chars().any(|c| c.is_ascii_lowercase())
        {
            return true;
        }
    }
    false
}

fn is_meaningful_title(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty()
        && !is_priority_keyword(trimmed)
        && !is_id_or_data_cell(trimmed)
        && trimmed.chars().any(char::is_alphabetic)
}

fn word_spans(text: &str) -> Vec<(usize, usize, &str)> {
    let mut spans = Vec::new();
    let mut start = None;
    for (index, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if let Some(begin) = start.take() {
                spans.push((begin, index, &text[begin..index]));
            }
        } else if start.is_none() {
            start = Some(index);
        }
    }
    if let Some(begin) = start {
        spans.push((begin, text.len(), &text[begin..]));
    }
    spans
}

fn alphabetic_word(word: &str) -> &str {
    word.trim_matches(|c: char| !c.is_ascii_alphanumeric())
}

fn remove_normative_prefix(text: &str) -> String {
    let trimmed = text.trim();
    let spans = word_spans(trimmed);
    for index in 1..spans.len() {
        let word = alphabetic_word(spans[index].2);
        let upper = word.to_ascii_uppercase();
        let is_not_following = index + 1 < spans.len()
            && alphabetic_word(spans[index + 1].2).eq_ignore_ascii_case("NOT");
        if !matches!(
            upper.as_str(),
            "MUST" | "SHALL" | "SHOULD" | "MAY" | "WILL" | "REQUIRED"
        ) {
            continue;
        }
        let modal_end = if is_not_following { index + 1 } else { index };
        let prefix_last = alphabetic_word(spans[index - 1].2).to_ascii_lowercase();
        if matches!(prefix_last.as_str(), "a" | "an" | "the") {
            continue;
        }
        if index > 8 {
            continue;
        }
        let prefix_has_sentence_end = spans[..index].iter().any(|(_, _, word)| {
            let word = word.trim();
            word.ends_with('.') || word.ends_with('!') || word.ends_with('?') || word.ends_with(';')
        });
        if prefix_has_sentence_end {
            continue;
        }
        let mut rest = trimmed[spans[modal_end].1..].trim_start();
        rest = rest
            .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '-' | '—' | '–'));
        if rest.is_empty() {
            return trimmed.to_string();
        }
        if is_not_following {
            return format!("Not {rest}");
        }
        return rest.to_string();
    }
    trimmed.to_string()
}

fn bold_lead_summary(statement: &str) -> Option<String> {
    let (stripped, _) = strip_list_prefix(statement.trim());
    for marker in ["**", "__"] {
        if let Some(rest) = stripped.strip_prefix(marker)
            && let Some(end) = rest.find(marker)
        {
            let inner = &rest[..end];
            let remainder = &rest[end + marker.len()..];
            let cleaned = remove_normative_prefix(&clean_inline_markdown(inner));
            let standalone =
                remainder.trim().is_empty() || inner.trim_end().ends_with(['.', '!', '?', '…']);
            if standalone && is_meaningful_title(&cleaned) {
                return Some(cleaned);
            }
        }
    }
    None
}

fn strip_trailing_punctuation(text: &str) -> String {
    let mut title = text.trim().to_string();
    loop {
        let trimmed = title.trim_end();
        if let Some(head) = trimmed.strip_suffix("...") {
            let head = head.trim_end();
            if !head.is_empty() {
                return format!("{head}…");
            }
        }
        let Some(last) = trimmed.chars().last() else {
            return String::new();
        };
        if last == '…' {
            return trimmed.to_string();
        }
        if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '—' | '–' | '-') {
            title = trimmed[..trimmed.len() - last.len_utf8()]
                .trim_end()
                .to_string();
            continue;
        }
        return trimmed.to_string();
    }
}

fn leading_phase_label_number(text: &str) -> Option<u32> {
    let normalized = classification_text(text);
    let tokens: Vec<&str> = normalized.split_whitespace().collect();
    let mut start = 0usize;
    if tokens
        .first()
        .is_some_and(|token| matches!(*token, "implementation" | "delivery" | "rollout"))
    {
        start = 1;
    }
    let token = tokens.get(start).copied()?;
    let labels = ["phase", "step", "milestone"];
    let candidate = if labels.contains(&token) {
        tokens.get(start + 1).copied()
    } else {
        labels.iter().find_map(|label| {
            token
                .strip_prefix(label)
                .filter(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
        })
    }?;
    if candidate.is_empty() || !candidate.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    candidate.parse::<u32>().ok()
}

fn is_explicit_phase_label(text: &str) -> bool {
    let normalized = classification_text(text);
    let tokens: Vec<&str> = normalized.split_whitespace().collect();
    let mut start = 0usize;
    if tokens
        .first()
        .is_some_and(|token| matches!(*token, "implementation" | "delivery" | "rollout"))
    {
        start = 1;
    }
    let remaining = &tokens[start..];
    if remaining.len() == 2 {
        return matches!(remaining[0], "phase" | "step" | "milestone")
            && !remaining[1].is_empty()
            && remaining[1].chars().all(|c| c.is_ascii_digit());
    }
    if remaining.len() == 1 {
        let token = remaining[0];
        return ["phase", "step", "milestone"].iter().any(|label| {
            token
                .strip_prefix(label)
                .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
        });
    }
    false
}

fn cut_clause(text: &str, include_colon: bool) -> String {
    let title = text.trim();
    let mut separators: Vec<&str> = vec![". ", "; ", " — ", " - "];
    if include_colon {
        separators.push(": ");
    }
    let mut earliest: Option<usize> = None;
    for separator in separators {
        let mut search_from = 0usize;
        while let Some(relative) = title[search_from..].find(separator) {
            let position = search_from + relative;
            let head = title[..position].trim();
            if separator == ": " && is_explicit_phase_label(head) {
                search_from = position + separator.len();
                continue;
            }
            if head.chars().count() >= 12 && is_meaningful_title(head) {
                earliest = Some(match earliest {
                    Some(current) => current.min(position),
                    None => position,
                });
            }
            break;
        }
    }
    match earliest {
        Some(position) => title[..position].trim().to_string(),
        None => title.to_string(),
    }
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) if first.is_lowercase() => {
            let mut out = first.to_uppercase().to_string();
            out.extend(chars);
            out
        }
        _ => text.to_string(),
    }
}

fn finalize_title(text: &str) -> String {
    let mut title = strip_trailing_punctuation(&normalize_ws(text));
    if title.is_empty() {
        return title;
    }
    if title.chars().count() > 72 {
        let mut cut = String::new();
        for word in title.split_whitespace() {
            let candidate_len =
                cut.chars().count() + if cut.is_empty() { 0 } else { 1 } + word.chars().count();
            if candidate_len > 71 {
                break;
            }
            if !cut.is_empty() {
                cut.push(' ');
            }
            cut.push_str(word);
        }
        let mut cut = if cut.is_empty() {
            title.chars().take(71).collect::<String>()
        } else {
            cut
        };
        cut = strip_trailing_punctuation(&cut);
        if cut.is_empty() {
            cut = strip_trailing_punctuation(&title.chars().take(71).collect::<String>());
        }
        title = format!("{cut}…");
    }
    capitalize_first(&title)
}

fn is_header_label(cell: &str) -> bool {
    let normalized = cell
        .trim()
        .trim_end_matches(':')
        .trim()
        .to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "field"
            | "value"
            | "name"
            | "title"
            | "description"
            | "requirement"
            | "status"
            | "phase"
            | "step"
            | "milestone"
            | "item"
            | "detail"
            | "details"
            | "owner"
            | "category"
            | "type"
            | "notes"
            | "acceptance"
            | "criteria"
            | "rationale"
            | "scope"
            | "document title"
            | "doc title"
            | "summary"
            | "reference"
    )
}

fn is_short_key(cell: &str) -> bool {
    let trimmed = cell.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 40 {
        return false;
    }
    if trimmed.ends_with('.') || trimmed.ends_with('!') || trimmed.ends_with('?') {
        return false;
    }
    trimmed.split_whitespace().count() <= 4
        && !is_id_or_data_cell(trimmed)
        && !is_priority_keyword(trimmed)
}

/// Selects the requirement subject cell from a Markdown table row. Id, data,
/// separator, priority, and acceptance-labelled cells are excluded. When the
/// priority/modal lives in its own cell, the earlier substantive requirement
/// cell wins so a trailing acceptance column (even normative test text) cannot
/// override the subject. Without a separate priority cell, the first
/// normative requirement cell wins, falling back to the first substantive cell.
fn select_requirement_subject_cell<'a>(raw_cells: &[&'a str]) -> Option<&'a str> {
    let has_separate_priority = raw_cells.iter().any(|cell| {
        let trimmed = cell.trim();
        !trimmed.is_empty() && (is_priority_cell(trimmed) || is_priority_keyword(trimmed))
    });
    let candidates: Vec<&'a str> = raw_cells
        .iter()
        .copied()
        .filter(|cell| {
            let trimmed = cell.trim();
            !trimmed.is_empty()
                && !is_separator_cell(trimmed)
                && !is_table_separator(trimmed)
                && !is_id_cell(trimmed)
                && !is_id_or_data_cell(trimmed)
                && !is_priority_cell(trimmed)
                && !is_priority_keyword(trimmed)
                && !is_acceptance_cell(trimmed)
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    if has_separate_priority {
        return candidates
            .into_iter()
            .find(|cell| is_meaningful_title(cell));
    }
    if let Some(modal_subject) = candidates
        .iter()
        .copied()
        .find(|cell| cell_has_modal(cell) && is_meaningful_title(cell))
    {
        return Some(modal_subject);
    }
    candidates
        .into_iter()
        .find(|cell| is_meaningful_title(cell))
}

fn table_row_title(statement: &str) -> Option<String> {
    if !is_markdown_table_row(statement) {
        return None;
    }
    let raw_cells: Vec<String> = split_table_pipe_segments(statement.trim())
        .into_iter()
        .map(clean_inline_markdown)
        .filter(|cell| !cell.is_empty())
        .collect();
    if raw_cells.is_empty() {
        return None;
    }
    // Requirement rows carry an id, priority, or normative modal alongside the
    // requirement subject. Derive the title from that subject cell instead of
    // joining every remaining cell as metadata, so an unlabelled trailing
    // acceptance column (`Test plan and traceability matrix`) cannot leak into
    // the stored title.
    let requirement_row = raw_cells.first().is_some_and(|cell| is_id_cell(cell))
        || raw_cells.iter().any(|cell| {
            is_priority_cell(cell) || is_priority_keyword(cell) || cell_has_modal(cell)
        });
    if requirement_row {
        let raw_refs: Vec<&str> = raw_cells.iter().map(String::as_str).collect();
        if let Some(subject) = select_requirement_subject_cell(&raw_refs) {
            let cleaned = remove_normative_prefix(subject);
            if is_meaningful_title(&cleaned) {
                return Some(cut_clause(&cleaned, true));
            }
        }
    }
    let cells: Vec<String> = raw_cells
        .into_iter()
        .filter(|cell| {
            !is_separator_cell(cell) && !is_id_or_data_cell(cell) && !is_acceptance_cell(cell)
        })
        .map(|cell| remove_normative_prefix(&cell))
        .filter(|cell| is_meaningful_title(cell))
        .collect();
    if cells.is_empty() {
        return None;
    }
    if cells.len() == 1 {
        // A key/value metadata row can carry a numeric or date-like value
        // (`Document version | 1.2`, `Date | 2026-12-31`) that the data-cell
        // filter drops from `cells`; keep it in the title when the key is the
        // row's first meaningful cell.
        let raw_meaningful: Vec<&str> = split_table_pipe_segments(statement.trim())
            .into_iter()
            .map(str::trim)
            .filter(|cell| !cell.is_empty() && !is_separator_cell(cell))
            .collect();
        if let [key_raw, value_raw, ..] = raw_meaningful.as_slice() {
            let key_cell = clean_inline_markdown(key_raw);
            // Preserve a numeric/date-like second cell only for actual
            // metadata rows. A requirement row whose priority or ID cell was
            // discarded (`| The system SHALL accept uploads. | P0 |`) must not
            // re-append that discarded cell to the summarized title.
            let key = remove_normative_prefix(&key_cell);
            // Acceptance-only metadata rows (`| Acceptance criteria | test plan |`)
            // must not title the acceptance value; acceptance-labelled cells
            // were already filtered from `cells` above.
            if is_acceptance_cell(&key_cell)
                && !key_cell.contains(':')
                && !key_cell.contains('-')
                && !key_cell.contains('—')
                && !key_cell.contains('–')
            {
                return None;
            }
            let metadata_key =
                (is_header_label(&key_cell) || is_short_key(&key_cell)) && key == key_cell;
            if metadata_key
                && is_meaningful_title(&key)
                && !is_id_or_data_cell(&key)
                && !is_acceptance_cell(&key_cell)
            {
                let value = clean_inline_markdown(value_raw);
                if !value.is_empty()
                    && !is_priority_keyword(&value)
                    && !is_separator_cell(&value)
                    && !is_acceptance_cell(&value)
                    && value != strip_trailing_punctuation(&key)
                {
                    return Some(format!(
                        "{}: {}",
                        strip_trailing_punctuation(&key),
                        cut_clause(&value, true)
                    ));
                }
            }
        }
        return Some(cut_clause(&cells[0], true));
    }
    let first = cells[0].trim();
    let second = cells[1].trim();
    if is_header_label(first) || is_short_key(first) {
        let key = strip_trailing_punctuation(first);
        let value = cut_clause(second, true);
        if !key.is_empty() && !value.is_empty() {
            return Some(format!("{key}: {value}"));
        }
    }
    Some(cut_clause(first, true))
}

fn make_title(statement: &str, index: usize) -> String {
    let trimmed = statement.trim();
    if trimmed.is_empty() {
        return format!("Idea {}", index + 1);
    }
    if let Some(bold) = bold_lead_summary(trimmed) {
        let finalized = finalize_title(&bold);
        if !finalized.is_empty() {
            return finalized;
        }
    }
    let (stripped, _) = strip_list_prefix(trimmed);
    let title = if is_markdown_table_row(stripped) {
        table_row_title(stripped).and_then(|title| {
            let finalized = finalize_title(&title);
            (!finalized.is_empty()).then_some(finalized)
        })
    } else {
        let cleaned = clean_inline_markdown(stripped);
        let prose = remove_normative_prefix(&cleaned);
        let cut = cut_clause(&prose, true);
        let finalized = finalize_title(&cut);
        (!finalized.is_empty()).then_some(finalized)
    };
    title.unwrap_or_else(|| format!("Idea {}", index + 1))
}

fn classification_text(statement: &str) -> String {
    let cleaned = if is_markdown_table_row(statement) {
        split_table_pipe_segments(statement.trim())
            .into_iter()
            .map(str::trim)
            .map(clean_inline_markdown)
            .filter(|cell| {
                !cell.is_empty() && !is_separator_cell(cell) && !is_id_or_data_cell(cell)
            })
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        clean_inline_markdown(statement)
    };
    cleaned
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn phase_sort_key(statement: &str) -> Option<u32> {
    // A phase marker is an explicit leading label on a clause or table cell
    // (`Phase 2: ...`, `| REQ-1 | Step 1: ... |`), never an incidental mention
    // like `scatter phase 1 timer` or `gameplay step 181` mid-sentence. Pipes
    // and clause punctuation inside inline-code spans are literal content, not
    // clause boundaries.
    for segment in split_outside_code(statement, |ch| {
        matches!(ch, '|' | ';' | '.' | '!' | '?' | '\n')
    }) {
        let cleaned = clean_inline_markdown(segment);
        if let Some(number) = leading_phase_label_number(&cleaned) {
            return Some(number);
        }
    }
    None
}

/// Work stage inferred for a candidate title: foundation and legal
/// constraints come first, then core mechanics, then presentation/content,
/// platform delivery, verification, and documentation. The stage is evaluated
/// deterministically from the requirement title with whole-word phrase
/// matches and a minimum evidence score; statements with no strong stage
/// signal stay in the core stage and preserve source order.
pub const WORK_STAGE_FOUNDATION: &str = "foundation";
pub const WORK_STAGE_CORE: &str = "core";
pub const WORK_STAGE_EXPERIENCE: &str = "experience";
pub const WORK_STAGE_DELIVERY: &str = "delivery";
pub const WORK_STAGE_VERIFICATION: &str = "verification";
pub const WORK_STAGE_DOCUMENTATION: &str = "documentation";

const MIN_STAGE_SCORE: u32 = 2;

/// Evaluated work order for one idea candidate in a discovery manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdeaWorkOrder {
    pub idea_id: String,
    /// 1-based rank in the evaluated work order.
    pub rank: u32,
    pub phase: Option<u32>,
    /// One of `foundation`, `core`, `experience`, `delivery`, `verification`,
    /// `documentation`.
    pub stage: String,
    pub rationale: String,
}

type StageLexicon = &'static [(&'static str, u32)];

const STAGE_LEXICONS: [(u8, &str, StageLexicon); 6] = [
    (
        0,
        WORK_STAGE_FOUNDATION,
        &[
            ("scaffold", 4),
            ("scaffolding", 4),
            ("toolchain", 4),
            ("workspace", 3),
            ("repository", 3),
            ("bootstrap", 4),
            ("build system", 4),
            ("build systems", 4),
            ("build pipeline", 4),
            ("build toolchain", 4),
            ("build toolchains", 4),
            ("build configuration", 4),
            ("build configurations", 4),
            ("build environment", 4),
            ("build environments", 4),
            ("build script", 4),
            ("build scripts", 4),
            ("build tooling", 4),
            ("build setup", 4),
            ("build infrastructure", 4),
            ("asset pipeline", 4),
            ("data model", 4),
            ("canonical data tables", 4),
            ("data table", 3),
            ("data tables", 3),
            ("schema", 3),
            ("shared core library", 4),
            ("core library", 3),
            ("parsing", 3),
            ("extraction", 3),
            ("implemented in rust", 4),
            ("rust codebase", 3),
            ("foundation", 4),
            ("setup", 3),
            ("environment", 2),
            ("legal gate", 5),
            ("legal notices", 5),
            ("legal notice", 5),
            ("reviewed by legal", 5),
            ("legal checklist", 5),
            ("legal review", 5),
            ("legal approval", 5),
            ("intellectual property", 5),
            ("provenance", 5),
            ("license clean", 4),
            ("licensed originals", 5),
            ("until licensed", 4),
            ("rom dumps", 5),
            ("rom data", 5),
            ("roms", 3),
            ("rom loading", 4),
            ("privacy", 4),
            ("personal data", 4),
            ("consent", 3),
            ("compliance", 3),
            ("telemetry", 3),
        ],
    ),
    (
        1,
        WORK_STAGE_CORE,
        &[
            ("game loop", 4),
            ("state machine", 4),
            ("game flow", 3),
            ("tick", 3),
            ("ticks", 3),
            ("fixed step", 3),
            ("simulation", 3),
            ("simulate", 3),
            ("gameplay", 3),
            ("movement", 3),
            ("move", 2),
            ("motion", 2),
            ("collision", 3),
            ("physics", 3),
            ("rules", 2),
            ("rule", 2),
            ("scoring", 3),
            ("score", 2),
            ("lives", 2),
            ("levels", 2),
            ("level", 2),
            ("maze", 3),
            ("ghost", 2),
            ("ghosts", 2),
            ("ai", 2),
            ("pathfinding", 3),
            ("spawn", 2),
            ("timer", 2),
            ("timing", 2),
            ("input", 2),
            ("controls", 2),
            ("player", 2),
            ("players", 2),
            ("credits", 2),
            ("credit", 2),
            ("coin", 2),
            ("coins", 2),
            ("fruit", 2),
            ("pellet", 2),
            ("pellets", 2),
            ("energizer", 2),
            ("frightened", 2),
            ("fright", 2),
            ("chase", 2),
            ("scatter", 2),
            ("elroy", 2),
            ("death", 2),
            ("revive", 2),
            ("keyboard", 2),
            ("joystick", 2),
            ("buttons", 2),
            ("mode", 2),
            ("modes", 2),
            ("pause", 2),
            ("progression", 2),
            ("deterministic", 2),
            ("prng", 2),
            ("random", 2),
            ("behavior", 2),
            ("behaviour", 2),
            ("engine", 2),
            ("logic", 2),
            ("algorithm", 2),
            ("state", 1),
            ("actor", 2),
            ("actors", 2),
            ("speed", 2),
            ("direction", 2),
            ("directional", 2),
            ("turn", 2),
            ("turns", 2),
            ("turning", 2),
            ("house", 2),
            ("sprite", 1),
            ("display", 1),
            ("audio", 1),
            ("sound", 1),
        ],
    ),
    (
        2,
        WORK_STAGE_EXPERIENCE,
        &[
            ("render", 4),
            ("rendering", 4),
            ("visual", 4),
            ("sprite", 4),
            ("sprites", 4),
            ("palette", 4),
            ("palettes", 4),
            ("audio", 4),
            ("sound", 4),
            ("sounds", 4),
            ("music", 4),
            ("art", 4),
            ("artwork", 4),
            ("placeholder", 3),
            ("font", 3),
            ("fonts", 3),
            ("hud", 4),
            ("overlay", 3),
            ("overlays", 3),
            ("crt", 4),
            ("shader", 4),
            ("canvas", 4),
            ("presentation", 4),
            ("ui", 3),
            ("user interface", 4),
            ("dashboard", 3),
            ("theme", 3),
            ("tileset", 4),
            ("tile art", 4),
            ("bezel", 4),
            ("portrait", 4),
            ("scaling", 4),
            ("options flow", 4),
            ("operator settings", 4),
            ("dip switch", 4),
            ("dip switches", 4),
            ("service mode", 4),
            ("configuration", 2),
            ("draw order", 4),
            ("color prom", 4),
            ("framebuffer", 4),
            ("pixel aspect", 4),
            ("logical canvas", 4),
            ("sprite art", 4),
            ("audio cue", 4),
            ("audio cues", 4),
            ("display", 2),
        ],
    ),
    (
        3,
        WORK_STAGE_DELIVERY,
        &[
            ("webassembly", 5),
            ("wasm", 5),
            ("waka host", 5),
            ("lan", 5),
            ("host binary", 5),
            ("host machine", 4),
            ("host role", 4),
            ("host", 3),
            ("http", 4),
            ("cross platform", 5),
            ("linux", 4),
            ("macos", 4),
            ("windows", 4),
            ("deployment", 5),
            ("deploy", 4),
            ("desktop shell", 5),
            ("native desktop", 5),
            ("concurrent browser clients", 5),
            ("latency", 4),
            ("load time", 4),
            ("embedded read only asset", 5),
            ("static application server", 5),
            ("allowlisted embedded", 5),
            ("rust workspace", 4),
            ("pinned toolchain", 4),
            ("reproducible build", 4),
            ("artifact hash", 4),
            ("serve", 2),
            ("serves", 2),
            ("serving", 3),
            ("server", 2),
            ("browser", 3),
            ("browsers", 3),
            ("network", 3),
            ("networking", 3),
            ("web app", 4),
            ("web bundle", 4),
            ("executable", 3),
            ("wasi", 4),
            ("wasm32", 4),
            ("compatibility", 3),
            ("performance", 3),
            ("availability", 3),
            ("portability", 3),
            ("delivery", 4),
            ("scalability", 3),
            ("concurrent", 3),
            ("install", 2),
            ("packaging", 4),
            ("package", 2),
            ("distribution", 3),
        ],
    ),
    (
        4,
        WORK_STAGE_VERIFICATION,
        &[
            ("test plan", 5),
            ("test plans", 5),
            ("test suite", 5),
            ("test suites", 5),
            ("test case", 5),
            ("test cases", 5),
            ("test fixture", 5),
            ("test fixtures", 5),
            ("test harness", 5),
            ("test matrix", 5),
            ("test manifest", 5),
            ("test coverage", 5),
            ("test row", 5),
            ("acceptance criteria", 5),
            ("acceptance test", 5),
            ("acceptance tests", 5),
            ("acceptance scenario", 5),
            ("acceptance scenarios", 5),
            ("traceability matrix", 5),
            ("golden trace", 5),
            ("golden traces", 5),
            ("automated golden", 5),
            ("global test rules", 5),
            ("manual test", 5),
            ("qa plan", 5),
            ("qa test", 5),
            ("must be tested", 5),
            ("shall be tested", 5),
            ("verified against", 5),
            ("validation plan", 4),
            ("verification plan", 4),
            ("passing tests", 4),
            ("traceability", 4),
            ("verification", 3),
            ("verify", 3),
            ("tests", 3),
            ("testing", 3),
            ("assert", 3),
            ("acceptance", 3),
            ("qa", 3),
            ("test", 1),
            ("coverage", 2),
        ],
    ),
    (
        5,
        WORK_STAGE_DOCUMENTATION,
        &[
            ("documentation", 5),
            ("docs", 4),
            ("readme", 5),
            ("glossary", 5),
            ("appendix", 4),
            ("appendices", 4),
            ("user guide", 5),
            ("developer guide", 5),
            ("release notes", 4),
            ("source register", 4),
            ("reference document", 4),
            ("bibliography", 4),
            ("changelog", 4),
            ("table of contents", 5),
            ("open questions", 4),
            ("document every", 4),
            ("documenting", 3),
            ("document", 2),
            ("guide", 3),
        ],
    ),
];

fn phrase_in_tokens(tokens: &[&str], phrase: &str) -> bool {
    let words: Vec<&str> = phrase.split_whitespace().collect();
    if words.is_empty() || words.len() > tokens.len() {
        return false;
    }
    tokens
        .windows(words.len())
        .any(|window| window == words.as_slice())
}

fn is_table_separator(cell: &str) -> bool {
    !cell.is_empty()
        && cell
            .chars()
            .all(|ch| ch == '-' || ch == ':' || ch == '|' || ch == ' ')
        && cell.contains('-')
}

fn is_id_cell(cell: &str) -> bool {
    !cell.is_empty()
        && !cell.contains(char::is_whitespace)
        && cell
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        && cell.chars().any(|ch| ch.is_ascii_digit())
        && cell.chars().any(|ch| ch.is_ascii_alphabetic())
        && cell.len() <= 24
}

fn is_priority_cell(cell: &str) -> bool {
    matches!(
        cell.trim().trim_matches(|ch| ch == '[' || ch == ']'),
        "MUST"
            | "MUST NOT"
            | "SHALL"
            | "SHALL NOT"
            | "SHOULD"
            | "SHOULD NOT"
            | "MAY"
            | "OPTIONAL"
            | "REQUIRED"
    )
}

fn cell_has_modal(cell: &str) -> bool {
    cell.split_whitespace()
        .map(|word| word.trim_matches(|ch: char| !ch.is_ascii_alphabetic()))
        .any(|word| {
            matches!(
                word,
                "MUST" | "SHALL" | "SHOULD" | "MAY" | "MUSTNOT" | "SHALLNOT" | "SHOULDNOT"
            )
        })
}

/// The requirement cell of a Markdown table row (excluding id, priority, and
/// acceptance columns) or the raw statement for prose/list intents. Used only
/// to recover the subject of a statement for deterministic stage evaluation;
/// acceptance criteria and incidental cross-references are not classification
/// evidence.
fn requirement_body(statement: &str) -> String {
    let trimmed = statement.trim();
    if !trimmed.contains('|') {
        return trimmed.to_string();
    }
    let raw_cells: Vec<String> = split_table_pipe_segments(trimmed)
        .into_iter()
        .map(clean_inline_markdown)
        .filter(|cell| !cell.is_empty())
        .collect();
    let raw_refs: Vec<&str> = raw_cells.iter().map(String::as_str).collect();
    match select_requirement_subject_cell(&raw_refs) {
        Some(subject) => subject.to_string(),
        None => trimmed.to_string(),
    }
}

/// Acceptance-artifact phrases that label an acceptance column even without an
/// explicit `Acceptance:` prefix (for example `Test plan and traceability
/// matrix`). Used only to derive classification evidence from a title; stored
/// titles, ids, manifests, and proof inputs are never rewritten.
const ACCEPTANCE_TITLE_PHRASES: &[&str] = &[
    "acceptance criteria",
    "acceptance criterion",
    "acceptance test",
    "acceptance tests",
    "acceptance scenario",
    "acceptance scenarios",
    "test plan",
    "test plans",
    "test suite",
    "test suites",
    "test case",
    "test cases",
    "test fixture",
    "test fixtures",
    "test harness",
    "test matrix",
    "test manifest",
    "test coverage",
    "traceability matrix",
    "traceability",
    "golden trace",
    "golden traces",
    "qa plan",
    "validation plan",
    "verification plan",
];

/// Cleans a stored title for stage classification only, removing labelled
/// acceptance text (`Acceptance: ...`, `(acceptance: ...)`,
/// `Acceptance criteria ...`) and acceptance-artifact clauses (`Test plan and
/// traceability matrix`). The original title text is never modified.
fn title_classification_subject(title: &str) -> String {
    let cleaned = clean_inline_markdown(title);
    let chars: Vec<(usize, char)> = cleaned.char_indices().collect();
    let mut tokens: Vec<(usize, usize, String)> = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index].1.is_ascii_alphanumeric() {
            let start = chars[index].0;
            let mut word = String::new();
            let mut end_index = index;
            while end_index < chars.len() && chars[end_index].1.is_ascii_alphanumeric() {
                word.push(chars[end_index].1.to_ascii_lowercase());
                end_index += 1;
            }
            let end = chars
                .get(end_index)
                .map(|(byte, _)| *byte)
                .unwrap_or(cleaned.len());
            tokens.push((start, end, word));
            index = end_index;
        } else {
            index += 1;
        }
    }
    let words: Vec<&str> = tokens.iter().map(|(_, _, word)| word.as_str()).collect();
    let mut cut: Option<usize> = None;
    let mut consider = |position: usize| {
        cut = Some(cut.map_or(position, |current| current.min(position)));
    };
    for (index, word) in words.iter().enumerate() {
        if matches!(*word, "acceptance" | "criteria") {
            let next_start = tokens
                .get(index + 1)
                .map(|(start, _, _)| *start)
                .unwrap_or(cleaned.len());
            let between = &cleaned[tokens[index].1..next_start];
            let labelled = between
                .chars()
                .any(|ch| matches!(ch, ':' | '-' | '—' | '–'))
                || tokens.get(index + 1).is_none()
                || (*word == "acceptance"
                    && tokens.get(index + 1).is_some_and(|(_, _, next)| {
                        matches!(
                            next.as_str(),
                            "criteria" | "criterion" | "test" | "tests" | "scenario" | "scenarios"
                        )
                    }));
            if labelled {
                consider(tokens[index].0);
            }
        }
    }
    for phrase in ACCEPTANCE_TITLE_PHRASES {
        let phrase_words: Vec<&str> = phrase.split_whitespace().collect();
        let len = phrase_words.len();
        if len == 0 || len > words.len() {
            continue;
        }
        for start in 0..=words.len() - len {
            if words[start..start + len] == phrase_words[..] {
                consider(tokens[start].0);
            }
        }
    }
    match cut {
        Some(position) => cleaned[..position].trim().to_string(),
        None => cleaned,
    }
}

fn ascii_word_tokens(cleaned: &str) -> Vec<(usize, usize, String)> {
    let chars: Vec<(usize, char)> = cleaned.char_indices().collect();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index].1.is_ascii_alphanumeric() {
            let start = chars[index].0;
            let mut word = String::new();
            let mut end_index = index;
            while end_index < chars.len() && chars[end_index].1.is_ascii_alphanumeric() {
                word.push(chars[end_index].1.to_ascii_lowercase());
                end_index += 1;
            }
            let end = chars
                .get(end_index)
                .map(|(byte, _)| *byte)
                .unwrap_or(cleaned.len());
            tokens.push((start, end, word));
            index = end_index;
        } else {
            index += 1;
        }
    }
    tokens
}

/// Returns true when the text from `label_end` onward contains only the
/// trailing acceptance clause (allowing a closing parenthesis and trailing
/// punctuation), not another substantive requirement clause.
fn tail_is_only_acceptance_clause(cleaned: &str, label_end: usize) -> bool {
    let tail = &cleaned[label_end..];
    let chars: Vec<(usize, char)> = tail.char_indices().collect();
    for (position, &(_, ch)) in chars.iter().enumerate() {
        if matches!(ch, ';' | '.' | '!' | '?' | '\n') {
            let mut next = position + 1;
            while next < chars.len()
                && (chars[next].1.is_whitespace() || matches!(chars[next].1, ')' | ']'))
            {
                next += 1;
            }
            if next < chars.len() && chars[next].1.is_alphabetic() {
                return false;
            }
        }
        if matches!(ch, ')' | ']') {
            let mut next = position + 1;
            while next < chars.len() && chars[next].1.is_whitespace() {
                next += 1;
            }
            if next < chars.len() && chars[next].1.is_alphanumeric() {
                return false;
            }
        }
    }
    true
}

/// Finds the start of a trailing labelled acceptance clause such as
/// `; Acceptance: ...`, `Acceptance criteria: ...`, or a parenthetical
/// `(acceptance: ...)` equivalent.
fn trailing_labelled_acceptance_start(cleaned: &str) -> Option<usize> {
    let tokens = ascii_word_tokens(cleaned);
    let words: Vec<&str> = tokens.iter().map(|(_, _, word)| word.as_str()).collect();
    for index in 0..words.len() {
        let word = words[index];
        if !matches!(word, "acceptance" | "criteria") {
            continue;
        }
        let mut label_end_index = index;
        if word == "acceptance"
            && let Some(next) = words.get(index + 1)
            && matches!(
                *next,
                "criteria" | "criterion" | "test" | "tests" | "scenario" | "scenarios"
            )
        {
            let between = &cleaned[tokens[index].1..tokens[index + 1].0];
            if between.trim().is_empty() {
                label_end_index = index + 1;
            }
        }
        let label_end = tokens[label_end_index].1;
        let next_start = tokens
            .get(label_end_index + 1)
            .map(|(start, _, _)| *start)
            .unwrap_or(cleaned.len());
        let between = &cleaned[label_end..next_start];
        let labelled = between
            .chars()
            .any(|ch| matches!(ch, ':' | '-' | '—' | '–'))
            || tokens.get(label_end_index + 1).is_none();
        if !labelled {
            continue;
        }
        let start = tokens[index].0;
        let prefix = cleaned[..start].trim_end();
        let boundary_ok = prefix.is_empty()
            || prefix.chars().last().is_some_and(|ch| {
                matches!(ch, ';' | '.' | ',' | '(' | '[' | ':' | '—' | '–' | '-')
            });
        if !boundary_ok {
            continue;
        }
        if !tail_is_only_acceptance_clause(cleaned, label_end) {
            continue;
        }
        return Some(start);
    }
    None
}

/// Excludes trailing labelled acceptance clauses from classification body
/// evidence before tokenization. Stored titles, ids, manifests, and proof
/// inputs are never rewritten.
fn strip_trailing_acceptance_clauses(text: &str) -> String {
    let mut current = clean_inline_markdown(text);
    loop {
        let trimmed = current.trim().to_string();
        let Some(start) = trailing_labelled_acceptance_start(&trimmed) else {
            return trimmed;
        };
        let head = trimmed[..start].trim_end_matches(|ch: char| {
            ch.is_whitespace() || matches!(ch, ';' | ',' | '.' | ':' | '(' | '[' | '-' | '—' | '–')
        });
        let head = head.trim().to_string();
        if head.is_empty() {
            return String::new();
        }
        current = head;
    }
}

fn classify_work_stage(title: &str, statement: &str) -> (u8, &'static str, Vec<&'static str>, u32) {
    let title_subject = title_classification_subject(title);
    let title_norm = classification_text(&title_subject);
    let title_tokens: Vec<&str> = title_norm.split_whitespace().collect();
    let body = strip_trailing_acceptance_clauses(&requirement_body(statement));
    let body_norm = classification_text(&body);
    let body_tokens: Vec<&str> = body_norm.split_whitespace().take(16).collect();
    let mut best_rank = 1u8;
    let mut best_name = WORK_STAGE_CORE;
    let mut best_matches: Vec<&'static str> = Vec::new();
    let mut best_score = 0u32;
    for (rank, name, lexicon) in STAGE_LEXICONS {
        let mut matches = Vec::new();
        let mut score = 0u32;
        for (phrase, weight) in lexicon {
            if phrase_in_tokens(&title_tokens, phrase) || phrase_in_tokens(&body_tokens, phrase) {
                matches.push(*phrase);
                score = score.saturating_add(*weight);
            }
        }
        if score > best_score || (score == best_score && score > 0 && rank < best_rank) {
            best_rank = rank;
            best_name = name;
            best_matches = matches;
            best_score = score;
        }
    }
    if best_score < MIN_STAGE_SCORE {
        return (1, WORK_STAGE_CORE, Vec::new(), 0);
    }
    (best_rank, best_name, best_matches, best_score)
}

fn stage_rank_for_intent(title: &str, statement: &str) -> u8 {
    classify_work_stage(title, statement).0
}

fn work_order_rationale(phase: Option<u32>, stage: &str, matches: &[&str], score: u32) -> String {
    let mut parts = Vec::new();
    if let Some(phase) = phase {
        parts.push(format!("explicit phase/step/milestone {phase}"));
    }
    if score > 0 {
        parts.push(format!("{stage} stage (matched: {})", matches.join(", ")));
    } else {
        parts.push(format!("{stage} stage (default for unclassified work)"));
    }
    parts.push("source order breaks ties".to_string());
    parts.join("; ")
}

/// Evaluates the deterministic work order of a discovery manifest. The order
/// is stable for identical manifests: explicit phase/step/milestone labels
/// first, then dependency stage (foundation, core, presentation/content,
/// platform delivery, verification, documentation), then source order from
/// the covered document intents. No persisted mutable ordering state is
/// required: existing verified manifests evaluate the same way as new ones.
pub fn evaluate_work_order(manifest: &PrdDiscoveryManifest) -> Vec<IdeaWorkOrder> {
    let intent_position: HashMap<&str, usize> = manifest
        .document_intents
        .iter()
        .enumerate()
        .map(|(index, intent)| (intent.id.as_str(), index))
        .collect();
    struct Entry<'a> {
        idea_id: &'a str,
        key: (u32, u8, usize, usize),
        phase: Option<u32>,
        stage: &'static str,
        matches: Vec<&'static str>,
        score: u32,
    }
    let mut entries: Vec<Entry<'_>> = manifest
        .ideas
        .iter()
        .enumerate()
        .map(|(index, idea)| {
            let source_order = idea
                .covers
                .iter()
                .filter_map(|intent_id| intent_position.get(intent_id.as_str()).copied())
                .min()
                .unwrap_or(index);
            let phase = phase_sort_key(&idea.intent);
            let (stage_rank, stage, matches, score) =
                classify_work_stage(&idea.title, &idea.intent);
            Entry {
                idea_id: idea.id.as_str(),
                key: (phase.unwrap_or(u32::MAX), stage_rank, source_order, index),
                phase,
                stage,
                matches,
                score,
            }
        })
        .collect();
    entries.sort_by_key(|entry| entry.key);
    entries
        .into_iter()
        .enumerate()
        .map(|(index, entry)| IdeaWorkOrder {
            idea_id: entry.idea_id.to_string(),
            rank: index as u32 + 1,
            phase: entry.phase,
            stage: entry.stage.to_string(),
            rationale: work_order_rationale(entry.phase, entry.stage, &entry.matches, entry.score),
        })
        .collect()
}

const GROUPING_STOPWORDS: &[&str] = &[
    "a",
    "an",
    "and",
    "or",
    "of",
    "to",
    "in",
    "for",
    "on",
    "by",
    "with",
    "from",
    "as",
    "is",
    "are",
    "was",
    "were",
    "be",
    "been",
    "being",
    "this",
    "that",
    "these",
    "those",
    "it",
    "its",
    "their",
    "they",
    "them",
    "there",
    "then",
    "than",
    "at",
    "into",
    "per",
    "via",
    "not",
    "no",
    "yes",
    "if",
    "when",
    "while",
    "where",
    "which",
    "who",
    "whom",
    "whose",
    "what",
    "how",
    "all",
    "any",
    "each",
    "every",
    "some",
    "such",
    "more",
    "most",
    "other",
    "others",
    "only",
    "also",
    "just",
    "can",
    "could",
    "would",
    "might",
    "does",
    "do",
    "did",
    "done",
    "has",
    "have",
    "had",
    "having",
    "should",
    "must",
    "shall",
    "may",
    "will",
    "required",
    "require",
    "requires",
    "requirement",
    "requirements",
    "system",
    "application",
    "service",
    "app",
    "platform",
    "feature",
    "features",
    "support",
    "supports",
    "provide",
    "provides",
    "implement",
    "implements",
    "implemented",
    "ensure",
    "ensures",
    "allow",
    "allows",
    "enable",
    "enables",
    "use",
    "uses",
    "using",
    "user",
    "users",
    "make",
    "makes",
    "made",
    "new",
    "within",
    "without",
    "under",
    "over",
    "between",
    "across",
    "above",
    "below",
    "after",
    "before",
    "during",
    "through",
    "against",
    "about",
    "please",
    "acceptance",
    "criteria",
    "criterion",
];

fn grouping_meaningful_tokens(text: &str) -> Vec<String> {
    let cleaned = clean_inline_markdown(text);
    let mut tokens: Vec<String> = normalized_words(&cleaned)
        .into_iter()
        .filter(|word| {
            word.len() >= 2
                && !word.chars().all(|ch| ch.is_ascii_digit())
                && !GROUPING_STOPWORDS.contains(&word.as_str())
        })
        .collect();
    tokens.sort();
    tokens.dedup();
    tokens
}

fn strong_meaningful_token_overlap(left: &[String], right: &[String]) -> bool {
    if left.is_empty() || right.is_empty() {
        return false;
    }
    let mut left_index = 0usize;
    let mut right_index = 0usize;
    let mut shared = 0usize;
    while left_index < left.len() && right_index < right.len() {
        match left[left_index].cmp(&right[right_index]) {
            std::cmp::Ordering::Equal => {
                shared += 1;
                left_index += 1;
                right_index += 1;
            }
            std::cmp::Ordering::Less => left_index += 1,
            std::cmp::Ordering::Greater => right_index += 1,
        }
    }
    if shared < 2 {
        return false;
    }
    let union = left.len() + right.len() - shared;
    let jaccard = shared * 2 >= union;
    let min_len = left.len().min(right.len());
    let containment = shared * 4 >= min_len * 3;
    jaccard || containment
}

/// Deterministically groups atomic idea candidates into promotion groups in
/// evaluated work order. Every manifest idea candidate is assigned to exactly
/// one group. Ideas merge conservatively only when they share the same work
/// stage and phase compatibility plus strong shared scope evidence (the same
/// explicit phase label or high meaningful-token overlap), with a bounded
/// group size to prevent transitive runaway. Atomic ideas, covers, and Lean
/// proof inputs are never modified.
pub fn group_atomic_ideas(manifest: &PrdDiscoveryManifest) -> Vec<IdeaGroup> {
    let work_order = evaluate_work_order(manifest);
    let idea_by_id: HashMap<&str, &IdeaCandidate> = manifest
        .ideas
        .iter()
        .map(|idea| (idea.id.as_str(), idea))
        .collect();
    struct GroupMember<'a> {
        idea: &'a IdeaCandidate,
        work: &'a IdeaWorkOrder,
        tokens: Vec<String>,
    }
    struct GroupBuilder<'a> {
        anchor: GroupMember<'a>,
        members: Vec<GroupMember<'a>>,
    }
    let mut builders: Vec<GroupBuilder<'_>> = Vec::new();
    for work in &work_order {
        let Some(idea) = idea_by_id.get(work.idea_id.as_str()).copied() else {
            continue;
        };
        let tokens = grouping_meaningful_tokens(&format!("{} {}", idea.title, idea.intent));
        let matched = builders.iter().position(|builder| {
            if builder.members.len() >= MAX_IDEA_GROUP_SIZE {
                return false;
            }
            if builder.anchor.work.stage != work.stage {
                return false;
            }
            if builder.anchor.work.phase != work.phase {
                return false;
            }
            if work.phase.is_some() {
                return true;
            }
            strong_meaningful_token_overlap(&tokens, &builder.anchor.tokens)
        });
        let member = GroupMember { idea, work, tokens };
        match matched {
            Some(index) => builders[index].members.push(member),
            None => {
                let anchor = GroupMember {
                    idea: member.idea,
                    work: member.work,
                    tokens: member.tokens.clone(),
                };
                builders.push(GroupBuilder {
                    anchor,
                    members: vec![member],
                });
            }
        }
    }
    builders.sort_by_key(|builder| builder.anchor.work.rank);
    builders
        .into_iter()
        .enumerate()
        .map(|(index, builder)| {
            let members = &builder.members;
            let mut covers = Vec::new();
            let mut seen_covers = HashSet::new();
            for member in members {
                for cover in &member.idea.covers {
                    if seen_covers.insert(cover.as_str()) {
                        covers.push(cover.clone());
                    }
                }
            }
            let mut acceptance = Vec::new();
            let mut seen_acceptance = HashSet::new();
            for member in members {
                for item in &member.idea.acceptance {
                    if seen_acceptance.insert(item.as_str()) {
                        acceptance.push(item.clone());
                    }
                }
            }
            IdeaGroup {
                id: format!("group-{}", index + 1),
                title: builder.anchor.idea.title.clone(),
                idea_ids: members
                    .iter()
                    .map(|member| member.idea.id.clone())
                    .collect(),
                covers,
                intents: members
                    .iter()
                    .map(|member| member.idea.intent.clone())
                    .collect(),
                acceptance,
                work_order: index as u32 + 1,
                work_stage: builder.anchor.work.stage.clone(),
                work_rationale: builder.anchor.work.rationale.clone(),
            }
        })
        .collect()
}

/// Verifies that derived groups partition every atomic idea exactly once and
/// that group cover sets resolve to known manifest intents matching their
/// member ideas. Returns descriptive gaps; empty means the grouping is valid.
pub fn group_coverage_gaps(manifest: &PrdDiscoveryManifest, groups: &[IdeaGroup]) -> Vec<String> {
    let mut gaps = Vec::new();
    let idea_by_id: HashMap<&str, &IdeaCandidate> = manifest
        .ideas
        .iter()
        .map(|idea| (idea.id.as_str(), idea))
        .collect();
    let intent_ids: HashSet<&str> = manifest
        .document_intents
        .iter()
        .map(|intent| intent.id.as_str())
        .collect();
    let mut group_ids = HashSet::new();
    let mut idea_assignments: HashMap<&str, usize> = HashMap::new();
    for group in groups {
        if group.id.trim().is_empty() {
            gaps.push("a promotion group has an empty id".to_string());
        } else if !group_ids.insert(group.id.as_str()) {
            gaps.push(format!("duplicate promotion group id `{}`", group.id));
        }
        if group.idea_ids.is_empty() {
            gaps.push(format!("group `{}` contains no idea ids", group.id));
        }
        let mut member_ids = HashSet::new();
        let mut expected_covers = Vec::new();
        let mut expected_cover_set = HashSet::new();
        for idea_id in &group.idea_ids {
            *idea_assignments.entry(idea_id.as_str()).or_insert(0) += 1;
            if !member_ids.insert(idea_id.as_str()) {
                gaps.push(format!(
                    "group `{}` lists idea `{idea_id}` more than once",
                    group.id
                ));
            }
            match idea_by_id.get(idea_id.as_str()) {
                None => gaps.push(format!(
                    "group `{}` references unknown idea `{idea_id}`",
                    group.id
                )),
                Some(idea) => {
                    for cover in &idea.covers {
                        if expected_cover_set.insert(cover.as_str()) {
                            expected_covers.push(cover.as_str());
                        }
                    }
                }
            }
        }
        let mut group_cover_set = HashSet::new();
        for cover in &group.covers {
            if !group_cover_set.insert(cover.as_str()) {
                gaps.push(format!(
                    "group `{}` lists covered document intent `{cover}` more than once",
                    group.id
                ));
            }
            if !intent_ids.contains(cover.as_str()) {
                gaps.push(format!(
                    "group `{}` covers unknown document intent `{cover}`",
                    group.id
                ));
            }
            if !expected_cover_set.contains(cover.as_str()) {
                gaps.push(format!(
                    "group `{}` covers document intent `{cover}` that none of its member ideas cover",
                    group.id
                ));
            }
        }
        for expected in expected_covers {
            if !group_cover_set.contains(expected) {
                gaps.push(format!(
                    "group `{}` omits covered document intent `{expected}` from its covers",
                    group.id
                ));
            }
        }
        if group.covers.is_empty() && !group.idea_ids.is_empty() {
            gaps.push(format!("group `{}` covers no document intents", group.id));
        }
    }
    for idea in &manifest.ideas {
        match idea_assignments.get(idea.id.as_str()).copied().unwrap_or(0) {
            0 => gaps.push(format!(
                "idea `{}` is not assigned to any promotion group",
                idea.id
            )),
            1 => {}
            count => gaps.push(format!(
                "idea `{}` appears in {count} promotion groups (ideas must be assigned exactly once)",
                idea.id
            )),
        }
    }
    gaps
}

/// Derives the active view of a discovery manifest. Idea candidates listed in
/// `deleted_idea_ids` are removed together with the document intents they
/// cover (atomic partition guarantees covers are unique). Sources, proof,
/// created tickets, and manifest metadata stay unchanged so the stored
/// proof-bound partition remains intact and re-verifiable.
pub fn active_manifest(manifest: &PrdDiscoveryManifest) -> PrdDiscoveryManifest {
    let deleted_ids: HashSet<&str> = manifest
        .deleted_idea_ids
        .iter()
        .map(String::as_str)
        .collect();
    if deleted_ids.is_empty() {
        return manifest.clone();
    }
    let mut deleted_covers: HashSet<&str> = HashSet::new();
    let mut ideas = Vec::with_capacity(manifest.ideas.len());
    for idea in &manifest.ideas {
        if deleted_ids.contains(idea.id.as_str()) {
            for cover in &idea.covers {
                deleted_covers.insert(cover.as_str());
            }
        } else {
            ideas.push(idea.clone());
        }
    }
    let document_intents = manifest
        .document_intents
        .iter()
        .filter(|intent| !deleted_covers.contains(intent.id.as_str()))
        .cloned()
        .collect();
    PrdDiscoveryManifest {
        discovery_id: manifest.discovery_id.clone(),
        extraction_version: manifest.extraction_version,
        sources: manifest.sources.clone(),
        guideline_documents: manifest.guideline_documents.clone(),
        document_intents,
        ideas,
        proof: manifest.proof.clone(),
        created_tickets: manifest.created_tickets.clone(),
        deleted_idea_ids: manifest.deleted_idea_ids.clone(),
    }
}

/// Derives promotion groups for the active manifest view while preserving the
/// original derived group ids. Raw groups are computed from the full manifest
/// partition and then deleted members are filtered out; empty groups are
/// dropped, remaining member metadata is rebuilt, work stages/rationales are
/// recomputed from each group's first active member in the active work order,
/// and work order ranks are compacted to `1..=N`. Preserving original group ids
/// keeps already-promoted ticket group identities stable when earlier or
/// sibling groups are deleted.
pub fn group_active_ideas(manifest: &PrdDiscoveryManifest) -> Vec<IdeaGroup> {
    let raw_groups = group_atomic_ideas(manifest);
    let active = active_manifest(manifest);
    let active_idea_by_id: HashMap<&str, &IdeaCandidate> = active
        .ideas
        .iter()
        .map(|idea| (idea.id.as_str(), idea))
        .collect();
    if active_idea_by_id.len() == manifest.ideas.len() {
        return raw_groups;
    }
    let work_order = evaluate_work_order(&active);
    let work_by_idea: HashMap<&str, &IdeaWorkOrder> = work_order
        .iter()
        .map(|entry| (entry.idea_id.as_str(), entry))
        .collect();
    let mut groups: Vec<IdeaGroup> = raw_groups
        .into_iter()
        .filter_map(|group| {
            let idea_ids: Vec<String> = group
                .idea_ids
                .into_iter()
                .filter(|idea_id| active_idea_by_id.contains_key(idea_id.as_str()))
                .collect();
            if idea_ids.is_empty() {
                return None;
            }
            let members: Vec<&IdeaCandidate> = idea_ids
                .iter()
                .filter_map(|idea_id| active_idea_by_id.get(idea_id.as_str()).copied())
                .collect();
            let first = *members.first()?;
            let mut covers = Vec::new();
            let mut seen_covers = HashSet::new();
            for member in &members {
                for cover in &member.covers {
                    if seen_covers.insert(cover.as_str()) {
                        covers.push(cover.clone());
                    }
                }
            }
            let mut acceptance = Vec::new();
            let mut seen_acceptance = HashSet::new();
            for member in &members {
                for item in &member.acceptance {
                    if seen_acceptance.insert(item.as_str()) {
                        acceptance.push(item.clone());
                    }
                }
            }
            let work = work_by_idea.get(first.id.as_str());
            Some(IdeaGroup {
                id: group.id,
                title: first.title.clone(),
                idea_ids,
                covers,
                intents: members.iter().map(|member| member.intent.clone()).collect(),
                acceptance,
                work_order: 0,
                work_stage: work.map(|entry| entry.stage.clone()).unwrap_or_default(),
                work_rationale: work
                    .map(|entry| entry.rationale.clone())
                    .unwrap_or_default(),
            })
        })
        .collect();
    for (index, group) in groups.iter_mut().enumerate() {
        group.work_order = index as u32 + 1;
    }
    groups
}

/// Drafts atomic idea candidates partitioning the document intents.
pub fn draft_atomic_ideas(intents: &[DocumentIntent]) -> Vec<IdeaCandidate> {
    let mut groups: Vec<(String, Vec<String>, usize)> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();
    for intent in intents {
        let statement = normalize_ws(&intent.statement);
        if statement.is_empty() || !is_tangible_outcome(&statement) {
            continue;
        }
        let key = canonical_statement_key(&statement);
        match index_by_key.get(&key).copied() {
            Some(index) => groups[index].1.push(intent.id.clone()),
            None => {
                let source_order = groups.len();
                index_by_key.insert(key, source_order);
                groups.push((statement, vec![intent.id.clone()], source_order));
            }
        }
    }
    groups.sort_by_cached_key(|(statement, _, source_order)| {
        let title = make_title(statement, *source_order);
        (
            phase_sort_key(statement).unwrap_or(u32::MAX),
            stage_rank_for_intent(&title, statement),
            *source_order,
        )
    });
    groups
        .into_iter()
        .enumerate()
        .map(|(index, (statement, covers, source_order))| {
            let title = make_title(&statement, source_order);
            IdeaCandidate {
                id: format!("idea-{}", index + 1),
                title,
                intent: statement.clone(),
                covers,
                acceptance: vec![format!(
                    "The delivered change satisfies the requirement intent: {statement}"
                )],
            }
        })
        .collect()
}

/// Default bound for the prompt-sized PRD source excerpt stored on a promoted
/// ticket's intake.
pub const PRD_SOURCE_EXCERPT_MAX_CHARS: usize = 1_200;

/// Builds a bounded, deterministic source excerpt for one promoted idea from
/// the verified manifest: the covered document intents' statements plus nearby
/// intents from the same source(s), each line labelled with
/// `filename:locator`. No source-file read is required (formats such as PDF or
/// Office would otherwise need re-extraction).
pub fn source_excerpt_for_idea(
    manifest: &PrdDiscoveryManifest,
    idea: &IdeaCandidate,
    max_chars: usize,
) -> Option<String> {
    let source_by_id: HashMap<&str, &SourceDocument> = manifest
        .sources
        .iter()
        .map(|source| (source.id.as_str(), source))
        .collect();
    let index_by_id: HashMap<&str, usize> = manifest
        .document_intents
        .iter()
        .enumerate()
        .map(|(index, intent)| (intent.id.as_str(), index))
        .collect();
    let covered_indices: Vec<usize> = idea
        .covers
        .iter()
        .filter_map(|id| index_by_id.get(id.as_str()).copied())
        .collect();
    if covered_indices.is_empty() {
        return None;
    }
    let covered_sources: HashSet<&str> = covered_indices
        .iter()
        .map(|index| manifest.document_intents[*index].source_id.as_str())
        .collect();
    let min_index = covered_indices.iter().copied().min().unwrap_or(0);
    let max_index = covered_indices.iter().copied().max().unwrap_or(0);
    let mut selected: Vec<(usize, bool, String)> = Vec::new();
    let mut seen = HashSet::new();
    let start = min_index.saturating_sub(2);
    let end = (max_index + 2).min(manifest.document_intents.len().saturating_sub(1));
    for (index, intent) in manifest
        .document_intents
        .iter()
        .enumerate()
        .skip(start)
        .take(end.saturating_sub(start).saturating_add(1))
    {
        let is_covered = idea.covers.iter().any(|id| id == &intent.id);
        if !is_covered && !covered_sources.contains(intent.source_id.as_str()) {
            continue;
        }
        if !seen.insert(index) {
            continue;
        }
        let source = source_by_id.get(intent.source_id.as_str());
        let label = match source {
            Some(source) => format!("{}:{}", source.filename, intent.locator),
            None => intent.locator.clone(),
        };
        selected.push((
            index,
            is_covered,
            format!("- {label}: {}", normalize_ws(&intent.statement)),
        ));
    }
    if selected.is_empty() {
        for index in &covered_indices {
            let intent = &manifest.document_intents[*index];
            let source = source_by_id.get(intent.source_id.as_str());
            let label = match source {
                Some(source) => format!("{}:{}", source.filename, intent.locator),
                None => intent.locator.clone(),
            };
            selected.push((
                *index,
                true,
                format!("- {label}: {}", normalize_ws(&intent.statement)),
            ));
        }
    }
    // Spend the character budget on the covered requirement statements first;
    // only the remaining space is offered to nearby context lines. The chosen
    // lines are then emitted in source order for natural reading.
    selected.sort_by_key(|(index, is_covered, _)| (if *is_covered { 0u8 } else { 1u8 }, *index));
    let max_chars = max_chars.max(1);
    let mut used = 0usize;
    let mut chosen: Vec<(usize, String)> = Vec::new();
    for (index, _, line) in selected {
        let line_len = line.chars().count();
        let separator = usize::from(!chosen.is_empty());
        if used + separator + line_len <= max_chars {
            used += separator + line_len;
            chosen.push((index, line));
        } else {
            let remaining = max_chars.saturating_sub(used + separator);
            if remaining > 1 {
                let truncated: String = line.chars().take(remaining - 1).collect();
                chosen.push((index, format!("{}…", truncated.trim_end())));
            }
            break;
        }
    }
    chosen.sort_by_key(|(index, _)| *index);
    let excerpt = chosen
        .into_iter()
        .map(|(_, line)| line)
        .collect::<Vec<_>>()
        .join("\n");
    (!excerpt.trim().is_empty()).then_some(excerpt)
}

fn truncate_excerpt_line_to_chars(line: &str, max_chars: usize) -> String {
    if line.chars().count() <= max_chars {
        return line.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let prefix: String = line.chars().take(max_chars - 1).collect();
    format!("{}…", prefix.trim_end())
}

fn allocate_group_excerpt_lines(lines: &[String], max_chars: usize) -> Vec<String> {
    let max_chars = max_chars.max(1);
    if lines.is_empty() {
        return Vec::new();
    }
    let total_len: usize = lines.iter().map(|line| line.chars().count()).sum();
    let separators = lines.len().saturating_sub(1);
    if total_len + separators <= max_chars {
        return lines.to_vec();
    }
    // Each emitted line needs at least one char plus one newline separator.
    let max_lines = max_chars.div_ceil(2).max(1).min(lines.len());
    let selected = &lines[..max_lines];
    let available = max_chars.saturating_sub(max_lines.saturating_sub(1));
    let base = available / max_lines;
    let remainder = available % max_lines;
    selected
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let allocation = base + usize::from(index < remainder);
            truncate_excerpt_line_to_chars(line, allocation)
        })
        .collect()
}

/// Builds a bounded, deterministic source excerpt covering every document
/// intent covered by a promotion group's member ideas. The covered intent
/// lines are apportioned fairly when the bound is tight so every covered
/// intent remains represented where the bound allows, and nearby context lines
/// from the same sources fill only the remaining space.
pub fn source_excerpt_for_group(
    manifest: &PrdDiscoveryManifest,
    group: &IdeaGroup,
    max_chars: usize,
) -> Option<String> {
    if max_chars == 0 {
        return None;
    }
    let source_by_id: HashMap<&str, &SourceDocument> = manifest
        .sources
        .iter()
        .map(|source| (source.id.as_str(), source))
        .collect();
    let idea_by_id: HashMap<&str, &IdeaCandidate> = manifest
        .ideas
        .iter()
        .map(|idea| (idea.id.as_str(), idea))
        .collect();
    let mut covered_ids: Vec<&str> = Vec::new();
    let mut covered_id_set: HashSet<&str> = HashSet::new();
    for cover in &group.covers {
        if covered_id_set.insert(cover.as_str()) {
            covered_ids.push(cover.as_str());
        }
    }
    for idea_id in &group.idea_ids {
        if let Some(idea) = idea_by_id.get(idea_id.as_str()) {
            for cover in &idea.covers {
                if covered_id_set.insert(cover.as_str()) {
                    covered_ids.push(cover.as_str());
                }
            }
        }
    }
    let render_line = |intent: &DocumentIntent| -> String {
        let label = match source_by_id.get(intent.source_id.as_str()) {
            Some(source) => format!("{}:{}", source.filename, intent.locator),
            None => intent.locator.clone(),
        };
        format!("- {label}: {}", normalize_ws(&intent.statement))
    };
    let mut covered_lines: Vec<(usize, String)> = Vec::new();
    let mut seen_lines: HashSet<String> = HashSet::new();
    let mut covered_indices: Vec<usize> = Vec::new();
    for (index, intent) in manifest.document_intents.iter().enumerate() {
        if !covered_id_set.contains(intent.id.as_str()) {
            continue;
        }
        let line = render_line(intent);
        if !seen_lines.insert(line.clone()) {
            continue;
        }
        covered_lines.push((index, line));
        covered_indices.push(index);
    }
    if covered_lines.is_empty() {
        return None;
    }
    let covered_sources: HashSet<&str> = covered_indices
        .iter()
        .map(|index| manifest.document_intents[*index].source_id.as_str())
        .collect();
    let mut context_indices: BTreeSet<usize> = BTreeSet::new();
    for &index in &covered_indices {
        let start = index.saturating_sub(2);
        let end = (index + 2).min(manifest.document_intents.len().saturating_sub(1));
        for (candidate, intent) in manifest
            .document_intents
            .iter()
            .enumerate()
            .take(end + 1)
            .skip(start)
        {
            if !covered_ids.contains(&intent.id.as_str()) {
                context_indices.insert(candidate);
            }
        }
    }
    let covered_line_strings: Vec<String> =
        covered_lines.iter().map(|(_, line)| line.clone()).collect();
    let covered_total: usize = covered_line_strings
        .iter()
        .map(|line| line.chars().count())
        .sum::<usize>()
        + covered_line_strings.len().saturating_sub(1);
    if covered_total > max_chars {
        let selected_count = max_chars.div_ceil(2).max(1).min(covered_lines.len());
        let selected_lines: Vec<String> = covered_lines
            .iter()
            .take(selected_count)
            .map(|(_, line)| line.clone())
            .collect();
        let allocated = allocate_group_excerpt_lines(&selected_lines, max_chars);
        return Some(allocated.join("\n"));
    }
    let mut chosen: Vec<(usize, String)> = covered_lines;
    let mut used = covered_total;
    let mut seen_context_lines: HashSet<String> =
        chosen.iter().map(|(_, line)| line.clone()).collect();
    for index in context_indices {
        let intent = &manifest.document_intents[index];
        if !covered_sources.contains(intent.source_id.as_str()) {
            continue;
        }
        let line = render_line(intent);
        if !seen_context_lines.insert(line.clone()) {
            continue;
        }
        let separator = usize::from(!chosen.is_empty());
        let line_len = line.chars().count();
        if used + separator + line_len <= max_chars {
            used += separator + line_len;
            chosen.push((index, line));
        } else {
            let remaining = max_chars.saturating_sub(used + separator);
            if remaining > 1 {
                let truncated = truncate_excerpt_line_to_chars(&line, remaining);
                chosen.push((index, truncated));
            }
            break;
        }
    }
    chosen.sort_by_key(|(index, _)| *index);
    let excerpt = chosen
        .into_iter()
        .map(|(_, line)| line)
        .collect::<Vec<_>>()
        .join("\n");
    (!excerpt.trim().is_empty()).then_some(excerpt)
}

/// Resolves the canonical bestpractices guideline documents: the real
/// sidecar's ids when present, otherwise the canonical volume ids.
pub fn resolve_guideline_documents(library_document_ids: Option<&[String]>) -> Vec<String> {
    let mut documents = Vec::new();
    if let Some(ids) = library_document_ids {
        for guideline in GUIDELINE_DOCUMENTS {
            if ids.iter().any(|id| id == guideline) {
                documents.push(guideline.to_string());
            }
        }
    }
    for guideline in GUIDELINE_DOCUMENTS {
        if !documents.iter().any(|doc| doc == guideline) {
            documents.push(guideline.to_string());
        }
    }
    documents
}

/// Validates the upload set, extracts intents, drafts ideas, and builds the
/// discovery manifest plus the raw source files to store.
pub fn prepare_discovery(
    discovery_id: &str,
    files: Vec<PrdFile>,
    guideline_documents: Vec<String>,
) -> Result<PreparedDiscovery, PrdError> {
    if !valid_discovery_id(discovery_id) {
        return Err(invalid_discovery_id(discovery_id));
    }
    if files.is_empty() {
        return Err(PrdError::NoFiles);
    }
    if files.len() > MAX_PRD_FILES {
        return Err(PrdError::TooManyFiles { count: files.len() });
    }
    let total_bytes: usize = files.iter().map(|file| file.bytes.len()).sum();
    if total_bytes > MAX_PRD_TOTAL_BYTES {
        return Err(PrdError::TotalTooLarge { bytes: total_bytes });
    }
    let mut sources = Vec::new();
    let mut document_intents = Vec::new();
    let mut source_files = Vec::new();
    for (index, file) in files.into_iter().enumerate() {
        if file.bytes.is_empty() {
            return Err(PrdError::EmptyFile {
                filename: file.filename,
            });
        }
        if file.bytes.len() > MAX_PRD_FILE_BYTES {
            return Err(PrdError::FileTooLarge {
                filename: file.filename,
                bytes: file.bytes.len(),
            });
        }
        let format = SourceFormat::from_filename(&file.filename).ok_or_else(|| {
            let extension = Path::new(&file.filename)
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("")
                .to_string();
            PrdError::UnsupportedFormat {
                filename: file.filename.clone(),
                extension,
            }
        })?;
        let source_id = source_id_for(index);
        let intents =
            extract_tangible_document_intents_v2(&source_id, &file.filename, &file.bytes)?;
        let stored_path = safe_stored_name(index, &file.filename);
        let sha256 = sha256_bytes(&file.bytes);
        let byte_len = file.bytes.len();
        sources.push(SourceDocument {
            id: source_id,
            filename: file.filename,
            stored_path: stored_path.clone(),
            format,
            sha256,
            byte_len,
        });
        document_intents.extend(intents);
        if document_intents.len() > MAX_PRD_DOCUMENT_INTENTS {
            return Err(PrdError::TooManyIntents {
                count: document_intents.len(),
            });
        }
        source_files.push(StoredSourceFile {
            stored_path,
            bytes: file.bytes,
        });
    }
    if document_intents.is_empty() {
        return Err(PrdError::NoTangibleIntents);
    }
    let ideas = draft_atomic_ideas(&document_intents);
    if ideas.len() > MAX_PRD_IDEA_CANDIDATES {
        return Err(PrdError::TooManyIdeas { count: ideas.len() });
    }
    let guideline_documents = if guideline_documents.is_empty() {
        resolve_guideline_documents(None)
    } else {
        guideline_documents
    };
    let manifest = PrdDiscoveryManifest {
        discovery_id: discovery_id.to_string(),
        extraction_version: CURRENT_EXTRACTION_VERSION,
        sources,
        guideline_documents,
        document_intents,
        ideas,
        proof: None,
        created_tickets: Vec::new(),
        deleted_idea_ids: Vec::new(),
    };
    Ok(PreparedDiscovery {
        manifest,
        source_files,
    })
}

/// Computes the deterministic coverage gaps (the same predicate as the Lean
/// proof). An empty vector means the idea intents completely meet the
/// document intents.
pub fn coverage_gaps(manifest: &PrdDiscoveryManifest) -> Vec<String> {
    let mut gaps = Vec::new();
    if manifest.discovery_id.trim().is_empty() {
        gaps.push("the discovery manifest declares no discovery id".to_string());
    }
    if manifest.sources.is_empty() {
        gaps.push("the discovery manifest records no source documents".to_string());
    }
    if manifest.document_intents.is_empty() {
        gaps.push("no document intents were extracted from the provided documents".to_string());
    }
    if manifest.ideas.is_empty() {
        gaps.push("no idea candidates were drafted from the document intents".to_string());
    }
    if manifest.ideas.len() > MAX_PRD_IDEA_CANDIDATES {
        gaps.push(format!(
            "the discovery manifest declares {} idea candidates, exceeding the limit of {MAX_PRD_IDEA_CANDIDATES}",
            manifest.ideas.len()
        ));
    }
    let mut intent_ids = HashSet::new();
    for intent in &manifest.document_intents {
        if !intent_ids.insert(intent.id.as_str()) {
            gaps.push(format!("duplicate document intent id `{}`", intent.id));
        }
        if intent.statement.trim().is_empty() {
            gaps.push(format!(
                "document intent `{}` has an empty statement",
                intent.id
            ));
        }
    }
    let mut idea_ids = HashSet::new();
    let mut cover_counts: HashMap<&str, usize> = HashMap::new();
    for idea in &manifest.ideas {
        if !idea_ids.insert(idea.id.as_str()) {
            gaps.push(format!("duplicate idea id `{}`", idea.id));
        }
        if idea.title.trim().is_empty() || idea.intent.trim().is_empty() {
            gaps.push(format!(
                "idea `{}` has an empty title or intent statement",
                idea.id
            ));
        }
        if idea.covers.is_empty() {
            gaps.push(format!("idea `{}` covers no document intents", idea.id));
        }
        for covered in &idea.covers {
            *cover_counts.entry(covered.as_str()).or_insert(0) += 1;
            match manifest
                .document_intents
                .iter()
                .find(|intent| intent.id == *covered)
            {
                None => gaps.push(format!(
                    "idea `{}` covers unknown document intent `{covered}`",
                    idea.id
                )),
                Some(intent) => {
                    if canonical_statement_key(&intent.statement)
                        != canonical_statement_key(&idea.intent)
                    {
                        gaps.push(format!(
                            "idea `{}` intent statement does not match covered document intent `{covered}`",
                            idea.id
                        ));
                    }
                    if intent.statement.trim().is_empty() {
                        gaps.push(format!(
                            "document intent `{covered}` has an empty statement"
                        ));
                    }
                }
            }
        }
    }
    for intent in &manifest.document_intents {
        match cover_counts.get(intent.id.as_str()).copied().unwrap_or(0) {
            0 => gaps.push(format!(
                "document intent `{}` is not covered by any idea",
                intent.id
            )),
            1 => {}
            count => gaps.push(format!(
                "document intent `{}` is covered {count} times (atomic ideas must cover it exactly once)",
                intent.id
            )),
        }
    }
    gaps
}

fn validate_relative_manifest_path(path: &str) -> Result<(), String> {
    if path.trim().is_empty() || path.contains('\\') {
        return Err(format!("invalid stored source path `{path}`"));
    }
    let parsed = Path::new(path);
    if parsed.is_absolute() {
        return Err(format!("stored source path `{path}` must be relative"));
    }
    for component in parsed.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            _ => {
                return Err(format!(
                    "stored source path `{path}` escapes the discovery directory"
                ));
            }
        }
    }
    Ok(())
}

fn open_read_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path)
}

fn ensure_existing_dir_chain(base: &Path, relative: &Path) -> Result<PathBuf, String> {
    let mut current = base.to_path_buf();
    for component in relative.components() {
        match component {
            Component::Normal(segment) => {
                current.push(segment);
                let metadata = std::fs::symlink_metadata(&current)
                    .map_err(|error| format!("cannot inspect `{}`: {error}", current.display()))?;
                if metadata.file_type().is_symlink() {
                    return Err(format!("`{}` is a symlink", current.display()));
                }
                if !metadata.file_type().is_dir() {
                    return Err(format!("`{}` is not a directory", current.display()));
                }
            }
            Component::CurDir => {}
            _ => {
                return Err(format!(
                    "path `{}` escapes the project boundary",
                    relative.display()
                ));
            }
        }
    }
    Ok(current)
}

fn resolve_existing_discovery_dir(
    project_root: &Path,
    discovery_id: &str,
) -> Result<PathBuf, String> {
    if !valid_discovery_id(discovery_id) {
        return Err(invalid_discovery_id(discovery_id).to_string());
    }
    let root = std::fs::canonicalize(project_root).map_err(|error| {
        format!(
            "cannot resolve project root `{}`: {error}",
            project_root.display()
        )
    })?;
    let discovery_root = ensure_existing_dir_chain(&root, Path::new(PRD_DISCOVERY_ROOT))?;
    let canonical_root = std::fs::canonicalize(&discovery_root)
        .map_err(|error| format!("cannot resolve `{}`: {error}", discovery_root.display()))?;
    if canonical_root != discovery_root || !canonical_root.starts_with(&root) {
        return Err(format!(
            "PRD discovery root `{}` is outside the project boundary",
            discovery_root.display()
        ));
    }
    let dir = ensure_existing_dir_chain(&discovery_root, Path::new(discovery_id))?;
    let canonical_dir = std::fs::canonicalize(&dir)
        .map_err(|error| format!("cannot resolve `{}`: {error}", dir.display()))?;
    if canonical_dir != dir || canonical_dir.parent() != Some(discovery_root.as_path()) {
        return Err(format!(
            "PRD discovery directory `{}` is outside the discovery boundary",
            dir.display()
        ));
    }
    Ok(canonical_dir)
}

fn ensure_confined_directory_for_write(
    project_root: &Path,
    relative: &Path,
) -> Result<PathBuf, PrdError> {
    let root = std::fs::canonicalize(project_root).map_err(|error| {
        PrdError::Storage(format!(
            "cannot resolve project root `{}`: {error}",
            project_root.display()
        ))
    })?;
    let mut current = root;
    for component in relative.components() {
        match component {
            Component::Normal(segment) => {
                current.push(segment);
                match std::fs::symlink_metadata(&current) {
                    Ok(metadata) => {
                        if metadata.file_type().is_symlink() {
                            return Err(PrdError::Storage(format!(
                                "refusing to follow symlink `{}`",
                                current.display()
                            )));
                        }
                        if !metadata.file_type().is_dir() {
                            return Err(PrdError::Storage(format!(
                                "`{}` is not a directory",
                                current.display()
                            )));
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        match std::fs::create_dir(&current) {
                            Ok(()) => {}
                            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                                let metadata =
                                    std::fs::symlink_metadata(&current).map_err(|error| {
                                        PrdError::Storage(format!(
                                            "cannot inspect `{}`: {error}",
                                            current.display()
                                        ))
                                    })?;
                                if metadata.file_type().is_symlink()
                                    || !metadata.file_type().is_dir()
                                {
                                    return Err(PrdError::Storage(format!(
                                        "`{}` is not a confined directory",
                                        current.display()
                                    )));
                                }
                            }
                            Err(error) => {
                                return Err(PrdError::Storage(format!(
                                    "could not create directory `{}`: {error}",
                                    current.display()
                                )));
                            }
                        }
                    }
                    Err(error) => {
                        return Err(PrdError::Storage(format!(
                            "cannot inspect `{}`: {error}",
                            current.display()
                        )));
                    }
                }
            }
            Component::CurDir => {}
            _ => {
                return Err(PrdError::Storage(format!(
                    "path `{}` escapes the project boundary",
                    relative.display()
                )));
            }
        }
    }
    Ok(current)
}

fn write_confined_file(dir: &Path, filename: &str, bytes: &[u8]) -> Result<(), PrdError> {
    if filename.is_empty() || filename == "." || filename == ".." || filename.contains(['/', '\\'])
    {
        return Err(PrdError::Storage(format!(
            "invalid confined file name `{filename}`"
        )));
    }
    let target = dir.join(filename);
    let temp = dir.join(format!(".{filename}.tmp-{}", Uuid::new_v4().simple()));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temp);
        return Err(PrdError::Storage(error.to_string()));
    }
    if let Err(error) = std::fs::rename(&temp, &target) {
        let _ = std::fs::remove_file(&temp);
        return Err(PrdError::Storage(error.to_string()));
    }
    Ok(())
}

fn read_confined_source(discovery_dir: &Path, stored_path: &str) -> Result<Vec<u8>, String> {
    validate_relative_manifest_path(stored_path)?;
    let components: Vec<_> = Path::new(stored_path)
        .components()
        .filter_map(|component| match component {
            Component::Normal(segment) => Some(segment),
            Component::CurDir => None,
            _ => None,
        })
        .collect();
    if components.is_empty() {
        return Err(format!("stored source `{stored_path}` has no file name"));
    }
    let mut current = discovery_dir.to_path_buf();
    for (index, segment) in components.iter().enumerate() {
        current.push(segment);
        let metadata = std::fs::symlink_metadata(&current).map_err(|error| {
            format!("stored source `{stored_path}` cannot be inspected: {error}")
        })?;
        if metadata.file_type().is_symlink() {
            return Err(format!(
                "stored source `{stored_path}` resolves through a symlink"
            ));
        }
        if index + 1 < components.len() {
            if !metadata.file_type().is_dir() {
                return Err(format!(
                    "stored source `{stored_path}` has a non-directory parent component"
                ));
            }
        } else if !metadata.file_type().is_file() {
            return Err(format!(
                "stored source `{stored_path}` is not a regular file"
            ));
        }
    }
    let resolved = std::fs::canonicalize(&current)
        .map_err(|error| format!("stored source `{stored_path}` cannot be read: {error}"))?;
    if !resolved.starts_with(discovery_dir) || resolved != current {
        return Err(format!(
            "stored source `{stored_path}` resolves outside the discovery directory"
        ));
    }
    let file = open_read_no_follow(&resolved)
        .map_err(|error| format!("stored source `{stored_path}` cannot be read: {error}"))?;
    let mut bytes = Vec::new();
    let mut limited = Read::take(file, MAX_PRD_FILE_BYTES as u64 + 1);
    limited
        .read_to_end(&mut bytes)
        .map_err(|error| format!("stored source `{stored_path}` cannot be read: {error}"))?;
    if bytes.len() > MAX_PRD_FILE_BYTES {
        return Err(format!(
            "stored source `{stored_path}` exceeds the {MAX_PRD_FILE_BYTES}-byte limit"
        ));
    }
    Ok(bytes)
}

/// Loads and parses one discovery manifest.
pub fn load_manifest(
    project_root: &Path,
    discovery_id: &str,
) -> Result<PrdDiscoveryManifest, String> {
    let dir = resolve_existing_discovery_dir(project_root, discovery_id)?;
    let path = dir.join(PRD_DISCOVERY_MANIFEST);
    let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
        format!(
            "PRD discovery manifest `{}` is missing or unreadable: {error}",
            path.display()
        )
    })?;
    if metadata.file_type().is_symlink() {
        return Err(format!(
            "PRD discovery manifest `{}` must not be a symlink",
            path.display()
        ));
    }
    if !metadata.file_type().is_file() {
        return Err(format!(
            "PRD discovery manifest `{}` is not a regular file",
            path.display()
        ));
    }
    let file = open_read_no_follow(&path).map_err(|error| {
        format!(
            "PRD discovery manifest `{}` is missing or unreadable: {error}",
            path.display()
        )
    })?;
    let mut raw = String::new();
    let mut limited = Read::take(file, MAX_PRD_TOTAL_BYTES as u64 + 1);
    limited.read_to_string(&mut raw).map_err(|error| {
        format!(
            "PRD discovery manifest `{}` is missing or unreadable: {error}",
            path.display()
        )
    })?;
    if raw.len() > MAX_PRD_TOTAL_BYTES {
        return Err(format!(
            "PRD discovery manifest `{}` exceeds the {MAX_PRD_TOTAL_BYTES}-byte limit",
            path.display()
        ));
    }
    let manifest: PrdDiscoveryManifest = serde_json::from_str(&raw)
        .map_err(|error| format!("PRD discovery manifest is malformed: {error}"))?;
    if manifest.discovery_id != discovery_id {
        return Err(format!(
            "manifest discovery_id `{}` does not match requested discovery `{discovery_id}`",
            manifest.discovery_id
        ));
    }
    Ok(manifest)
}

/// Persists a discovery manifest.
pub fn write_manifest(
    project_root: &Path,
    manifest: &PrdDiscoveryManifest,
) -> Result<(), PrdError> {
    if !valid_discovery_id(&manifest.discovery_id) {
        return Err(invalid_discovery_id(&manifest.discovery_id));
    }
    let relative = Path::new(PRD_DISCOVERY_ROOT).join(&manifest.discovery_id);
    let dir = ensure_confined_directory_for_write(project_root, &relative)?;
    let raw = serde_json::to_vec_pretty(manifest)
        .map_err(|error| PrdError::Storage(error.to_string()))?;
    write_confined_file(&dir, PRD_DISCOVERY_MANIFEST, &raw)
}

/// Writes one source file under the confined discovery directory.
pub fn write_discovery_source(
    project_root: &Path,
    discovery_id: &str,
    stored_path: &str,
    bytes: &[u8],
) -> Result<(), PrdError> {
    if !valid_discovery_id(discovery_id) {
        return Err(invalid_discovery_id(discovery_id));
    }
    validate_relative_manifest_path(stored_path).map_err(PrdError::Storage)?;
    let relative = Path::new(PRD_DISCOVERY_ROOT)
        .join(discovery_id)
        .join(stored_path);
    let file_name = relative
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| PrdError::Storage(format!("invalid stored source path `{stored_path}`")))?
        .to_string();
    let parent = relative
        .parent()
        .ok_or_else(|| PrdError::Storage(format!("invalid stored source path `{stored_path}`")))?;
    let parent = ensure_confined_directory_for_write(project_root, parent)?;
    write_confined_file(&parent, &file_name, bytes)
}

/// Validates the manifest against the actual source bytes: recomputes every
/// digest, re-extracts intents from those bytes, and requires exact equality.
pub fn validate_sources_and_intents(
    project_root: &Path,
    discovery_id: &str,
    manifest: &PrdDiscoveryManifest,
) -> Result<(Vec<PrdSourceBinding>, Vec<DocumentIntent>), String> {
    if manifest.discovery_id != discovery_id {
        return Err(format!(
            "manifest discovery_id `{}` does not match requested discovery `{discovery_id}`",
            manifest.discovery_id
        ));
    }
    if manifest.sources.is_empty() {
        return Err("manifest records no source documents".to_string());
    }
    if manifest.ideas.len() > MAX_PRD_IDEA_CANDIDATES {
        return Err(format!(
            "manifest declares {} idea candidates, exceeding the limit of {MAX_PRD_IDEA_CANDIDATES}",
            manifest.ideas.len()
        ));
    }
    let dir = resolve_existing_discovery_dir(project_root, discovery_id)?;
    let mut source_ids = HashSet::new();
    let mut recomputed_intents = Vec::new();
    let mut bindings = Vec::new();
    for source in &manifest.sources {
        if !source_ids.insert(source.id.as_str()) {
            return Err(format!("duplicate source id `{}`", source.id));
        }
        if safe_stored_name(0, &source.filename).is_empty() {
            return Err(format!("source `{}` has an invalid filename", source.id));
        }
        let bytes = read_confined_source(&dir, &source.stored_path)?;
        let actual_digest = sha256_bytes(&bytes);
        if actual_digest != source.sha256 {
            return Err(format!(
                "source `{}` digest mismatch: manifest records {} but the stored bytes hash to {actual_digest}",
                source.filename, source.sha256
            ));
        }
        if source.byte_len != bytes.len() {
            return Err(format!(
                "source `{}` byte length mismatch: manifest records {} bytes but the stored file has {}",
                source.filename,
                source.byte_len,
                bytes.len()
            ));
        }
        let actual_format = SourceFormat::from_filename(&source.filename).ok_or_else(|| {
            format!(
                "source `{}` has an unsupported filename extension",
                source.filename
            )
        })?;
        if source.format != actual_format {
            return Err(format!(
                "source `{}` format mismatch: manifest records {} but the filename implies {}",
                source.filename,
                source.format.as_str(),
                actual_format.as_str()
            ));
        }
        let actual_intents = extract_tangible_document_intents_versioned(
            &source.id,
            &source.filename,
            &bytes,
            manifest.extraction_version,
        )
        .map_err(|error| error.to_string())?;
        let manifest_intents: Vec<&DocumentIntent> = manifest
            .document_intents
            .iter()
            .filter(|intent| intent.source_id == source.id)
            .collect();
        if manifest_intents.len() != actual_intents.len() {
            return Err(format!(
                "source `{}` re-extraction produced {} intents but the manifest declares {}",
                source.filename,
                actual_intents.len(),
                manifest_intents.len()
            ));
        }
        for (declared, actual) in manifest_intents.iter().zip(actual_intents.iter()) {
            if declared.id != actual.id
                || declared.locator != actual.locator
                || declared.statement != actual.statement
            {
                return Err(format!(
                    "source `{}` intent `{}` does not match deterministic re-extraction (expected id `{}` at `{}` with statement `{}`)",
                    source.filename, declared.id, actual.id, actual.locator, actual.statement
                ));
            }
            recomputed_intents.push(actual.clone());
        }
        bindings.push(PrdSourceBinding {
            id: source.id.clone(),
            filename: source.filename.clone(),
            format: source.format,
            sha256: actual_digest,
        });
    }
    if manifest.document_intents.len() != recomputed_intents.len() {
        return Err(format!(
            "manifest declares {} document intents but source re-extraction found {}",
            manifest.document_intents.len(),
            recomputed_intents.len()
        ));
    }
    Ok((bindings, recomputed_intents))
}

fn generate_prd_evidence_module(
    discovery_id: &str,
    bindings: &[PrdSourceBinding],
    sources: &[SourceDocument],
    intents: &[DocumentIntent],
    ideas: &[IdeaCandidate],
) -> String {
    let mut module = String::new();
    module.push_str(
        "module\nprelude\npublic import Init.Data.List.Basic\npublic import Unicron.PrdDiscovery\n\
         set_option maxRecDepth 1000000\n\
         @[expose] public section\n\nnamespace UnicronPrdGenerated\nopen Unicron.PrdDiscovery\n\n",
    );
    // Resolve each distinct non-empty statement string to a numeric statement
    // id once in the trusted generator. The kernel proof also checks the
    // covered document canonical statement string against the idea intent
    // canonical string, so the statement-id comparison is an indexed binding
    // rather than a substitute for statement equality.
    let mut statement_ids: HashMap<String, usize> = HashMap::new();
    let mut next_statement_id = 1usize;
    for intent in intents {
        let key = canonical_statement_key(&intent.statement);
        if !key.is_empty() && !statement_ids.contains_key(&key) {
            statement_ids.insert(key, next_statement_id);
            next_statement_id += 1;
        }
    }
    for idea in ideas {
        let key = canonical_statement_key(&idea.intent);
        if !key.is_empty() && !statement_ids.contains_key(&key) {
            statement_ids.insert(key, next_statement_id);
            next_statement_id += 1;
        }
    }
    let statement_id_of = |statement: &str| -> usize {
        let key = canonical_statement_key(statement);
        if key.is_empty() {
            0
        } else {
            statement_ids.get(&key).copied().unwrap_or(0)
        }
    };
    let index_by_old_id: HashMap<&str, (usize, usize)> = intents
        .iter()
        .enumerate()
        .map(|(index, intent)| {
            (
                intent.id.as_str(),
                (index, statement_id_of(&intent.statement)),
            )
        })
        .collect();
    // Order evidence document intents by idea cover order so each idea's
    // resolved cover indexes are contiguous and globally index-sorted. The
    // kernel proof can then check every idea cover binding in one linear
    // traversal over documents and resolved covers.
    let mut old_to_new: Vec<Option<usize>> = vec![None; intents.len()];
    let mut ordered_old_indexes: Vec<usize> = Vec::with_capacity(intents.len());
    for idea in ideas {
        for cover in &idea.covers {
            if let Some((old_index, _)) = index_by_old_id.get(cover.as_str())
                && old_to_new[*old_index].is_none()
            {
                old_to_new[*old_index] = Some(ordered_old_indexes.len());
                ordered_old_indexes.push(*old_index);
            }
        }
    }
    for (old_index, slot) in old_to_new.iter_mut().enumerate() {
        if slot.is_none() {
            *slot = Some(ordered_old_indexes.len());
            ordered_old_indexes.push(old_index);
        }
    }
    let index_by_id: HashMap<&str, (usize, usize)> = intents
        .iter()
        .enumerate()
        .map(|(old_index, intent)| {
            (
                intent.id.as_str(),
                (
                    old_to_new[old_index].unwrap_or(intents.len()),
                    statement_id_of(&intent.statement),
                ),
            )
        })
        .collect();
    module.push_str("def evidence : Evidence := {\n");
    let _ = writeln!(module, "  discoveryId := {},", lean_string(discovery_id));
    module.push_str("  sources := [\n");
    for (index, binding) in bindings.iter().enumerate() {
        let comma = if index + 1 == bindings.len() { "" } else { "," };
        let format = sources
            .iter()
            .find(|source| source.id == binding.id)
            .map(|source| source.format)
            .unwrap_or(binding.format);
        let _ = writeln!(
            module,
            "    {{ id := {}, filename := {}, format := {}, sha256 := {} }}{comma}",
            lean_string(&binding.id),
            lean_string(&binding.filename),
            format.lean_constructor(),
            lean_string(&binding.sha256)
        );
    }
    module.push_str("  ],\n  documentIntents := [\n");
    for (index, &old_index) in ordered_old_indexes.iter().enumerate() {
        let intent = &intents[old_index];
        let comma = if index + 1 == ordered_old_indexes.len() {
            ""
        } else {
            ","
        };
        let _ = writeln!(
            module,
            "    {{ id := {}, sourceId := {}, locator := {}, statement := {}, statementId := {}, statementKey := {} }}{comma}",
            lean_string(&intent.id),
            lean_string(&intent.source_id),
            lean_string(&intent.locator),
            lean_string(&intent.statement),
            statement_id_of(&intent.statement),
            canonical_statement_key_literal(&canonical_statement_key(&intent.statement))
        );
    }
    module.push_str("  ],\n  ideas := [\n");
    for (index, idea) in ideas.iter().enumerate() {
        let comma = if index + 1 == ideas.len() { "" } else { "," };
        let mut resolved: Vec<(usize, &str, usize)> = idea
            .covers
            .iter()
            .map(|cover| match index_by_id.get(cover.as_str()) {
                Some((cover_index, statement_id)) => (*cover_index, cover.as_str(), *statement_id),
                None => (intents.len(), cover.as_str(), 0),
            })
            .collect();
        resolved.sort_by_key(|(cover_index, _, _)| *cover_index);
        let covers = resolved
            .iter()
            .map(|(_, cover, _)| lean_string(cover))
            .collect::<Vec<_>>()
            .join(", ");
        let cover_indexes: Vec<String> = resolved
            .iter()
            .map(|(cover_index, _, _)| cover_index.to_string())
            .collect();
        let cover_statement_ids: Vec<String> = resolved
            .iter()
            .map(|(_, _, statement_id)| statement_id.to_string())
            .collect();
        let statement_id = statement_id_of(&idea.intent);
        let acceptance = idea
            .acceptance
            .iter()
            .map(|item| lean_string(item))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            module,
            "    {{ id := {}, title := {}, intent := {}, covers := [{}], coverIndexes := [{}], coverStatementIds := [{}], statementId := {}, intentKey := {}, acceptance := [{}] }}{comma}",
            lean_string(&idea.id),
            lean_string(&idea.title),
            lean_string(&idea.intent),
            covers,
            cover_indexes.join(", "),
            cover_statement_ids.join(", "),
            statement_id,
            canonical_statement_key_literal(&canonical_statement_key(&idea.intent)),
            acceptance
        );
    }
    module.push_str("  ]\n}\n\nend UnicronPrdGenerated\n\nend\n");
    module
}

/// The deterministic theorem names proved for a verified discovery.
pub fn proof_theorem_names() -> Vec<String> {
    [
        "all_document_intents_covered",
        "all_document_intents_covered_exactly_once",
        "all_covers_known",
        "all_ideas_atomic_nonempty",
        "all_idea_intents_match_documents",
        "coverage_complete",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

fn generate_prd_proof_module() -> String {
    let mut module = String::new();
    module.push_str(
        "module\nprelude\npublic import Init.Data.List.Basic\npublic import Unicron.PrdDiscovery\n\
         public import UnicronPrdGenerated\npublic section\n\n",
    );
    module.push_str("set_option maxRecDepth 1000000\n");
    module.push_str("set_option exponentiation.threshold 1000000\n");
    module.push_str("namespace UnicronPrdProofs\nopen Unicron.PrdDiscovery\n");
    for (name, predicate) in [
        ("all_document_intents_covered", "allDocumentIntentsCovered"),
        (
            "all_document_intents_covered_exactly_once",
            "allDocumentIntentsCoveredExactlyOnce",
        ),
        ("all_covers_known", "allCoversKnown"),
        ("all_ideas_atomic_nonempty", "allIdeasAtomicNonempty"),
        (
            "all_idea_intents_match_documents",
            "allIdeaIntentsMatchDocuments",
        ),
    ] {
        let _ = writeln!(
            module,
            "theorem {name} : UnicronPrdGenerated.evidence.{predicate} = true := by decide"
        );
    }
    let _ = writeln!(
        module,
        "theorem coverage_complete : UnicronPrdGenerated.evidence.proofHolds = true := by decide"
    );
    module.push_str("end UnicronPrdProofs\n\nend\n");
    module
}

fn prd_check_theorem_names() -> Vec<String> {
    [
        "check_discovery_id",
        "check_sources_present",
        "check_all_document_intents_covered",
        "check_all_document_intents_covered_exactly_once",
        "check_all_covers_known",
        "check_all_ideas_atomic_nonempty",
        "check_all_idea_intents_match_documents",
        "check_coverage_complete",
    ]
    .into_iter()
    .map(|name| format!("UnicronPrdCheck.{name}"))
    .collect()
}

fn generate_prd_check_module(discovery_id: &str) -> String {
    let mut module = String::new();
    module.push_str(
        "module\nprelude\npublic import Init.Data.List.Basic\npublic import Unicron.PrdDiscovery\n\
         public import UnicronPrdGenerated\nimport PrdDiscoveryProofs\npublic section\n\n\
         namespace UnicronPrdCheck\n\n",
    );
    let _ = writeln!(
        module,
        "theorem check_discovery_id : UnicronPrdGenerated.evidence.discoveryId = {} := by decide",
        lean_string(discovery_id)
    );
    module.push_str(
        "theorem check_sources_present : UnicronPrdGenerated.evidence.sources.length > 0 := by decide\n",
    );
    for (check_name, proof_name, predicate) in [
        (
            "check_all_document_intents_covered",
            "all_document_intents_covered",
            "allDocumentIntentsCovered",
        ),
        (
            "check_all_document_intents_covered_exactly_once",
            "all_document_intents_covered_exactly_once",
            "allDocumentIntentsCoveredExactlyOnce",
        ),
        (
            "check_all_covers_known",
            "all_covers_known",
            "allCoversKnown",
        ),
        (
            "check_all_ideas_atomic_nonempty",
            "all_ideas_atomic_nonempty",
            "allIdeasAtomicNonempty",
        ),
        (
            "check_all_idea_intents_match_documents",
            "all_idea_intents_match_documents",
            "allIdeaIntentsMatchDocuments",
        ),
    ] {
        let _ = writeln!(
            module,
            "theorem {check_name} : UnicronPrdGenerated.evidence.{predicate} = true := UnicronPrdProofs.{proof_name}"
        );
    }
    module.push_str(
        "theorem check_coverage_complete : UnicronPrdGenerated.evidence.proofHolds = true := UnicronPrdProofs.coverage_complete\n",
    );
    module.push_str("\nend UnicronPrdCheck\n\nend\n");
    module
}

fn execute_prd_lean_check(
    lean_bin: &Path,
    discovery_id: &str,
    proof_source: &str,
    evidence_source: &str,
    check_source: &str,
) -> Result<(String, String), String> {
    let _guard = PRD_VERIFICATION_LOCK
        .lock()
        .map_err(|_| "PRD discovery verification lock was poisoned".to_string())?;
    isolated_runtime_available()?;
    let report_source =
        generate_axiom_report_module("PrdDiscoveryCheck", &prd_check_theorem_names());
    let deadline = Instant::now() + LEAN_CHECK_TIMEOUT;
    let work_dir: PathBuf =
        std::env::temp_dir().join(format!("unicron-prd-proof-{}", Uuid::new_v4()));
    let trusted_dir = work_dir.join("trusted");
    let proof_dir = work_dir.join("proof");
    let check_dir = work_dir.join("check");
    let report_dir = work_dir.join("report");
    std::fs::create_dir_all(trusted_dir.join("Unicron"))
        .map_err(|error| format!("could not create PRD proof work directory: {error}"))?;
    std::fs::create_dir_all(&proof_dir)
        .map_err(|error| format!("could not create PRD proof work directory: {error}"))?;
    std::fs::create_dir_all(&report_dir)
        .map_err(|error| format!("could not create PRD proof work directory: {error}"))?;
    set_directory_mode(&work_dir, 0o755)?;
    set_directory_mode(&trusted_dir, 0o755)?;
    set_directory_mode(&report_dir, 0o755)?;
    let result = (|| -> Result<(String, String), String> {
        std::fs::write(
            trusted_dir.join("Unicron/PrdDiscovery.lean"),
            wrap_trusted_library_module(PRD_LEAN_LIBRARY_SOURCE),
        )
        .map_err(|error| format!("could not write PRD Lean library: {error}"))?;
        std::fs::write(
            trusted_dir.join("UnicronPrdGenerated.lean"),
            evidence_source,
        )
        .map_err(|error| format!("could not write PRD generated evidence: {error}"))?;
        std::fs::write(trusted_dir.join("PrdDiscoveryCheck.lean"), check_source)
            .map_err(|error| format!("could not write PRD checker module: {error}"))?;
        std::fs::write(report_dir.join("PrdAxiomCheck.lean"), report_source)
            .map_err(|error| format!("could not write PRD axiom report module: {error}"))?;
        std::fs::write(proof_dir.join("PrdDiscoveryProofs.lean"), proof_source)
            .map_err(|error| format!("could not write PRD proof module: {error}"))?;
        make_world_readable(&trusted_dir);
        make_world_readable(&report_dir);

        let version_output = run_lean_command(
            lean_bin,
            &[&trusted_dir],
            false,
            &trusted_dir,
            &["--version"],
            deadline,
        )
        .map_err(|error| format!("PRD discovery Lean unavailable: {error}"))?;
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
            &[
                "-o",
                "Unicron/PrdDiscovery.olean",
                "Unicron/PrdDiscovery.lean",
            ],
            deadline,
        )?);
        transcript.push('\n');
        transcript.push_str(&run_lean_command(
            lean_bin,
            &[&trusted_dir],
            false,
            &trusted_dir,
            &[
                "-o",
                "UnicronPrdGenerated.olean",
                "UnicronPrdGenerated.lean",
            ],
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
            &[
                "-o",
                "proof/PrdDiscoveryProofs.olean",
                "proof/PrdDiscoveryProofs.lean",
            ],
            deadline,
        )?);
        transcript.push('\n');
        std::fs::create_dir_all(&check_dir)
            .map_err(|error| format!("could not create PRD checker directory: {error}"))?;
        prepare_untrusted_proof_directory(&check_dir)?;
        transcript.push_str(&run_lean_command(
            lean_bin,
            &[&trusted_dir, &proof_dir],
            true,
            &work_dir,
            &[
                "-o",
                "check/PrdDiscoveryCheck.olean",
                "trusted/PrdDiscoveryCheck.lean",
            ],
            deadline,
        )?);
        transcript.push('\n');
        let check_output = run_lean_command(
            lean_bin,
            &[&trusted_dir, &check_dir],
            true,
            &work_dir,
            &["report/PrdAxiomCheck.lean"],
            deadline,
        )?;
        validate_axiom_reports(&check_output, &prd_check_theorem_names())?;
        transcript.push_str(&check_output);
        if !transcript.ends_with('\n') {
            transcript.push('\n');
        }
        let marker = format!("UNICRON_PRD_DISCOVERY_VERIFIED {discovery_id}");
        transcript.push_str(&marker);
        transcript.push('\n');
        Ok((lean_version, truncate_output(&transcript)))
    })();
    let _ = std::fs::remove_dir_all(&work_dir);
    result
}

fn structural_proof_result(
    discovery_id: &str,
    sources: &[PrdSourceBinding],
    manifest: &PrdDiscoveryManifest,
    lean_version: Option<String>,
    output: Option<String>,
) -> PrdDiscoveryProofResult {
    let gaps = coverage_gaps(manifest);
    if gaps.is_empty() {
        PrdDiscoveryProofResult::verified(
            discovery_id,
            proof_theorem_names(),
            sources.to_vec(),
            manifest.document_intents.len(),
            manifest.ideas.len(),
            lean_version,
            output,
        )
    } else {
        let mut result = PrdDiscoveryProofResult::failed(
            discovery_id,
            format!("PRD discovery coverage proof failed: {}", gaps.join("; ")),
        );
        result.sources = sources.to_vec();
        result.document_intents = manifest.document_intents.len();
        result.ideas = manifest.ideas.len();
        result
    }
}

/// Validates the manifest against actual stored sources and applies the same
/// deterministic coverage predicate the Lean proof checks, without invoking
/// Lean. Used by the in-memory test harness and as a preflight before Lean.
pub fn verify_prd_discovery_structure(
    project_root: &Path,
    discovery_id: &str,
) -> PrdDiscoveryProofResult {
    if !valid_discovery_id(discovery_id) {
        return PrdDiscoveryProofResult::failed(
            discovery_id,
            format!("invalid PRD discovery id `{discovery_id}`"),
        );
    }
    let manifest = match load_manifest(project_root, discovery_id) {
        Ok(manifest) => manifest,
        Err(error) => return PrdDiscoveryProofResult::failed(discovery_id, error),
    };
    let (bindings, _intents) =
        match validate_sources_and_intents(project_root, discovery_id, &manifest) {
            Ok(bound) => bound,
            Err(error) => return PrdDiscoveryProofResult::failed(discovery_id, error),
        };
    structural_proof_result(discovery_id, &bindings, &manifest, None, None)
}

/// Verifies a PRD discovery with Lean 4 against the actual stored source
/// documents. `lean_bin` is resolved by the caller; core reads no environment.
pub fn verify_prd_discovery(
    project_root: &Path,
    discovery_id: &str,
    lean_bin: &Path,
) -> PrdDiscoveryProofResult {
    if !valid_discovery_id(discovery_id) {
        return PrdDiscoveryProofResult::failed(
            discovery_id,
            format!("invalid PRD discovery id `{discovery_id}`"),
        );
    }
    let manifest = match load_manifest(project_root, discovery_id) {
        Ok(manifest) => manifest,
        Err(error) => return PrdDiscoveryProofResult::failed(discovery_id, error),
    };
    let (bindings, intents) =
        match validate_sources_and_intents(project_root, discovery_id, &manifest) {
            Ok(bound) => bound,
            Err(error) => return PrdDiscoveryProofResult::failed(discovery_id, error),
        };
    let preflight = structural_proof_result(discovery_id, &bindings, &manifest, None, None);
    if !preflight.verified {
        return preflight;
    }
    let evidence_source = generate_prd_evidence_module(
        discovery_id,
        &bindings,
        &manifest.sources,
        &intents,
        &manifest.ideas,
    );
    let proof_source = generate_prd_proof_module();
    let check_source = generate_prd_check_module(discovery_id);
    match execute_prd_lean_check(
        lean_bin,
        discovery_id,
        &proof_source,
        &evidence_source,
        &check_source,
    ) {
        Ok((lean_version, output)) => PrdDiscoveryProofResult::verified(
            discovery_id,
            proof_theorem_names(),
            bindings,
            manifest.document_intents.len(),
            manifest.ideas.len(),
            Some(lean_version),
            Some(output),
        ),
        Err(error) => {
            let mut result = PrdDiscoveryProofResult::failed(discovery_id, error);
            result.sources = bindings;
            result.document_intents = manifest.document_intents.len();
            result.ideas = manifest.ideas.len();
            result
        }
    }
}

/// Returns the generated Lean proof/evidence/checker modules for a stored
/// discovery (useful for audit and deterministic tests).
pub fn generate_prd_lean_modules(
    project_root: &Path,
    discovery_id: &str,
) -> Result<(String, String, String), String> {
    let manifest = load_manifest(project_root, discovery_id)?;
    let (bindings, intents) = validate_sources_and_intents(project_root, discovery_id, &manifest)?;
    Ok((
        generate_prd_proof_module(),
        generate_prd_evidence_module(
            discovery_id,
            &bindings,
            &manifest.sources,
            &intents,
            &manifest.ideas,
        ),
        generate_prd_check_module(discovery_id),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn zip_bytes(entries: &[(&str, &str)]) -> Vec<u8> {
        let raw: Vec<(&str, &[u8])> = entries
            .iter()
            .map(|(name, content)| (*name, content.as_bytes()))
            .collect();
        zip_bytes_raw(&raw)
    }

    fn zip_bytes_raw(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut archive = zip::ZipWriter::new(&mut cursor);
            let options = SimpleFileOptions::default();
            for (name, content) in entries {
                archive.start_file(*name, options).unwrap();
                archive.write_all(content).unwrap();
            }
            archive.finish().unwrap();
        }
        cursor.into_inner()
    }

    fn compressed_drawio_page(inner: &str) -> String {
        let mut encoder =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(inner.as_bytes()).unwrap();
        base64::engine::general_purpose::STANDARD.encode(encoder.finish().unwrap())
    }

    #[test]
    fn supported_formats_and_bounds() {
        for (name, format) in [
            ("prd.md", SourceFormat::Markdown),
            ("prd.markdown", SourceFormat::Markdown),
            ("prd.pdf", SourceFormat::Pdf),
            ("prd.docx", SourceFormat::Word),
            ("prd.pptx", SourceFormat::Powerpoint),
            ("prd.xlsx", SourceFormat::Excel),
            ("prd.drawio", SourceFormat::Drawio),
            ("prd.html", SourceFormat::Web),
            ("prd.htm", SourceFormat::Web),
            ("prd.xhtml", SourceFormat::Web),
            ("prd.xml", SourceFormat::Xml),
        ] {
            assert_eq!(SourceFormat::from_filename(name), Some(format), "{name}");
        }
        assert_eq!(SourceFormat::from_filename("prd.exe"), None);
        assert_eq!(SourceFormat::from_filename("prd.doc"), None);
    }

    #[test]
    fn tangible_outcome_classifier_accepts_deliverables_and_rejects_non_tangible() {
        for statement in [
            "The system SHALL implement the core movement rules in source code.",
            "The QA suite MUST verify every requirement with deterministic tests.",
            "The documentation MUST include a README guide and changelog.",
            "The audio engine MUST play original cues with authentic pitch.",
            "The dashboard SHALL render a responsive layout.",
            "The CLI MUST expose an export command.",
            "The input API MUST accept directional events.",
            "The system SHALL configure foundation build settings.",
            "The service SHALL persist game state to the database schema.",
            "The system MUST write audit logs and coverage reports.",
            "The system SHALL provide documentation metadata and a glossary.",
            "Step 1: The system SHALL document metadata and glossary.",
            "The network interface MUST buffer four-way directional turns.",
            "The system SHALL accept XML documents.",
            "| INP-01 | The input API MUST accept four-way directional events. | MUST |",
            "The player MUST move the character with arrow keys.",
            "Admins MUST approve submitted proposals.",
            "The hero controller MUST implement movement logic in source code.",
            "The game is configurable through a YAML schema.",
            "The API MUST return user-friendly error messages.",
            "The service SHALL provide a simple health endpoint.",
            "The API MUST respond with a simple error payload.",
            "The system SHALL emit user-friendly diagnostics.",
            "The CLI MUST expose a simple diagnostic command.",
            "The service MUST serve a simple health route.",
            "The UI MUST show a simple error message.",
        ] {
            assert!(
                is_tangible_outcome(statement),
                "expected tangible outcome for: {statement}"
            );
        }

        for statement in [
            "| Field | Value |",
            "Owner | Scope",
            "| ID | Requirement | Priority |",
            "| Document title | Pac-Man maze chase |",
            "| Requirement | Description | Acceptance Criteria | Priority |",
            "Document version | 1.2",
            "| Change | Date | Owner |",
            "Revision history",
            "Open questions",
            "Table of Contents",
            "- [Overview](#overview)",
            "Owner: Alice",
            "Date: 2026-12-31",
            "Status: Draft",
            "Version: 1.0",
            "This document describes the game concept.",
            "This document provides an overview of the project.",
            "Overview: This document describes the game concept.",
            "Pac-Man is a classic maze-chase game.",
            "The story follows a hero who builds a village.",
            "Once upon a time there was a maze.",
            "The game features a maze-chase mechanic.",
            "The game MUST be fun.",
            "The game MUST be fun to play.",
            "Players SHOULD feel immersed/nostalgic.",
            "The audio MUST feel nostalgic.",
            "Players SHOULD experience joy.",
            "The application MUST be user-friendly.",
            "Users SHOULD feel happy.",
            "Users MAY feel happy.",
            "Users MUST be happy.",
            "Users SHOULD experience joy.",
            "Users SHALL experience happiness.",
            "Users EXPERIENCE joy",
            "The system SHOULD feel responsive.",
            "The provider is friendly.",
            "Just a sentence.",
        ] {
            assert!(
                !is_tangible_outcome(statement),
                "expected non-tangible rejection for: {statement}"
            );
        }
    }

    #[test]
    fn tangible_outcome_classifier_filters_table_scenario_and_glossary_fragments() {
        for statement in [
            "| INP-01 | The input API MUST accept directional events. | MUST |",
            "| G-01 | **Collect ghost behaviors** in a table | MUST |",
            "| INP-02 | The input API SHALL accept directional events. | SHALL |",
            "| INP-03 | The input API SHOULD accept directional events. | SHOULD |",
            "| INP-04 | The input API MAY accept directional events. | MAY |",
            "| INP-05 | The input API MUST NOT drop directional events. | MUST NOT |",
            "- The QA suite MUST verify every requirement with deterministic tests.",
            "The system SHALL ingest XML requirements.",
        ] {
            assert!(
                is_tangible_outcome(statement),
                "expected deliverable requirement: {statement}"
            );
        }

        for statement in [
            "| Step (half-tick gameplay step) | A single game update advances movement and timers. |",
            "| waka-core | Rust library implementing the core simulation engine. |",
            "| Energizer | P |",
            "| TC-GHO-15 | [V1] | 0xFF | The system SHALL chase the player |",
            "| TC-001 | Verify the system MUST render the screen |",
            "Scenario: player moves right",
            "Scenario: The system MUST render a screen",
            "scenario: lowercase scenario fragment",
            "Given a verified discovery",
            "given a verified discovery",
            "When the user clicks start",
            "when the user clicks start",
            "Then the screen updates",
            "then the screen updates",
            "- Scenario: bulleted acceptance fragment",
        ] {
            assert!(
                !is_tangible_outcome(statement),
                "expected rejection for: {statement}"
            );
        }
    }

    #[test]
    fn tangible_outcome_classifier_handles_narrative_content_and_measurable_constraints() {
        for statement in [
            "The UI MUST display the text \"Once upon a time\".",
            "The documentation MUST document the backstory.",
            "The UI MUST display the narrative \"Once upon a time there was a maze.\"",
            "The UI MUST be responsive within 100 ms.",
            "The UI MUST be responsive within 100ms.",
            "The dashboard MUST stay responsive at 60 fps.",
            "The system MUST feel responsive within 100 ms.",
        ] {
            assert!(
                is_tangible_outcome(statement),
                "expected tangible outcome for: {statement}"
            );
        }

        for statement in [
            "The story follows a hero who builds a village.",
            "Once upon a time there was a maze.",
            "The game MUST be fun.",
            "The application MUST be user-friendly.",
        ] {
            assert!(
                !is_tangible_outcome(statement),
                "expected non-tangible rejection for: {statement}"
            );
        }
    }

    #[test]
    fn table_row_detection_distinguishes_prose_escaped_pipes_and_code_spans() {
        let prose = "The parser must accept a|b as alternation.";
        assert!(!is_markdown_table_row(prose));
        assert!(!is_non_deliverable_table_row(prose));
        assert!(is_tangible_outcome(prose), "{prose}");

        for statement in [
            r"The parser must accept a\|b as a literal sequence.",
            "The parser must accept `a|b` as alternation.",
            "The parser must accept ``a|`b`|c`` as alternation.",
        ] {
            assert!(!is_markdown_table_row(statement), "{statement}");
            assert!(is_tangible_outcome(statement), "{statement}");
        }

        for statement in [
            "| ID | Requirement | PRIORITY |",
            "| TC-001 | Verify the system MUST render the screen |",
            "| The parser SHALL accept a\\|b | MUST |",
            "Requirement | Description | Priority",
        ] {
            assert!(is_markdown_table_row(statement), "{statement}");
        }
        assert!(is_non_deliverable_table_row(
            "| ID | Requirement | PRIORITY |"
        ));
        assert!(!is_non_deliverable_table_row(
            "| The parser SHALL accept inputs. | MUST |"
        ));
    }

    #[test]
    fn metadata_keyed_normative_table_row_is_tangible_and_header_stays_skipped() {
        let row = "| Status | The UI MUST render a status badge. |";
        assert!(is_tangible_outcome(row), "{row}");

        let md =
            b"| Field | Value |\n| --- | --- |\n| Status | The UI MUST render a status badge. |\n";
        let intents = extract_tangible_document_intents("src-01", "prd.md", md).unwrap();
        assert_eq!(intents.len(), 1, "{intents:?}");
        assert_eq!(intents[0].statement, row);
        assert!(
            intents[0]
                .statement
                .contains("The UI MUST render a status badge.")
        );
        assert!(!intents.iter().any(|intent| {
            intent.statement.contains("Field") || intent.statement.contains("Value")
        }));

        let prepared = prepare_discovery(
            "prd-status-row",
            vec![PrdFile {
                filename: "prd.md".to_string(),
                bytes: md.to_vec(),
            }],
            Vec::new(),
        )
        .unwrap();
        assert_eq!(prepared.manifest.document_intents, intents);
        assert_eq!(
            prepared.manifest.ideas.len(),
            1,
            "{:?}",
            prepared.manifest.ideas
        );
        assert!(
            prepared.manifest.ideas[0]
                .acceptance
                .iter()
                .any(|acceptance| acceptance.contains("The UI MUST render a status badge."))
        );
        assert!(
            coverage_gaps(&prepared.manifest).is_empty(),
            "{:?}",
            coverage_gaps(&prepared.manifest)
        );
    }

    #[test]
    fn multi_pipe_prose_is_not_treated_as_a_markdown_table_row() {
        for statement in [
            "The parser must accept a||b as logical alternation.",
            "The CLI must support foo | bar | baz pipelines.",
        ] {
            assert!(!is_markdown_table_row(statement), "{statement}");
            assert!(!is_non_deliverable_table_row(statement), "{statement}");
            assert!(is_tangible_outcome(statement), "{statement}");

            let md = format!("{statement}\n");
            let intents =
                extract_tangible_document_intents("src-01", "prd.md", md.as_bytes()).unwrap();
            assert_eq!(intents.len(), 1, "{statement}: {intents:?}");
            assert_eq!(intents[0].statement, statement);

            let prepared = prepare_discovery(
                "prd-pipe-prose",
                vec![PrdFile {
                    filename: "prd.md".to_string(),
                    bytes: md.into_bytes(),
                }],
                Vec::new(),
            )
            .unwrap();
            assert_eq!(prepared.manifest.document_intents.len(), 1);
            assert!(
                coverage_gaps(&prepared.manifest).is_empty(),
                "{:?}",
                coverage_gaps(&prepared.manifest)
            );
        }

        // Actual Markdown tables still carry table context, including
        // two-column rows, while metadata-only rows remain filtered out.
        let table = b"| Requirement | Details |\n| --- | --- |\n| The UI MUST render a status badge. | The badge MUST appear within 100 ms. |\n";
        let intents = extract_tangible_document_intents("src-01", "prd.md", table).unwrap();
        assert_eq!(intents.len(), 1, "{intents:?}");
        assert_eq!(
            intents[0].statement,
            "| The UI MUST render a status badge. | The badge MUST appear within 100 ms. |"
        );

        let metadata_table = b"| Field | Value |\n| --- | --- |\n| Owner | Alice |\n";
        let intents =
            extract_tangible_document_intents("src-01", "prd.md", metadata_table).unwrap();
        assert!(intents.is_empty(), "{intents:?}");
    }

    #[test]
    fn tangible_extraction_keeps_pipe_prose_and_performance_only_prds() {
        let md = b"The parser must accept a|b as alternation.\n";
        let intents = extract_tangible_document_intents("src-01", "prd.md", md).unwrap();
        assert_eq!(intents.len(), 1, "{intents:?}");
        assert_eq!(
            intents[0].statement,
            "The parser must accept a|b as alternation."
        );

        let perf = b"Latency MUST be below 200 ms.\nMemory usage MUST stay under 256 MB.\n";
        let intents = extract_tangible_document_intents("src-01", "prd.md", perf).unwrap();
        assert_eq!(intents.len(), 2, "{intents:?}");
        assert_eq!(intents[0].statement, "Latency MUST be below 200 ms.");
        assert_eq!(intents[1].statement, "Memory usage MUST stay under 256 MB.");
    }

    #[test]
    fn tangible_extraction_accepts_concrete_requested_predicates_despite_adjectives() {
        let md = b"The API MUST return user-friendly error messages.\n\
The service SHALL provide a simple health endpoint.\n";
        let intents = extract_tangible_document_intents("src-01", "prd.md", md).unwrap();
        assert_eq!(intents.len(), 2, "{intents:?}");
        assert_eq!(intents[0].id, "src-01-i1");
        assert_eq!(
            intents[0].statement,
            "The API MUST return user-friendly error messages."
        );
        assert_eq!(intents[1].id, "src-01-i2");
        assert_eq!(
            intents[1].statement,
            "The service SHALL provide a simple health endpoint."
        );

        let prepared = prepare_discovery(
            "prd-requested",
            vec![PrdFile {
                filename: "prd.md".to_string(),
                bytes: md.to_vec(),
            }],
            Vec::new(),
        )
        .unwrap();
        assert_eq!(prepared.manifest.document_intents, intents);
    }

    #[test]
    fn aspirational_feel_and_experience_only_uploads_have_no_tangible_intents() {
        for statement in [
            "Users SHOULD feel happy.",
            "Users MAY feel happy",
            "Users EXPERIENCE joy",
            "Users SHALL experience happiness.",
            "The system SHOULD feel responsive.",
        ] {
            let md = format!("{statement}\n");
            let intents =
                extract_tangible_document_intents("src-01", "prd.md", md.as_bytes()).unwrap();
            assert!(intents.is_empty(), "{statement}: {intents:?}");
            let files = vec![PrdFile {
                filename: "prd.md".to_string(),
                bytes: md.into_bytes(),
            }];
            let err = prepare_discovery("prd-aspirational", files, Vec::new()).unwrap_err();
            assert!(
                matches!(err, PrdError::NoTangibleIntents),
                "{statement}: {err:?}"
            );
        }
    }

    #[test]
    fn tangible_outcome_retains_normative_measurable_constraints() {
        for statement in [
            "Latency MUST be below 200 ms.",
            "Throughput SHALL be at least 1000 requests per second.",
            "Memory usage MUST stay under 256 MB.",
            "Cold start MUST NOT exceed 500 ms.",
            "Payload size MUST remain below 64 KB.",
        ] {
            assert!(
                is_tangible_outcome(statement),
                "expected measurable constraint retention for: {statement}"
            );
        }

        for statement in [
            "Latency is measured in milliseconds.",
            "The game MUST be fun.",
            "The API is a network interface.",
        ] {
            assert!(
                !is_tangible_outcome(statement),
                "expected measurable-constraint rejection for: {statement}"
            );
        }
    }

    #[test]
    fn tangible_outcome_classifier_recognizes_security_behaviors_and_rejects_definitions() {
        for statement in [
            "The system MUST encrypt passwords at rest.",
            "The application SHALL decrypt archived records.",
            "The service MUST hash user passwords with bcrypt.",
            "Passwords MUST be hashed before storage.",
            "The system MUST frobnicate thresholds safely.",
        ] {
            assert!(
                is_tangible_outcome(statement),
                "expected tangible behavior for: {statement}"
            );
            let words = normalized_words(statement);
            assert!(
                has_tangible_term(&words),
                "expected tangible term/behavior for: {statement}"
            );
        }

        for statement in [
            "The API is a network interface.",
            "The dashboard is a panel.",
        ] {
            assert!(
                !is_tangible_outcome(statement),
                "expected descriptive definition rejection for: {statement}"
            );
        }

        for statement in [
            "Implement CSV export.",
            "Encrypt passwords at rest.",
            "The game is configurable through a YAML schema.",
        ] {
            assert!(
                is_tangible_outcome(statement),
                "expected requested deliverable for: {statement}"
            );
        }
    }

    #[test]
    fn tangible_extraction_filters_before_preferring_atoms_and_keeps_ids_contiguous() {
        let md = b"- Owner: Alice\n\nImplement CSV export.\n";
        let intents = extract_tangible_document_intents("src-01", "prd.md", md).unwrap();
        assert_eq!(intents.len(), 1, "{intents:?}");
        assert_eq!(intents[0].id, "src-01-i1");
        assert_eq!(intents[0].statement, "Implement CSV export.");
        assert_eq!(
            extract_tangible_document_intents("src-01", "prd.md", md).unwrap(),
            intents
        );

        let md_multi =
            b"- Owner: Alice\n- Status: Draft\n\nImplement CSV export.\nGenerate a summary report.\n";
        let intents = extract_tangible_document_intents("src-01", "prd.md", md_multi).unwrap();
        assert_eq!(intents.len(), 2, "{intents:?}");
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.id.as_str())
                .collect::<Vec<_>>(),
            vec!["src-01-i1", "src-01-i2"]
        );
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec!["Implement CSV export.", "Generate a summary report."]
        );
    }

    #[test]
    fn tangible_extraction_metadata_fallback_roundtrips_and_verifies_coverage() {
        let md = b"- Owner: Alice\n\nImplement CSV export.\n";
        let intents = extract_tangible_document_intents("src-01", "prd.md", md).unwrap();
        let prepared = prepare_discovery(
            "prd-fallback",
            vec![PrdFile {
                filename: "prd.md".to_string(),
                bytes: md.to_vec(),
            }],
            Vec::new(),
        )
        .unwrap();
        assert_eq!(prepared.manifest.document_intents, intents);
        assert!(
            coverage_gaps(&prepared.manifest).is_empty(),
            "{:?}",
            coverage_gaps(&prepared.manifest)
        );

        let root = tempfile::tempdir().unwrap();
        for stored in &prepared.source_files {
            write_discovery_source(
                root.path(),
                "prd-fallback",
                &stored.stored_path,
                &stored.bytes,
            )
            .unwrap();
        }
        write_manifest(root.path(), &prepared.manifest).unwrap();
        let (bindings, recomputed) =
            validate_sources_and_intents(root.path(), "prd-fallback", &prepared.manifest).unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!(recomputed, intents);
        let result = verify_prd_discovery_structure(root.path(), "prd-fallback");
        assert!(result.verified, "{:?}", result.error);
    }

    #[test]
    fn drafting_deduplicates_case_punctuation_and_whitespace_variants() {
        let intents = vec![
            intent("i-a", "The system MUST persist session state."),
            intent("i-b", "the system must persist session state"),
            intent("i-c", "The system MUST persist session-state!"),
            intent("i-d", "The system SHALL log audit events."),
        ];
        let ideas = draft_atomic_ideas(&intents);
        assert_eq!(ideas.len(), 2, "{ideas:?}");
        let merged = ideas
            .iter()
            .find(|idea| idea.covers.iter().any(|cover| cover == "i-a"))
            .expect("merged idea");
        assert_eq!(merged.intent, "The system MUST persist session state.");
        assert_eq!(merged.covers, vec!["i-a", "i-b", "i-c"]);
        let other = ideas
            .iter()
            .find(|idea| idea.covers.iter().any(|cover| cover == "i-d"))
            .expect("other idea");
        assert_eq!(other.covers, vec!["i-d"]);
        let manifest = PrdDiscoveryManifest {
            discovery_id: "prd-dedupe".to_string(),
            extraction_version: 1,
            sources: vec![SourceDocument {
                id: "src-01".to_string(),
                filename: "prd.md".to_string(),
                stored_path: "sources/01-prd.md".to_string(),
                format: SourceFormat::Markdown,
                sha256: "x".to_string(),
                byte_len: 1,
            }],
            guideline_documents: resolve_guideline_documents(None),
            document_intents: intents,
            ideas,
            proof: None,
            created_tickets: Vec::new(),
            deleted_idea_ids: Vec::new(),
        };
        assert!(
            coverage_gaps(&manifest).is_empty(),
            "{:?}",
            coverage_gaps(&manifest)
        );
    }

    #[test]
    fn canonical_statement_key_literal_is_injective_and_exact() {
        assert_eq!(canonical_statement_key_literal(""), "0");
        assert_eq!(canonical_statement_key_literal("ab"), "0x016162");
        assert_eq!(
            canonical_statement_key_literal("猫"),
            format!("0x01{}", hex::encode("猫"))
        );
        assert_ne!(
            canonical_statement_key_literal("\0a"),
            canonical_statement_key_literal("a")
        );
        assert_ne!(
            canonical_statement_key_literal("a"),
            canonical_statement_key_literal("ab")
        );
    }

    #[test]
    fn canonical_statement_key_preserves_symbols_unicode_numbers_and_literals() {
        assert_eq!(
            canonical_statement_key("The system MUST persist session-state!"),
            canonical_statement_key("The system MUST persist session state.")
        );
        assert_eq!(
            canonical_statement_key("THE SYSTEM MUST PERSIST SESSION STATE"),
            canonical_statement_key("the system must persist session state")
        );
        assert_ne!(
            canonical_statement_key("score < 10"),
            canonical_statement_key("score > 10")
        );
        assert_eq!(
            canonical_statement_key("score<10"),
            canonical_statement_key("score < 10")
        );
        assert_ne!(
            canonical_statement_key("The system MUST display 猫."),
            canonical_statement_key("The system MUST display 犬.")
        );
        assert_ne!(
            canonical_statement_key("The temperature MUST be -5."),
            canonical_statement_key("The temperature MUST be 5.")
        );
        assert_ne!(
            canonical_statement_key("The threshold MUST be +5."),
            canonical_statement_key("The threshold MUST be 5.")
        );
        assert_ne!(
            canonical_statement_key("The UI MUST display \"OK\"."),
            canonical_statement_key("The UI MUST display \"ok\".")
        );
        assert_ne!(
            canonical_statement_key("The UI MUST display \"foo-bar\"."),
            canonical_statement_key("The UI MUST display \"foo bar\".")
        );
        assert_ne!(
            canonical_statement_key("The UI MUST display \"A\"."),
            canonical_statement_key("The UI MUST display A.")
        );
    }

    #[test]
    fn canonical_statement_key_preserves_markdown_code_spans() {
        assert_ne!(
            canonical_statement_key("The UI MUST display `OK`."),
            canonical_statement_key("The UI MUST display `ok`.")
        );
        assert_ne!(
            canonical_statement_key("The UI MUST display `foo-bar`."),
            canonical_statement_key("The UI MUST display `foo bar`.")
        );
        assert_ne!(
            canonical_statement_key("The UI MUST display `A`."),
            canonical_statement_key("The UI MUST display A.")
        );
        assert_eq!(
            canonical_statement_key("The UI MUST display `OK`."),
            canonical_statement_key("the ui must display `OK`")
        );
        // Multiple-backtick delimiters preserve their literal contents,
        // including nested single backticks, verbatim.
        assert_ne!(
            canonical_statement_key("The parser MUST accept `` `OK` `` as status."),
            canonical_statement_key("The parser MUST accept `` `ok` `` as status.")
        );
        assert_ne!(
            canonical_statement_key("The parser MUST accept ``a `b` c``."),
            canonical_statement_key("The parser MUST accept ``a `c` c``.")
        );
        assert_eq!(
            canonical_statement_key("The parser MUST accept ``a `b` c``."),
            canonical_statement_key("THE PARSER MUST ACCEPT ``a `b` c``")
        );
    }

    #[test]
    fn canonical_statement_key_preserves_unary_negation_and_grouping() {
        assert_ne!(
            canonical_statement_key("The feature flag MUST be !enabled."),
            canonical_statement_key("The feature flag MUST be enabled.")
        );
        assert_ne!(
            canonical_statement_key("The check MUST reject !ready."),
            canonical_statement_key("The check MUST reject ready.")
        );
        assert_ne!(
            canonical_statement_key("The formula MUST compute (a+b)*c."),
            canonical_statement_key("The formula MUST compute a+b*c.")
        );
        assert_ne!(
            canonical_statement_key("The formula MUST compute [a+b]*c."),
            canonical_statement_key("The formula MUST compute [a+b*c].")
        );
        assert_ne!(
            canonical_statement_key("The guard MUST check !(a && b)."),
            canonical_statement_key("The guard MUST check (a && b).")
        );
    }

    #[test]
    fn drafting_keeps_code_span_and_negation_distinctions_separate() {
        let intents = vec![
            intent("i-a", "The UI MUST display `OK`."),
            intent("i-b", "The UI MUST display `ok`."),
            intent("i-c", "The system MUST accept !enabled."),
            intent("i-d", "The system MUST accept enabled."),
        ];
        let ideas = draft_atomic_ideas(&intents);
        assert_eq!(ideas.len(), 4, "{ideas:?}");
    }

    #[test]
    fn canonical_statement_key_preserves_leading_dot_decimals() {
        assert_ne!(
            canonical_statement_key("The API MUST reject scores below .5."),
            canonical_statement_key("The API MUST reject scores below 5.")
        );
        assert_eq!(
            canonical_statement_key("The API MUST reject scores below .5."),
            canonical_statement_key("THE API MUST REJECT SCORES BELOW .5")
        );
        assert_ne!(
            canonical_statement_key("The API MUST reject scores below -.5."),
            canonical_statement_key("The API MUST reject scores below .5.")
        );
        assert_ne!(
            canonical_statement_key("The API MUST reject scores below .5."),
            canonical_statement_key("The API MUST reject scores below 0.5.")
        );

        let intents = vec![
            intent("src-01-i1", "The API MUST reject scores below .5."),
            intent("src-01-i2", "The API MUST reject scores below 5."),
        ];
        let ideas = draft_atomic_ideas(&intents);
        assert_eq!(ideas.len(), 2, "{ideas:?}");
        assert_eq!(
            ideas
                .iter()
                .map(|idea| idea.covers.as_slice())
                .collect::<Vec<_>>(),
            vec![
                ["src-01-i1".to_string()].as_slice(),
                ["src-01-i2".to_string()].as_slice()
            ]
        );

        let source = SourceDocument {
            id: "src-01".to_string(),
            filename: "prd.md".to_string(),
            stored_path: "sources/01-prd.md".to_string(),
            format: SourceFormat::Markdown,
            sha256: "x".to_string(),
            byte_len: 1,
        };
        let manual_ideas = vec![
            IdeaCandidate {
                id: "idea-1".to_string(),
                title: "Below half".to_string(),
                intent: intents[0].statement.clone(),
                covers: vec!["src-01-i1".to_string()],
                acceptance: Vec::new(),
            },
            IdeaCandidate {
                id: "idea-2".to_string(),
                title: "Below five".to_string(),
                intent: intents[1].statement.clone(),
                covers: vec!["src-01-i2".to_string()],
                acceptance: Vec::new(),
            },
        ];
        let mut manifest = PrdDiscoveryManifest {
            discovery_id: "prd-decimals".to_string(),
            extraction_version: 1,
            sources: vec![source.clone()],
            guideline_documents: resolve_guideline_documents(None),
            document_intents: intents.clone(),
            ideas: manual_ideas.clone(),
            proof: None,
            created_tickets: Vec::new(),
            deleted_idea_ids: Vec::new(),
        };
        assert!(
            coverage_gaps(&manifest).is_empty(),
            "{:?}",
            coverage_gaps(&manifest)
        );
        manifest.ideas[0].intent = intents[1].statement.clone();
        let gaps = coverage_gaps(&manifest).join("\n");
        assert!(gaps.contains("does not match"), "{gaps}");

        let bindings = vec![PrdSourceBinding {
            id: "src-01".to_string(),
            filename: "prd.md".to_string(),
            format: SourceFormat::Markdown,
            sha256: "x".to_string(),
        }];
        let module = generate_prd_evidence_module(
            "prd-decimals",
            &bindings,
            &[source],
            &intents,
            &manual_ideas,
        );
        assert!(module.contains("statementId := 1"), "{module}");
        assert!(module.contains("statementId := 2"), "{module}");
    }

    #[test]
    fn canonical_statement_key_encodes_literal_and_code_span_boundaries() {
        assert_ne!(
            canonical_statement_key("The UI MUST display \"hello world\"."),
            canonical_statement_key("The UI MUST display \"hello\" world.")
        );
        assert_ne!(
            canonical_statement_key("The UI MUST display `hello world`."),
            canonical_statement_key("The UI MUST display `hello` world.")
        );
        assert_ne!(
            canonical_statement_key("The UI MUST display \"hello\"."),
            canonical_statement_key("The UI MUST display `hello`.")
        );
        assert_eq!(
            canonical_statement_key("The UI MUST display \"hello world\"."),
            canonical_statement_key("THE UI MUST DISPLAY \"hello world\"")
        );

        let quoted = "The UI MUST display \"hello world\".";
        let split = "The UI MUST display \"hello\" world.";
        let code_quoted = "The UI MUST display `hello world`.";
        let code_split = "The UI MUST display `hello` world.";
        let intents = vec![
            intent("src-01-i1", quoted),
            intent("src-01-i2", split),
            intent("src-01-i3", code_quoted),
            intent("src-01-i4", code_split),
        ];
        let ideas = draft_atomic_ideas(&intents);
        assert_eq!(ideas.len(), 4, "{ideas:?}");

        let manual_ideas = intents
            .iter()
            .enumerate()
            .map(|(index, intent)| IdeaCandidate {
                id: format!("idea-{}", index + 1),
                title: format!("Boundary {index}"),
                intent: intent.statement.clone(),
                covers: vec![intent.id.clone()],
                acceptance: Vec::new(),
            })
            .collect::<Vec<_>>();
        let source = SourceDocument {
            id: "src-01".to_string(),
            filename: "prd.md".to_string(),
            stored_path: "sources/01-prd.md".to_string(),
            format: SourceFormat::Markdown,
            sha256: "x".to_string(),
            byte_len: 1,
        };
        let mut manifest = PrdDiscoveryManifest {
            discovery_id: "prd-boundaries".to_string(),
            extraction_version: 1,
            sources: vec![source.clone()],
            guideline_documents: resolve_guideline_documents(None),
            document_intents: intents.clone(),
            ideas: manual_ideas.clone(),
            proof: None,
            created_tickets: Vec::new(),
            deleted_idea_ids: Vec::new(),
        };
        assert!(
            coverage_gaps(&manifest).is_empty(),
            "{:?}",
            coverage_gaps(&manifest)
        );
        manifest.ideas[0].intent = split.to_string();
        let gaps = coverage_gaps(&manifest).join("\n");
        assert!(gaps.contains("does not match"), "{gaps}");

        let bindings = vec![PrdSourceBinding {
            id: "src-01".to_string(),
            filename: "prd.md".to_string(),
            format: SourceFormat::Markdown,
            sha256: "x".to_string(),
        }];
        let module = generate_prd_evidence_module(
            "prd-boundaries",
            &bindings,
            &[source],
            &intents,
            &manual_ideas,
        );
        for statement_id in 1..=4 {
            assert!(
                module.contains(&format!("statementId := {statement_id}")),
                "{module}"
            );
        }
    }

    #[test]
    fn canonical_key_distinctions_flow_into_coverage_gaps_and_lean_evidence() {
        let intents = vec![
            intent("src-01-i1", "The system MUST accept score < 10."),
            intent("src-01-i2", "The system MUST accept score > 10."),
        ];
        let ideas = vec![
            IdeaCandidate {
                id: "idea-1".to_string(),
                title: "Less than ten".to_string(),
                intent: intents[0].statement.clone(),
                covers: vec!["src-01-i1".to_string()],
                acceptance: Vec::new(),
            },
            IdeaCandidate {
                id: "idea-2".to_string(),
                title: "Greater than ten".to_string(),
                intent: intents[1].statement.clone(),
                covers: vec!["src-01-i2".to_string()],
                acceptance: Vec::new(),
            },
        ];
        let source = SourceDocument {
            id: "src-01".to_string(),
            filename: "prd.md".to_string(),
            stored_path: "sources/01-prd.md".to_string(),
            format: SourceFormat::Markdown,
            sha256: "x".to_string(),
            byte_len: 1,
        };
        let mut manifest = PrdDiscoveryManifest {
            discovery_id: "prd-symbols".to_string(),
            extraction_version: 1,
            sources: vec![source.clone()],
            guideline_documents: resolve_guideline_documents(None),
            document_intents: intents.clone(),
            ideas: ideas.clone(),
            proof: None,
            created_tickets: Vec::new(),
            deleted_idea_ids: Vec::new(),
        };
        assert!(
            coverage_gaps(&manifest).is_empty(),
            "{:?}",
            coverage_gaps(&manifest)
        );
        manifest.ideas[0].intent = "The system MUST accept score > 10.".to_string();
        let gaps = coverage_gaps(&manifest).join("\n");
        assert!(gaps.contains("does not match"), "{gaps}");

        let bindings = vec![PrdSourceBinding {
            id: "src-01".to_string(),
            filename: "prd.md".to_string(),
            format: SourceFormat::Markdown,
            sha256: "x".to_string(),
        }];
        let module =
            generate_prd_evidence_module("prd-symbols", &bindings, &[source], &intents, &ideas);
        assert!(module.contains("statementId := 1"), "{module}");
        assert!(module.contains("statementId := 2"), "{module}");
    }

    #[test]
    fn markdown_extracts_normative_and_fallback_intents_deterministically() {
        let md = b"# Requirements\n\nThe system SHALL accept Markdown uploads.\n\n- Users MUST see a proof result.\n";
        let intents = extract_document_intents("src-01", "prd.md", md).unwrap();
        assert_eq!(intents.len(), 2);
        assert_eq!(
            intents[0].statement,
            "The system SHALL accept Markdown uploads."
        );
        assert_eq!(intents[1].statement, "Users MUST see a proof result.");
        let again = extract_document_intents("src-01", "prd.md", md).unwrap();
        assert_eq!(intents, again);
        let fallback = extract_document_intents("src-02", "prd.md", b"Just a sentence.").unwrap();
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].statement, "Just a sentence.");
    }

    #[test]
    fn docx_pptx_xlsx_extract_text() {
        let docx = zip_bytes(&[(
            "word/document.xml",
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>The system SHALL accept Word uploads.</w:t></w:r></w:p></w:body></w:document>"#,
        )]);
        let doc = extract_document_text("prd.docx", &docx).unwrap();
        assert!(doc.text.contains("The system SHALL accept Word uploads."));

        let pptx = zip_bytes(&[(
            "ppt/slides/slide1.xml",
            r#"<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Users MUST see slides.</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#,
        )]);
        let ppt = extract_document_text("prd.pptx", &pptx).unwrap();
        assert!(ppt.text.contains("Users MUST see slides."));

        let xlsx = zip_bytes(&[
            (
                "xl/sharedStrings.xml",
                r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><t>Requirement one</t></si></sst>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c></row></sheetData></worksheet>"#,
            ),
        ]);
        let sheet = extract_document_text("prd.xlsx", &xlsx).unwrap();
        assert!(sheet.text.contains("A1=Requirement one"), "{}", sheet.text);
    }

    #[test]
    fn drawio_xml_html_and_compressed_drawio_extract() {
        let drawio = br#"<mxfile><diagram name="Page-1"><mxGraphModel><root><mxCell id="2" value="Users SHALL export ideas."/><mxCell id="3" label="Admins MUST approve."/></root></mxGraphModel></diagram></mxfile>"#;
        let extracted = extract_document_intents("src-01", "prd.drawio", drawio).unwrap();
        assert_eq!(extracted.len(), 2);
        assert_eq!(extracted[0].statement, "Users SHALL export ideas.");
        assert_eq!(extracted[1].statement, "Admins MUST approve.");

        let inner = r#"<mxGraphModel><root><mxCell id="2" value="Users SHALL export compressed diagrams."/></root></mxGraphModel>"#;
        let mut encoder =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(inner.as_bytes()).unwrap();
        let compressed =
            base64::engine::general_purpose::STANDARD.encode(encoder.finish().unwrap());
        let compressed_drawio =
            format!(r#"<mxfile><diagram name="Page-1">{compressed}</diagram></mxfile>"#);
        let compressed_intents =
            extract_document_intents("src-02", "compressed.drawio", compressed_drawio.as_bytes())
                .unwrap();
        assert_eq!(compressed_intents.len(), 1);
        assert_eq!(
            compressed_intents[0].statement,
            "Users SHALL export compressed diagrams."
        );

        let xml = br#"<prd><requirement id="r1">The system SHALL ingest XML.</requirement><requirement id="r2">Users MUST see results.</requirement></prd>"#;
        let xml_intents = extract_document_intents("src-01", "prd.xml", xml).unwrap();
        assert_eq!(xml_intents.len(), 2);
        assert!(xml_intents[0].locator.contains("requirement"));
        assert_eq!(xml_intents[0].statement, "The system SHALL ingest XML.");

        let html = br#"<html><head><style>p{}</style><script>alert(1)</script></head><body><h1>PRD</h1><p>The system SHALL accept HTML &amp; web formats.</p><ul><li>Users MUST see results.</li></ul></body></html>"#;
        let web = extract_document_text("prd.html", html).unwrap();
        assert!(web.text.contains("accept HTML & web formats."));
        assert!(web.text.contains("Users MUST see results."));
    }

    fn minimal_pdf(text: &str) -> Vec<u8> {
        let content = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", index + 1, object).as_bytes());
        }
        let xref_offset = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
        pdf.extend_from_slice(b"0000000000 65535 f \n");
        for offset in &offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }

    #[test]
    fn pdf_extracts_text_or_fails_closed() {
        let err = extract_document_text("empty.pdf", b"").unwrap_err();
        assert!(matches!(err, PrdError::EmptyFile { .. }));
        let invalid = extract_document_text("bad.pdf", b"not a pdf").unwrap_err();
        assert!(matches!(invalid, PrdError::Extraction { .. }));

        let pdf = minimal_pdf("The system SHALL accept PDF uploads.");
        let intents = extract_document_intents("src-01", "prd.pdf", &pdf).unwrap();
        assert_eq!(intents.len(), 1);
        assert_eq!(intents[0].statement, "The system SHALL accept PDF uploads.");
        assert!(intents[0].locator.contains(":L"));
    }

    #[test]
    fn unsupported_and_oversize_inputs_refuse() {
        let err = prepare_discovery(
            "prd-test",
            vec![PrdFile {
                filename: "prd.exe".to_string(),
                bytes: vec![1],
            }],
            Vec::new(),
        )
        .unwrap_err();
        assert!(matches!(err, PrdError::UnsupportedFormat { .. }));
        assert!(matches!(
            prepare_discovery("prd-test", vec![], Vec::new()).unwrap_err(),
            PrdError::NoFiles
        ));
        let too_many: Vec<PrdFile> = (0..=MAX_PRD_FILES)
            .map(|i| PrdFile {
                filename: format!("{i}.md"),
                bytes: b"SHALL".to_vec(),
            })
            .collect();
        assert!(matches!(
            prepare_discovery("prd-test", too_many, Vec::new()).unwrap_err(),
            PrdError::TooManyFiles { .. }
        ));
    }

    #[test]
    fn drafting_partitions_intents_and_duplicate_statements_share_an_idea() {
        let intents = vec![
            DocumentIntent {
                id: "src-01-i1".to_string(),
                source_id: "src-01".to_string(),
                locator: "a".to_string(),
                statement: "The system SHALL accept Markdown.".to_string(),
            },
            DocumentIntent {
                id: "src-01-i2".to_string(),
                source_id: "src-01".to_string(),
                locator: "b".to_string(),
                statement: "Users MUST see a proof result.".to_string(),
            },
            DocumentIntent {
                id: "src-02-i1".to_string(),
                source_id: "src-02".to_string(),
                locator: "c".to_string(),
                statement: "The system SHALL accept Markdown.".to_string(),
            },
        ];
        let ideas = draft_atomic_ideas(&intents);
        assert_eq!(ideas.len(), 2);
        assert_eq!(ideas[0].covers, vec!["src-01-i1", "src-02-i1"]);
        assert_eq!(ideas[0].intent, "The system SHALL accept Markdown.");
        let manifest = PrdDiscoveryManifest {
            discovery_id: "prd-test".to_string(),
            extraction_version: 1,
            sources: Vec::new(),
            guideline_documents: resolve_guideline_documents(None),
            document_intents: intents,
            ideas,
            proof: None,
            created_tickets: Vec::new(),
            deleted_idea_ids: Vec::new(),
        };
        let gaps = coverage_gaps(&manifest);
        assert!(
            gaps.iter().all(|gap| gap.contains("source documents")),
            "{gaps:?}"
        );
        assert!(!gaps.iter().any(|gap| gap.contains("intent")), "{gaps:?}");
    }

    #[test]
    fn make_title_summarizes_markdown_table_rows_without_pipes_or_ids() {
        let title = make_title(
            "| G-01 | **Collect ghost behaviors** in a `table` | MUST |",
            0,
        );
        assert_eq!(title, "Collect ghost behaviors in a table");
        assert!(!title.contains('|'), "{title}");

        let title = make_title(
            "| INP-01 | The system SHALL accept arrow keys | SHOULD |",
            0,
        );
        assert_eq!(title, "Accept arrow keys");

        let title = make_title(
            "| TC-GHO-15 | [V1] | 0xFF | The system SHALL chase the player |",
            0,
        );
        assert_eq!(title, "Chase the player");

        assert_eq!(make_title("| Field | Value |", 0), "Field: Value");
        let title = make_title("| Document title | Pac-Man maze chase |", 0);
        assert_eq!(title, "Document title: Pac-Man maze chase");

        // Discarded priority/ID cells on requirement rows must not reappear
        // through the metadata fallback.
        assert_eq!(
            make_title("| The system SHALL accept uploads. | P0 |", 0),
            "Accept uploads"
        );
        assert_eq!(
            make_title("| REQ-1 | The system SHALL accept uploads. |", 0),
            "Accept uploads"
        );
        // Actual metadata rows still keep numeric/date-like values.
        assert_eq!(
            make_title("| Document version | 1.2 |", 0),
            "Document version: 1.2"
        );
        assert_eq!(make_title("| Date | 2026-12-31 |", 0), "Date: 2026-12-31");
        // Common High/Medium/Low priority cells are discarded rather than
        // appended to the requirement title as metadata.
        assert_eq!(
            make_title("| REQ-1 | The system SHALL accept uploads | High |", 0),
            "Accept uploads"
        );
        assert_eq!(
            make_title("| REQ-2 | The system SHALL reject archives | Medium |", 0),
            "Reject archives"
        );
        assert_eq!(
            make_title("| REQ-3 | The system SHALL record errors | low |", 0),
            "Record errors"
        );
        // Numeric priority codes are discarded like High/Medium/Low, while
        // version/date metadata rows keep their values.
        assert_eq!(make_title("| Accept uploads | P0 |", 0), "Accept uploads");
        assert_eq!(make_title("| Accept uploads | P1 |", 0), "Accept uploads");
        assert_eq!(make_title("| Accept uploads | p2 |", 0), "Accept uploads");
        assert_eq!(
            make_title("| REQ-1 | The system SHALL accept uploads | P0-P3 |", 0),
            "Accept uploads"
        );
        assert_eq!(
            make_title("| REQ-1 | The system SHALL accept uploads | P0–P3 |", 0),
            "Accept uploads"
        );
        assert_eq!(
            make_title("| Document version | 1.2 |", 0),
            "Document version: 1.2"
        );
        assert_eq!(make_title("| Date | 2026-12-31 |", 0), "Date: 2026-12-31");
    }

    #[test]
    fn make_title_recognizes_unpiped_two_column_table_rows() {
        assert!(is_markdown_table_row("REQ-1 | Accept uploads"));
        assert_eq!(make_title("REQ-1 | Accept uploads", 0), "Accept uploads");
        assert_eq!(make_title("P1 | Accept uploads", 0), "Accept uploads");
        assert_eq!(make_title("Accept uploads | P0", 0), "Accept uploads");

        // Literal single-pipe prose stays prose and is not misread as a table.
        assert!(!is_markdown_table_row("The parser must accept foo | bar"));
        assert_eq!(
            make_title("The parser must accept foo | bar", 0),
            "Accept foo | bar"
        );
        assert_eq!(
            make_title("The parser must accept foo | bar.", 0),
            "Accept foo | bar"
        );
    }

    #[test]
    fn make_title_strips_normative_boilerplate_to_concise_outcome() {
        assert_eq!(
            make_title("The system SHALL accept Markdown uploads.", 0),
            "Accept Markdown uploads"
        );
        assert_eq!(
            make_title("Faithful mode MUST render all ghosts deterministically.", 0),
            "Render all ghosts deterministically"
        );
        assert_eq!(
            make_title("Users MUST see a verified result.", 0),
            "See a verified result"
        );
        assert_eq!(
            make_title(
                "The application SHOULD persist preferences across restarts.",
                0
            ),
            "Persist preferences across restarts"
        );
        let caution = make_title("A MUST is release-blocking for release one.", 0);
        assert!(
            caution.starts_with("A MUST is release-blocking"),
            "unexpected title: {caution}"
        );
        assert_eq!(
            make_title("The system MUST NOT expose stored credentials.", 0),
            "Not expose stored credentials"
        );
        assert_eq!(
            make_title("Users SHALL NOT bypass verification.", 0),
            "Not bypass verification"
        );
        assert_eq!(
            make_title("The system SHALL NOT store plaintext passwords.", 0),
            "Not store plaintext passwords"
        );
        assert_eq!(
            make_title("The system WILL NOT expose stored credentials.", 0),
            "Not expose stored credentials"
        );
        assert_eq!(
            make_title("The system MAY NOT store credentials in logs.", 0),
            "Not store credentials in logs"
        );
    }

    #[test]
    fn make_title_prefers_bold_lead_summary() {
        assert_eq!(
            make_title(
                "**Exact ghost behavior.** Four distinct ghosts chase the player.",
                0
            ),
            "Exact ghost behavior"
        );
        assert_eq!(
            make_title(
                "- __Deterministic ordering.__ Steps are sorted by phase.",
                0
            ),
            "Deterministic ordering"
        );
        assert_eq!(
            make_title("**Users** MUST see a verified result.", 0),
            "See a verified result"
        );
        assert_eq!(
            make_title("**The system** SHALL accept Markdown uploads.", 0),
            "Accept Markdown uploads"
        );
    }

    #[test]
    fn make_title_uses_link_label_text() {
        assert_eq!(
            make_title(
                "See the [Pac-Man design doc](https://example.com/spec) for the maze layout.",
                0
            ),
            "See the Pac-Man design doc for the maze layout"
        );
        assert_eq!(
            make_title("[Pac-Man requirements](https://example.com/prd)", 0),
            "Pac-Man requirements"
        );
    }

    #[test]
    fn markdown_links_to_labels_handles_many_unmatched_brackets_linearly() {
        let unmatched = format!("{} plain text", "[".repeat(20_000));
        assert_eq!(markdown_links_to_labels(&unmatched), unmatched);

        let no_closing_paren = format!("{} ](https://example.com/prd", "[".repeat(20_000));
        assert_eq!(
            markdown_links_to_labels(&no_closing_paren),
            no_closing_paren
        );

        assert_eq!(
            markdown_links_to_labels("See [the design doc](https://example.com/spec) now."),
            "See the design doc now."
        );
    }

    #[test]
    fn make_title_preserves_explicit_phase_label_outcomes() {
        let configure = make_title(
            "Implementation Phase 2: Configure the build environment.",
            0,
        );
        let dashboard = make_title("Implementation Phase 2: Add the login dashboard.", 0);
        assert_eq!(
            configure,
            "Implementation Phase 2: Configure the build environment"
        );
        assert_eq!(dashboard, "Implementation Phase 2: Add the login dashboard");
        assert_ne!(configure, dashboard);
        assert_eq!(
            phase_sort_key("Implementation Phase 2: Configure the build environment."),
            Some(2)
        );
        assert_eq!(
            phase_sort_key("Implementation Phase 2: Add the login dashboard."),
            Some(2)
        );
        assert_eq!(
            make_title("Step 1: Create the repository scaffold.", 0),
            "Step 1: Create the repository scaffold"
        );
        assert_eq!(
            make_title("Milestone 3: Verify the release build.", 0),
            "Milestone 3: Verify the release build"
        );
    }

    #[test]
    fn make_title_preserves_literal_pipes_in_table_code_and_prose() {
        assert_eq!(
            make_title(
                "| REQ-1 | The system SHALL support `foo \\| bar` pipelines | High |",
                0
            ),
            "Support foo | bar pipelines"
        );
        assert_eq!(
            make_title(
                "| REQ-1 | The system SHALL support `foo | bar` pipelines | MUST |",
                0
            ),
            "Support foo | bar pipelines"
        );
        assert_eq!(
            make_title("The system SHALL support foo | bar pipelines.", 0),
            "Support foo | bar pipelines"
        );
        assert_eq!(
            make_title("The system SHALL support foo \\| bar pipelines.", 0),
            "Support foo | bar pipelines"
        );
        assert_eq!(make_title("| Field | Value |", 0), "Field: Value");
    }

    #[test]
    fn make_title_bounds_long_text_and_falls_back_only_when_empty() {
        let long = "The system SHALL provide a deterministic and thoroughly documented implementation ordering for every drafted PRD requirement with explicit phase labels and stable source order";
        let title = make_title(long, 0);
        assert!(
            title.chars().count() <= 72,
            "{} chars: {title}",
            title.chars().count()
        );
        assert!(title.ends_with('…'), "{title}");
        assert_eq!(title, make_title(long, 0));
        assert_eq!(make_title("   ", 4), "Idea 5");
    }

    fn intent(id: &str, statement: &str) -> DocumentIntent {
        DocumentIntent {
            id: id.to_string(),
            source_id: "src-01".to_string(),
            locator: "loc".to_string(),
            statement: statement.to_string(),
        }
    }

    #[test]
    fn drafting_orders_ideas_by_implementation_band_and_assigns_ids_in_order() {
        let intents = vec![
            intent(
                "i-docs",
                "The system SHALL provide documentation metadata and a glossary.",
            ),
            intent(
                "i-tests",
                "The system SHALL provide verification tests coverage and acceptance.",
            ),
            intent(
                "i-ui",
                "The system SHALL render the presentation display visual layout and theme.",
            ),
            intent(
                "i-content",
                "The system SHALL provide content assets audio sound music art font and copy.",
            ),
            intent(
                "i-core",
                "The system SHALL implement core domain data logic model rules engine simulation algorithm state behavior.",
            ),
            intent(
                "i-foundation",
                "The system SHALL provide foundation setup platform build configuration environment and tooling.",
            ),
        ];
        let ideas = draft_atomic_ideas(&intents);
        let covers: Vec<&str> = ideas.iter().map(|idea| idea.covers[0].as_str()).collect();
        assert_eq!(
            covers,
            vec![
                "i-foundation",
                "i-core",
                "i-ui",
                "i-content",
                "i-tests",
                "i-docs"
            ]
        );
        let ids: Vec<&str> = ideas.iter().map(|idea| idea.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["idea-1", "idea-2", "idea-3", "idea-4", "idea-5", "idea-6"]
        );
        assert!(
            ideas[0].title.starts_with("Provide foundation setup"),
            "unexpected title: {}",
            ideas[0].title
        );
    }

    #[test]
    fn table_ids_priority_cells_and_inline_markdown_do_not_skew_band_matching() {
        let stage_of = |statement: &str| {
            let title = make_title(statement, 0);
            classify_work_stage(&title, statement).1
        };
        assert_eq!(
            stage_of("| DOC-01 | The system SHALL configure foundation build settings. | MUST |"),
            WORK_STAGE_FOUNDATION
        );
        assert_eq!(
            stage_of(
                "| **DOC-01** | `The system SHALL configure foundation build settings.` | **MUST** |"
            ),
            WORK_STAGE_FOUNDATION
        );
        assert_eq!(
            stage_of(
                "The system SHALL review [see](/docs/spec) and configure foundation build settings."
            ),
            WORK_STAGE_FOUNDATION
        );

        let intents = vec![
            intent(
                "i-docs",
                "The system SHALL provide documentation metadata and a glossary.",
            ),
            intent(
                "i-foundation",
                "| DOC-01 | The system SHALL configure foundation build settings. | MUST |",
            ),
        ];
        let ideas = draft_atomic_ideas(&intents);
        let covers: Vec<&str> = ideas.iter().map(|idea| idea.covers[0].as_str()).collect();
        assert_eq!(covers, vec!["i-foundation", "i-docs"]);
    }

    #[test]
    fn drafting_phase_markers_take_precedence_over_default_bands() {
        let intents = vec![
            intent(
                "i-foundation",
                "The system SHALL provide foundation setup platform build configuration.",
            ),
            intent(
                "i-phase2",
                "Phase 2: The system SHALL render the UI presentation layout.",
            ),
            intent(
                "i-phase1",
                "Step 1: The system SHALL document metadata and glossary.",
            ),
            intent(
                "i-milestone3",
                "Milestone 3: The system SHALL provide verification tests and coverage.",
            ),
        ];
        let ideas = draft_atomic_ideas(&intents);
        let covers: Vec<&str> = ideas.iter().map(|idea| idea.covers[0].as_str()).collect();
        assert_eq!(
            covers,
            vec!["i-phase1", "i-phase2", "i-milestone3", "i-foundation"]
        );
    }

    #[test]
    fn phase_detection_ignores_delimiters_inside_inline_code() {
        let inline_code = "The parser SHALL preserve `foo | Step 1 | bar` strings.";
        assert_eq!(phase_sort_key(inline_code), None);
        assert_eq!(
            phase_sort_key("The parser SHALL preserve `foo; Phase 2; bar` strings."),
            None
        );
        assert_eq!(
            phase_sort_key("Step 1: The system SHALL build the UI."),
            Some(1)
        );

        let intents = vec![
            intent(
                "i-foundation",
                "The system SHALL set up the foundation platform.",
            ),
            intent("i-code", inline_code),
        ];
        let ideas = draft_atomic_ideas(&intents);
        let covers: Vec<&str> = ideas.iter().map(|idea| idea.covers[0].as_str()).collect();
        assert_eq!(
            covers,
            vec!["i-foundation", "i-code"],
            "a code-span pipe/step mention must not promote the requirement as phase 1"
        );
    }

    #[test]
    fn incidental_phase_or_step_mentions_do_not_reorder_ideas() {
        let intents = vec![
            intent(
                "i-timer",
                "The schedule MUST reset to Scatter phase 1 timer on level start.",
            ),
            intent(
                "i-death",
                "Death audio MUST request part 1 at gameplay step 181 and cut at step 316.",
            ),
            intent(
                "i-phase2",
                "Phase 2: The system SHALL render the UI presentation layout.",
            ),
            intent(
                "i-foundation",
                "The system SHALL set up the foundation build configuration.",
            ),
        ];
        let ideas = draft_atomic_ideas(&intents);
        let covers: Vec<&str> = ideas.iter().map(|idea| idea.covers[0].as_str()).collect();
        assert_eq!(covers[0], "i-phase2", "explicit phase label sorts first");
        assert!(
            !covers.contains(&"i-timer") || covers[0] != "i-timer",
            "incidental phase mention must not sort before foundation"
        );
        assert_eq!(covers.last(), Some(&"i-death"));
        assert!(
            covers.iter().position(|&id| id == "i-foundation")
                < covers.iter().position(|&id| id == "i-timer"),
            "foundation sorts before a core timer requirement"
        );
    }

    #[test]
    fn generic_build_verb_does_not_promote_presentation_before_core() {
        let dashboard = "The system SHALL build the dashboard UI.";
        let core = "The system SHALL implement core domain logic.";
        let core_rank = stage_rank_for_intent("", core);
        let dashboard_rank = stage_rank_for_intent("", dashboard);
        assert!(
            core_rank < dashboard_rank,
            "core ({core_rank}) must sort before presentation UI ({dashboard_rank})"
        );
        assert_ne!(dashboard_rank, 0, "generic build is not foundation work");

        let intents = vec![intent("i-dashboard", dashboard), intent("i-core", core)];
        let ideas = draft_atomic_ideas(&intents);
        let covers: Vec<&str> = ideas.iter().map(|idea| idea.covers[0].as_str()).collect();
        assert_eq!(covers, vec!["i-core", "i-dashboard"]);

        // Infrastructure build concepts remain foundation band 0.
        assert_eq!(
            stage_rank_for_intent(
                "",
                "The system SHALL provide a build pipeline and toolchain."
            ),
            0
        );
        assert_eq!(
            stage_rank_for_intent(
                "",
                "The system SHALL provide a build configuration environment."
            ),
            0
        );
        assert_eq!(
            stage_rank_for_intent(
                "",
                "The system SHALL define build scripts and build systems."
            ),
            0
        );
    }

    #[test]
    fn drafting_preserves_source_order_within_same_band() {
        let intents = vec![
            intent(
                "i-first",
                "The system SHALL implement the core engine logic.",
            ),
            intent(
                "i-second",
                "The system SHALL implement the core model rules.",
            ),
            intent(
                "i-third",
                "The system SHALL implement the core state simulation.",
            ),
        ];
        let ideas = draft_atomic_ideas(&intents);
        let covers: Vec<&str> = ideas.iter().map(|idea| idea.covers[0].as_str()).collect();
        assert_eq!(covers, vec!["i-first", "i-second", "i-third"]);
        let ids: Vec<&str> = ideas.iter().map(|idea| idea.id.as_str()).collect();
        assert_eq!(ids, vec!["idea-1", "idea-2", "idea-3"]);
    }

    #[test]
    fn drafting_skips_non_tangible_statements_and_preserves_tangible_order() {
        let intents = vec![
            intent("i-metadata", "| Field | Value |"),
            intent("i-aspirational", "The game MUST be fun."),
            intent(
                "i-docs",
                "The system SHALL provide documentation metadata and a glossary.",
            ),
            intent(
                "i-core",
                "The system SHALL implement core domain data logic model rules.",
            ),
            intent(
                "i-foundation",
                "The system SHALL provide foundation setup build configuration.",
            ),
            intent(
                "i-ui",
                "The system SHALL render the UI presentation layout.",
            ),
        ];
        let ideas = draft_atomic_ideas(&intents);
        let covers: Vec<&str> = ideas.iter().map(|idea| idea.covers[0].as_str()).collect();
        assert_eq!(covers, vec!["i-foundation", "i-core", "i-ui", "i-docs"]);
        let ids: Vec<&str> = ideas.iter().map(|idea| idea.id.as_str()).collect();
        assert_eq!(ids, vec!["idea-1", "idea-2", "idea-3", "idea-4"]);
        assert!(
            ideas[0].title.starts_with("Provide foundation setup"),
            "unexpected title: {}",
            ideas[0].title
        );
    }

    #[test]
    fn source_excerpt_for_idea_is_bounded_and_includes_covered_and_nearby_intents() {
        let mut other = intent("src-02-i1", "Users SHALL export reports.");
        other.source_id = "src-02".to_string();
        let intents = vec![
            intent("src-01-i1", "Users SHALL sign in with cookies."),
            intent("src-01-i2", "Users SHALL sign out safely."),
            intent("src-01-i3", "Admins MUST audit login attempts."),
            other,
        ];
        let manifest = PrdDiscoveryManifest {
            discovery_id: "prd-excerpt".to_string(),
            extraction_version: 1,
            sources: vec![
                SourceDocument {
                    id: "src-01".to_string(),
                    filename: "prd.md".to_string(),
                    stored_path: "sources/01-prd.md".to_string(),
                    format: SourceFormat::Markdown,
                    sha256: "x".to_string(),
                    byte_len: 1,
                },
                SourceDocument {
                    id: "src-02".to_string(),
                    filename: "other.md".to_string(),
                    stored_path: "sources/02-other.md".to_string(),
                    format: SourceFormat::Markdown,
                    sha256: "y".to_string(),
                    byte_len: 1,
                },
            ],
            guideline_documents: Vec::new(),
            document_intents: intents,
            ideas: Vec::new(),
            proof: None,
            created_tickets: Vec::new(),
            deleted_idea_ids: Vec::new(),
        };
        let idea = IdeaCandidate {
            id: "idea-1".to_string(),
            title: "Cookie sign-in".to_string(),
            intent: "Users SHALL sign in with cookies.".to_string(),
            covers: vec!["src-01-i2".to_string()],
            acceptance: Vec::new(),
        };
        let excerpt = source_excerpt_for_idea(&manifest, &idea, 500).expect("excerpt");
        assert!(excerpt.contains("prd.md:"), "{excerpt}");
        assert!(
            excerpt.contains("Users SHALL sign in with cookies."),
            "{excerpt}"
        );
        assert!(
            excerpt.contains("Users SHALL sign out safely."),
            "{excerpt}"
        );
        assert!(
            !excerpt.contains("Users SHALL export reports."),
            "{excerpt}"
        );
        let bounded = source_excerpt_for_idea(&manifest, &idea, 40).expect("bounded");
        assert!(bounded.chars().count() <= 40, "{}", bounded.chars().count());
        assert!(bounded.ends_with('…'), "{bounded}");
    }

    #[test]
    fn source_excerpt_spends_budget_on_covered_intents_before_neighbors() {
        let long_neighbor = format!(
            "- prd.md:loc1: {}",
            "Earlier unrelated narrative context ".repeat(20)
        );
        assert!(long_neighbor.chars().count() > 300);
        let intents = vec![
            intent(
                "src-01-i1",
                "Earlier unrelated narrative context ".repeat(20).as_str(),
            ),
            intent("src-01-i2", "The system SHALL export CSV files."),
            intent("src-01-i3", "Later surrounding context."),
        ];
        let manifest = PrdDiscoveryManifest {
            discovery_id: "prd-excerpt-priority".to_string(),
            extraction_version: 1,
            sources: vec![SourceDocument {
                id: "src-01".to_string(),
                filename: "prd.md".to_string(),
                stored_path: "sources/01-prd.md".to_string(),
                format: SourceFormat::Markdown,
                sha256: "x".to_string(),
                byte_len: 1,
            }],
            guideline_documents: Vec::new(),
            document_intents: intents,
            ideas: Vec::new(),
            proof: None,
            created_tickets: Vec::new(),
            deleted_idea_ids: Vec::new(),
        };
        let idea = IdeaCandidate {
            id: "idea-1".to_string(),
            title: "CSV export".to_string(),
            intent: "The system SHALL export CSV files.".to_string(),
            covers: vec!["src-01-i2".to_string()],
            acceptance: Vec::new(),
        };
        let excerpt = source_excerpt_for_idea(&manifest, &idea, 120).expect("excerpt");
        assert!(excerpt.chars().count() <= 120, "{excerpt}");
        assert!(
            excerpt.contains("The system SHALL export CSV files."),
            "covered requirement must survive the budget: {excerpt}"
        );
    }

    #[test]
    fn coverage_gaps_report_missing_unknown_and_mismatch() {
        let intents = vec![
            DocumentIntent {
                id: "src-01-i1".to_string(),
                source_id: "src-01".to_string(),
                locator: "a".to_string(),
                statement: "A".to_string(),
            },
            DocumentIntent {
                id: "src-01-i2".to_string(),
                source_id: "src-01".to_string(),
                locator: "b".to_string(),
                statement: "B".to_string(),
            },
        ];
        let manifest = PrdDiscoveryManifest {
            discovery_id: "prd-test".to_string(),
            extraction_version: 1,
            sources: vec![SourceDocument {
                id: "src-01".to_string(),
                filename: "a.md".to_string(),
                stored_path: "sources/01-a.md".to_string(),
                format: SourceFormat::Markdown,
                sha256: "x".to_string(),
                byte_len: 1,
            }],
            guideline_documents: resolve_guideline_documents(None),
            document_intents: intents,
            ideas: vec![
                IdeaCandidate {
                    id: "idea-1".to_string(),
                    title: "Idea".to_string(),
                    intent: "C".to_string(),
                    covers: vec!["src-01-i1".to_string(), "src-01-unknown".to_string()],
                    acceptance: Vec::new(),
                },
                IdeaCandidate {
                    id: "idea-2".to_string(),
                    title: "Idea".to_string(),
                    intent: "A".to_string(),
                    covers: vec!["src-01-i1".to_string()],
                    acceptance: Vec::new(),
                },
            ],
            proof: None,
            created_tickets: Vec::new(),
            deleted_idea_ids: Vec::new(),
        };
        let gaps = coverage_gaps(&manifest).join("\n");
        assert!(gaps.contains("src-01-i2"), "{gaps}");
        assert!(gaps.contains("src-01-unknown"), "{gaps}");
        assert!(gaps.contains("covered 2 times"), "{gaps}");
        assert!(gaps.contains("does not match"), "{gaps}");
    }

    #[test]
    fn prepare_manifest_roundtrip_and_tamper_detection() {
        let root = tempfile::tempdir().unwrap();
        let files = vec![
            PrdFile {
                filename: "prd.md".to_string(),
                bytes: b"The system SHALL accept Markdown.".to_vec(),
            },
            PrdFile {
                filename: "prd.xml".to_string(),
                bytes: b"<prd><requirement>The system SHALL accept XML.</requirement></prd>"
                    .to_vec(),
            },
        ];
        let prepared = prepare_discovery("prd-1", files, Vec::new()).unwrap();
        let dir = root.path().join(PRD_DISCOVERY_ROOT).join("prd-1");
        for stored in &prepared.source_files {
            let path = dir.join(&stored.stored_path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, &stored.bytes).unwrap();
        }
        write_manifest(root.path(), &prepared.manifest).unwrap();
        let result = verify_prd_discovery_structure(root.path(), "prd-1");
        assert!(result.verified, "{:?}", result.error);
        assert_eq!(result.document_intents, 2);
        assert_eq!(result.ideas, 2);
        assert_eq!(result.theorems, proof_theorem_names());

        // Tamper the stored source: digest and re-extraction must fail closed.
        let source_path = dir.join(&prepared.manifest.sources[0].stored_path);
        std::fs::write(&source_path, b"changed").unwrap();
        let tampered = verify_prd_discovery_structure(root.path(), "prd-1");
        assert!(!tampered.verified);
        assert!(tampered.error.unwrap().contains("digest mismatch"));
    }

    #[test]
    fn prepare_discovery_filters_non_tangible_intents_and_verifies_retained_coverage() {
        let root = tempfile::tempdir().unwrap();
        let md = b"# PRD\n\n\
| Field | Value |\n\
| --- | --- |\n\
| Owner | Scope |\n\
| Document title | Pac-Man maze chase |\n\n\
- This document describes a Pac-Man style game.\n\
- Pac-Man is a classic maze-chase game.\n\
- The game MUST be fun.\n\
- Players SHOULD feel immersed and nostalgic.\n\n\
- The system SHALL implement the maze movement rules in code.\n\
- The QA suite MUST verify scoring with deterministic tests.\n\
| INP-01 | The input API MUST accept directional events. | MUST |\n";
        let prepared = prepare_discovery(
            "prd-tangible",
            vec![PrdFile {
                filename: "prd.md".to_string(),
                bytes: md.to_vec(),
            }],
            Vec::new(),
        )
        .unwrap();
        assert_eq!(prepared.manifest.sources.len(), 1);
        let statements: Vec<&str> = prepared
            .manifest
            .document_intents
            .iter()
            .map(|intent| intent.statement.as_str())
            .collect();
        assert_eq!(
            statements,
            vec![
                "The system SHALL implement the maze movement rules in code.",
                "The QA suite MUST verify scoring with deterministic tests.",
                "| INP-01 | The input API MUST accept directional events. | MUST |",
            ]
        );
        let ids: Vec<&str> = prepared
            .manifest
            .document_intents
            .iter()
            .map(|intent| intent.id.as_str())
            .collect();
        assert_eq!(ids, vec!["src-01-i1", "src-01-i2", "src-01-i3"]);
        assert_eq!(prepared.manifest.ideas.len(), 3);
        let mut covered: Vec<&str> = prepared
            .manifest
            .ideas
            .iter()
            .flat_map(|idea| idea.covers.iter().map(String::as_str))
            .collect();
        covered.sort_unstable();
        let mut expected_ids = ids.clone();
        expected_ids.sort_unstable();
        assert_eq!(covered, expected_ids);

        for stored in &prepared.source_files {
            write_discovery_source(
                root.path(),
                "prd-tangible",
                &stored.stored_path,
                &stored.bytes,
            )
            .unwrap();
        }
        write_manifest(root.path(), &prepared.manifest).unwrap();
        let (bindings, recomputed) =
            validate_sources_and_intents(root.path(), "prd-tangible", &prepared.manifest).unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!(recomputed, prepared.manifest.document_intents);
        let result = verify_prd_discovery_structure(root.path(), "prd-tangible");
        assert!(result.verified, "{:?}", result.error);
        assert_eq!(result.document_intents, 3);
        assert_eq!(result.ideas, 3);
        assert_eq!(result.theorems, proof_theorem_names());
    }

    #[test]
    fn prepare_discovery_refuses_upload_with_no_tangible_intents() {
        let files = vec![PrdFile {
            filename: "concept.md".to_string(),
            bytes: b"# Concept\n\n\
| Field | Value |\n\
| --- | --- |\n\
| Owner | Scope |\n\n\
- Pac-Man is a classic maze-chase game.\n\
- The game MUST be fun.\n\
- Players SHOULD feel immersed/nostalgic.\n\
- Users SHOULD feel happy.\n"
                .to_vec(),
        }];
        let err = prepare_discovery("prd-concept", files, Vec::new()).unwrap_err();
        assert!(matches!(err, PrdError::NoTangibleIntents), "{err:?}");
        assert!(
            err.to_string()
                .contains("no tangible-outcome requirement intents"),
            "{err}"
        );
    }

    #[test]
    fn prepare_discovery_keeps_zero_intent_sources_and_renumbers_retained_intents() {
        let root = tempfile::tempdir().unwrap();
        let files = vec![
            PrdFile {
                filename: "concept.md".to_string(),
                bytes: b"- Pac-Man is a classic maze-chase game.\n\n\
- The game MUST be fun.\n"
                    .to_vec(),
            },
            PrdFile {
                filename: "prd.md".to_string(),
                bytes: b"- The game MUST be fun.\n\
- The system SHALL implement the core engine logic in code.\n\
- The QA suite MUST verify tests.\n"
                    .to_vec(),
            },
        ];
        let prepared = prepare_discovery("prd-renumber", files, Vec::new()).unwrap();
        assert_eq!(prepared.manifest.sources.len(), 2);
        assert_eq!(prepared.manifest.sources[0].id, "src-01");
        assert_eq!(prepared.manifest.sources[1].id, "src-02");
        let ids: Vec<&str> = prepared
            .manifest
            .document_intents
            .iter()
            .map(|intent| intent.id.as_str())
            .collect();
        assert_eq!(ids, vec!["src-02-i1", "src-02-i2"]);
        assert!(
            prepared
                .manifest
                .document_intents
                .iter()
                .all(|intent| intent.source_id == "src-02")
        );
        assert!(
            prepared
                .manifest
                .document_intents
                .iter()
                .all(|intent| !intent.statement.contains("fun"))
        );
        assert_eq!(prepared.manifest.ideas.len(), 2);

        for stored in &prepared.source_files {
            write_discovery_source(
                root.path(),
                "prd-renumber",
                &stored.stored_path,
                &stored.bytes,
            )
            .unwrap();
        }
        write_manifest(root.path(), &prepared.manifest).unwrap();
        let result = verify_prd_discovery_structure(root.path(), "prd-renumber");
        assert!(result.verified, "{:?}", result.error);
        assert_eq!(result.document_intents, 2);
        assert_eq!(result.ideas, 2);
    }

    #[test]
    fn generated_lean_modules_name_all_theorems_and_actual_digests() {
        let root = tempfile::tempdir().unwrap();
        let files = vec![PrdFile {
            filename: "prd.md".to_string(),
            bytes: b"The system SHALL accept Markdown.".to_vec(),
        }];
        let prepared = prepare_discovery("prd-1", files, Vec::new()).unwrap();
        let dir = root.path().join(PRD_DISCOVERY_ROOT).join("prd-1");
        for stored in &prepared.source_files {
            let path = dir.join(&stored.stored_path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, &stored.bytes).unwrap();
        }
        write_manifest(root.path(), &prepared.manifest).unwrap();
        let (proof, evidence, check) = generate_prd_lean_modules(root.path(), "prd-1").unwrap();
        assert!(proof.contains("theorem coverage_complete : UnicronPrdGenerated.evidence.proofHolds = true := by decide"));
        let digest = sha256_bytes(b"The system SHALL accept Markdown.");
        assert!(evidence.contains(&digest), "{evidence}");
        assert!(evidence.contains("The system SHALL accept Markdown."));
        assert!(evidence.contains("coverIndexes := [0]"), "{evidence}");
        assert!(evidence.contains("coverStatementIds := [1]"), "{evidence}");
        assert!(
            evidence
                .contains("statement := \"The system SHALL accept Markdown.\", statementId := 1"),
            "{evidence}"
        );
        assert!(evidence.contains("statementId := 1"), "{evidence}");
        let expected_key = canonical_statement_key_literal(&canonical_statement_key(
            "The system SHALL accept Markdown.",
        ));
        assert!(
            evidence.contains(&format!("statementKey := {expected_key}")),
            "{evidence}"
        );
        assert!(
            evidence.contains(&format!("intentKey := {expected_key}")),
            "{evidence}"
        );
        assert!(!evidence.contains("statementKey := \""), "{evidence}");
        assert!(!evidence.contains("intentKey := \""), "{evidence}");
        assert!(check.contains("theorem check_coverage_complete"));
        assert!(!check.contains("#print axioms"));
        assert!(!check.contains("import Lean"));
        assert!(!check.contains("collectAxioms"));
        let report = generate_axiom_report_module("PrdDiscoveryCheck", &prd_check_theorem_names());
        assert!(report.contains("#print axioms UnicronPrdCheck.check_coverage_complete"));
        assert!(report.contains("public import PrdDiscoveryCheck"));
        assert!(!report.contains("import PrdDiscoveryProofs"));
    }

    #[test]
    fn lean_verification_fails_closed_outside_verifier_runtime() {
        let root = tempfile::tempdir().unwrap();
        let files = vec![PrdFile {
            filename: "prd.md".to_string(),
            bytes: b"The system SHALL accept Markdown.".to_vec(),
        }];
        let prepared = prepare_discovery("prd-1", files, Vec::new()).unwrap();
        let dir = root.path().join(PRD_DISCOVERY_ROOT).join("prd-1");
        for stored in &prepared.source_files {
            let path = dir.join(&stored.stored_path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, &stored.bytes).unwrap();
        }
        write_manifest(root.path(), &prepared.manifest).unwrap();
        let result = verify_prd_discovery(root.path(), "prd-1", Path::new("lean"));
        assert!(!result.verified);
        assert!(result.error.is_some());
    }

    fn prd_lean_bin() -> Option<PathBuf> {
        if isolated_runtime_available().is_err() {
            return None;
        }
        if let Some(explicit) = std::env::var_os("UNICRON_LEAN_BIN") {
            let path = PathBuf::from(explicit);
            if path.is_file()
                || std::process::Command::new(&path)
                    .arg("--version")
                    .output()
                    .is_ok()
            {
                return Some(path);
            }
        }
        let output = std::process::Command::new("lean")
            .arg("--version")
            .output()
            .ok()?;
        output.status.success().then(|| PathBuf::from("lean"))
    }

    #[test]
    fn real_lean_verifies_valid_discovery_through_module_checker() {
        let Some(lean) = prd_lean_bin() else {
            eprintln!("skipping real-Lean PRD discovery test: no Lean binary available");
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let files = vec![PrdFile {
            filename: "prd.md".to_string(),
            bytes: b"The system SHALL accept Markdown.".to_vec(),
        }];
        let prepared = prepare_discovery("prd-1", files, Vec::new()).unwrap();
        let dir = root.path().join(PRD_DISCOVERY_ROOT).join("prd-1");
        for stored in &prepared.source_files {
            let path = dir.join(&stored.stored_path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, &stored.bytes).unwrap();
        }
        write_manifest(root.path(), &prepared.manifest).unwrap();
        let result = verify_prd_discovery(root.path(), "prd-1", &lean);
        assert!(
            result.verified,
            "error: {:?}, output: {:?}",
            result.error, result.output
        );
        assert_eq!(result.theorems, proof_theorem_names());
        assert!(
            result
                .lean_version
                .as_deref()
                .unwrap_or_default()
                .contains("Lean")
        );
    }

    #[test]
    fn real_lean_verifies_discovery_above_old_intent_bound() {
        let Some(lean) = prd_lean_bin() else {
            eprintln!("skipping large real-Lean PRD discovery test: no Lean binary available");
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let bytes: Vec<u8> = (1..=600)
            .map(|i| format!("- Requirement {} SHALL be verified.\n", i % 60))
            .collect::<String>()
            .into_bytes();
        let files = vec![PrdFile {
            filename: "prd.md".to_string(),
            bytes,
        }];
        let prepared = prepare_discovery("prd-600", files, Vec::new()).unwrap();
        assert_eq!(prepared.manifest.document_intents.len(), 600);
        assert_eq!(prepared.manifest.ideas.len(), 60);
        for stored in &prepared.source_files {
            write_discovery_source(root.path(), "prd-600", &stored.stored_path, &stored.bytes)
                .unwrap();
        }
        write_manifest(root.path(), &prepared.manifest).unwrap();
        let result = verify_prd_discovery(root.path(), "prd-600", &lean);
        assert!(
            result.verified,
            "error: {:?}, output: {:?}",
            result.error, result.output
        );
        assert_eq!(result.document_intents, 600);
        assert_eq!(result.ideas, 60);
    }

    #[test]
    fn real_lean_verifies_long_statement_discovery_within_default_heartbeats() {
        let Some(lean) = prd_lean_bin() else {
            eprintln!(
                "skipping long-statement real-Lean PRD discovery test: no Lean binary available"
            );
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let bytes: Vec<u8> = (1..=456)
            .map(|i| {
                format!(
                    "- Requirement {i}: The system SHALL implement deterministic workflow behavior, record auditable evidence, and verify delivery artifacts for module {i}.\n"
                )
            })
            .collect::<String>()
            .into_bytes();
        let files = vec![PrdFile {
            filename: "prd.md".to_string(),
            bytes,
        }];
        let prepared = prepare_discovery("prd-long", files, Vec::new()).unwrap();
        assert_eq!(prepared.manifest.document_intents.len(), 456);
        assert_eq!(prepared.manifest.ideas.len(), 456);
        for stored in &prepared.source_files {
            write_discovery_source(root.path(), "prd-long", &stored.stored_path, &stored.bytes)
                .unwrap();
        }
        write_manifest(root.path(), &prepared.manifest).unwrap();
        let result = verify_prd_discovery(root.path(), "prd-long", &lean);
        assert!(
            result.verified,
            "error: {:?}, output: {:?}",
            result.error, result.output
        );
        assert_eq!(result.document_intents, 456);
        assert_eq!(result.ideas, 456);
    }

    #[test]
    fn logical_blocks_join_wrapped_lines_and_skip_structural_noise() {
        let md = "# Overview\n\nThe system SHALL preserve\nwrapped requirement statements\nacross visual lines.\n\n- Users MUST\n  see the active indicator.\n\n```json\n{\"The system SHALL not extract code.\": true}\n```\n\n| Field | Value |\n| --- | :---: |\n| Owner | Team |\n\n---\n\nIntro paragraph\nwithout normative words.\n\nSetext Heading\n==============\n\n• Export audit logs\n"
            .as_bytes();
        let doc = extract_document_text("prd.md", md).unwrap();
        assert!(
            doc.blocks.iter().any(|block| {
                block.heading && block.text.trim_start_matches('#').trim() == "Overview"
            }),
            "{:?}",
            doc.blocks
        );
        assert!(
            doc.blocks
                .iter()
                .any(|block| block.heading && block.text == "Setext Heading"),
            "{:?}",
            doc.blocks
        );
        assert!(
            !doc.blocks
                .iter()
                .any(|block| block.text.contains("not extract code")),
            "{:?}",
            doc.blocks
        );
        assert!(
            !doc.blocks.iter().any(|block| block.text.contains("---")),
            "{:?}",
            doc.blocks
        );

        let intents = extract_document_intents("src-01", "prd.md", md).unwrap();
        let statements: Vec<&str> = intents
            .iter()
            .map(|intent| intent.statement.as_str())
            .collect();
        assert_eq!(
            statements,
            vec![
                "The system SHALL preserve wrapped requirement statements across visual lines.",
                "Users MUST see the active indicator.",
                "| Field | Value |",
                "| Owner | Team |",
                "Export audit logs",
            ]
        );
        assert!(
            intents[0].locator.starts_with("prd.md:L3"),
            "{}",
            intents[0].locator
        );
        let again = extract_document_intents("src-01", "prd.md", md).unwrap();
        assert_eq!(intents, again);
    }

    #[test]
    fn html_and_word_headings_are_excluded_from_intents() {
        let html = br#"<html><body><h1>Overview</h1><p>Just a plain sentence.</p><h2>Details</h2><p>Second plain sentence.</p></body></html>"#;
        let intents = extract_document_intents("src-01", "prd.html", html).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec!["Just a plain sentence.", "Second plain sentence."]
        );

        let docx = zip_bytes(&[(
            "word/document.xml",
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Overview</w:t></w:r></w:p><w:p><w:r><w:t>The system SHALL accept Word uploads.</w:t></w:r></w:p></w:body></w:document>"#,
        )]);
        let intents = extract_document_intents("src-02", "prd.docx", &docx).unwrap();
        assert_eq!(intents.len(), 1, "{intents:?}");
        assert_eq!(
            intents[0].statement,
            "The system SHALL accept Word uploads."
        );
    }

    #[test]
    fn candidate_cap_accepts_at_limit_and_refuses_above_it() {
        let markdown = |count: usize| -> Vec<u8> {
            (1..=count)
                .map(|i| {
                    format!(
                        "- Requirement {i} SHALL be verified with deterministic test coverage.\n"
                    )
                })
                .collect::<String>()
                .into_bytes()
        };
        let at_limit = prepare_discovery(
            "prd-at-cap",
            vec![PrdFile {
                filename: "prd.md".to_string(),
                bytes: markdown(MAX_PRD_IDEA_CANDIDATES),
            }],
            Vec::new(),
        )
        .unwrap();
        assert_eq!(
            at_limit.manifest.document_intents.len(),
            MAX_PRD_IDEA_CANDIDATES
        );
        assert_eq!(at_limit.manifest.ideas.len(), MAX_PRD_IDEA_CANDIDATES);

        let err = prepare_discovery(
            "prd-over-cap",
            vec![PrdFile {
                filename: "prd.md".to_string(),
                bytes: markdown(MAX_PRD_IDEA_CANDIDATES + 1),
            }],
            Vec::new(),
        )
        .unwrap_err();
        assert!(
            matches!(&err, PrdError::TooManyIdeas { count } if *count == MAX_PRD_IDEA_CANDIDATES + 1),
            "{err:?}"
        );
        assert!(
            err.to_string()
                .contains(&format!("limit of {MAX_PRD_IDEA_CANDIDATES}")),
            "{err}"
        );

        // The intent bound still refuses an upload before drafting ideas, even
        // when the repeated statements would collapse below the idea cap.
        let repeated: Vec<u8> = (0..=MAX_PRD_DOCUMENT_INTENTS)
            .map(|_| "- Requirement SHALL be verified with deterministic tests.\n")
            .collect::<String>()
            .into_bytes();
        let err = prepare_discovery(
            "prd-too-many-intents",
            vec![PrdFile {
                filename: "prd.md".to_string(),
                bytes: repeated,
            }],
            Vec::new(),
        )
        .unwrap_err();
        assert!(
            matches!(&err, PrdError::TooManyIntents { count } if *count == MAX_PRD_DOCUMENT_INTENTS + 1),
            "{err:?}"
        );
        assert!(
            err.to_string()
                .contains(&format!("limit of {MAX_PRD_DOCUMENT_INTENTS}")),
            "{err}"
        );
    }

    #[test]
    fn html_list_markers_and_non_normative_list_units_are_preserved() {
        let html = br#"<html><body><p>The system SHALL authenticate.</p><ul><li>Export audit logs</li></ul></body></html>"#;
        let doc = extract_document_text("prd.html", html).unwrap();
        assert!(
            doc.text.lines().any(|line| line == "- Export audit logs"),
            "{}",
            doc.text
        );
        let intents = extract_document_intents("src-01", "prd.html", html).unwrap();
        assert_eq!(intents.len(), 2, "{intents:?}");
        assert_eq!(intents[0].statement, "The system SHALL authenticate.");
        assert_eq!(intents[1].statement, "Export audit logs");

        let md = b"The system SHALL authenticate.\n\n- Export audit logs\n\nOwner | Scope\n";
        let intents = extract_document_intents("src-02", "prd.md", md).unwrap();
        assert_eq!(intents.len(), 3, "{intents:?}");
        assert_eq!(intents[1].statement, "Export audit logs");
        assert_eq!(intents[2].statement, "Owner | Scope");
    }

    #[test]
    fn xml_plural_wrappers_keep_child_requirements_separate() {
        let xml = br#"<prd><requirements><requirement id="r1">The system SHALL ingest XML.</requirement><requirement id="r2">Users MUST see results.</requirement></requirements></prd>"#;
        let intents = extract_document_intents("src-01", "prd.xml", xml).unwrap();
        assert_eq!(intents.len(), 2, "{intents:?}");
        assert_eq!(intents[0].statement, "The system SHALL ingest XML.");
        assert_eq!(intents[1].statement, "Users MUST see results.");
        assert_ne!(intents[0].locator, intents[1].locator);

        let xml = br#"<prd><intents><intent>First intent.</intent><intent>Second intent.</intent></intents></prd>"#;
        let intents = extract_document_intents("src-02", "prd.xml", xml).unwrap();
        assert_eq!(intents.len(), 2, "{intents:?}");
        assert_eq!(intents[0].statement, "First intent.");
        assert_eq!(intents[1].statement, "Second intent.");
    }

    #[test]
    fn office_parts_propagate_errors_and_require_the_main_word_document() {
        let header_only = zip_bytes(&[(
            "word/header1.xml",
            r#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>The system SHALL accept headers alone.</w:t></w:r></w:p></w:hdr>"#,
        )]);
        let err = extract_document_text("header-only.docx", &header_only).unwrap_err();
        assert!(matches!(err, PrdError::Extraction { .. }));
        assert!(err.to_string().contains("word/document.xml"), "{err}");

        let corrupt_document = zip_bytes_raw(&[
            ("word/document.xml", &[0xff, 0xfe]),
            (
                "word/header1.xml",
                &br#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>The system SHALL accept headers.</w:t></w:r></w:p></w:hdr>"#[..],
            ),
        ]);
        let err = extract_document_text("corrupt.docx", &corrupt_document).unwrap_err();
        assert!(err.to_string().contains("not valid UTF-8"), "{err}");

        let corrupt_header = zip_bytes_raw(&[
            (
                "word/document.xml",
                &br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>The system SHALL accept documents.</w:t></w:r></w:p></w:body></w:document>"#[..],
            ),
            ("word/header1.xml", &[0xff]),
        ]);
        assert!(extract_document_text("bad-header.docx", &corrupt_header).is_err());

        let corrupt_sheet = zip_bytes_raw(&[
            (
                "xl/sharedStrings.xml",
                &br#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><t>One</t></si></sst>"#[..],
            ),
            ("xl/worksheets/sheet1.xml", &[0xff]),
        ]);
        assert!(extract_document_text("bad.xlsx", &corrupt_sheet).is_err());
    }

    #[test]
    fn zip_reading_enforces_cumulative_budgets_and_missing_optional_parts() {
        let bytes = zip_bytes(&[("word/document.xml", "The system SHALL fit.")]);
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes.as_slice())).unwrap();
        let mut budget = ExtractionBudget::default();
        assert!(
            read_zip_entry_limited("prd.docx", &mut archive, "word/missing.xml", &mut budget)
                .unwrap()
                .is_none()
        );

        let mut budget = ExtractionBudget {
            decoded_bytes: MAX_EXTRACTED_TOTAL_BYTES,
            parts: 0,
        };
        let err =
            read_zip_entry_limited("prd.docx", &mut archive, "word/document.xml", &mut budget)
                .unwrap_err();
        assert!(err.to_string().contains("extraction budget"), "{err}");

        let mut budget = ExtractionBudget {
            decoded_bytes: 0,
            parts: MAX_EXTRACTED_PARTS,
        };
        let err =
            read_zip_entry_limited("prd.docx", &mut archive, "word/document.xml", &mut budget)
                .unwrap_err();
        assert!(err.to_string().contains("extractable parts"), "{err}");

        let mut budget = ExtractionBudget::default();
        let xml =
            read_zip_entry_limited("prd.docx", &mut archive, "word/document.xml", &mut budget)
                .unwrap()
                .unwrap();
        assert!(xml.contains("SHALL"));
        assert_eq!(budget.parts, 1);
        assert!(budget.decoded_bytes > 0);
    }

    #[test]
    fn compressed_drawio_pages_keep_each_occurrence_and_percent_utf8() {
        let page = r#"<mxGraphModel><root><mxCell id="2" value="Users SHALL export ideas."/></root></mxGraphModel>"#;
        let drawio = format!(
            r#"<mxfile><diagram name="Page-1">{}</diagram><diagram name="Page-2">{}</diagram></mxfile>"#,
            compressed_drawio_page(page),
            compressed_drawio_page(page)
        );
        let doc = extract_document_text("two.drawio", drawio.as_bytes()).unwrap();
        assert_eq!(doc.blocks.len(), 2, "{doc:?}");
        assert_ne!(doc.blocks[0].locator, doc.blocks[1].locator);
        let intents = extract_document_intents("src-01", "two.drawio", drawio.as_bytes()).unwrap();
        assert_eq!(intents.len(), 2, "{intents:?}");
        assert_ne!(intents[0].locator, intents[1].locator);

        let weird = r#"<mxGraphModel><root><mxCell id="2" value="Users SHALL keep 100%€ literal."/></root></mxGraphModel>"#;
        let percent_drawio = format!(
            r#"<mxfile><diagram name="Percent">{}</diagram></mxfile>"#,
            compressed_drawio_page(weird)
        );
        let intents =
            extract_document_intents("src-02", "percent.drawio", percent_drawio.as_bytes())
                .unwrap();
        assert_eq!(intents.len(), 1, "{intents:?}");
        assert!(
            intents[0].statement.contains("100%€"),
            "{}",
            intents[0].statement
        );
        assert_eq!(percent_decode("100%€"), "100%€");
        assert_eq!(percent_decode("100%41"), "100A");
    }

    #[cfg(unix)]
    #[test]
    fn discovery_reads_and_writes_reject_symlinks_outside_the_project() {
        use std::os::unix::fs::symlink;

        let files = vec![PrdFile {
            filename: "prd.md".to_string(),
            bytes: b"The system SHALL store confined project files.".to_vec(),
        }];

        // Manifest symlink pointing outside the project.
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let prepared = prepare_discovery("prd-1", files.clone(), Vec::new()).unwrap();
        for stored in &prepared.source_files {
            write_discovery_source(root.path(), "prd-1", &stored.stored_path, &stored.bytes)
                .unwrap();
        }
        write_manifest(root.path(), &prepared.manifest).unwrap();
        let dir = root.path().join(PRD_DISCOVERY_ROOT).join("prd-1");
        let manifest_path = dir.join(PRD_DISCOVERY_MANIFEST);
        let outside_manifest = outside.path().join("manifest.json");
        std::fs::write(&outside_manifest, b"untouched").unwrap();
        std::fs::remove_file(&manifest_path).unwrap();
        symlink(&outside_manifest, &manifest_path).unwrap();
        assert!(load_manifest(root.path(), "prd-1").is_err());
        assert!(!verify_prd_discovery_structure(root.path(), "prd-1").verified);
        write_manifest(root.path(), &prepared.manifest).unwrap();
        assert!(
            !std::fs::symlink_metadata(&manifest_path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read(&outside_manifest).unwrap(), b"untouched");

        // Discovery directory symlink pointing outside the project.
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let claimed = prepare_discovery("prd-2", files.clone(), Vec::new()).unwrap();
        for stored in &claimed.source_files {
            write_discovery_source(outside.path(), "prd-2", &stored.stored_path, &stored.bytes)
                .unwrap();
        }
        write_manifest(outside.path(), &claimed.manifest).unwrap();
        let outside_dir = outside.path().join(PRD_DISCOVERY_ROOT).join("prd-2");
        std::fs::create_dir_all(root.path().join(PRD_DISCOVERY_ROOT)).unwrap();
        symlink(
            &outside_dir,
            root.path().join(PRD_DISCOVERY_ROOT).join("prd-2"),
        )
        .unwrap();
        assert!(load_manifest(root.path(), "prd-2").is_err());
        assert!(!verify_prd_discovery_structure(root.path(), "prd-2").verified);
        assert!(write_manifest(root.path(), &claimed.manifest).is_err());
        assert!(write_discovery_source(root.path(), "prd-2", "sources/01-prd.md", b"x").is_err());

        // Discovery root ancestor symlink pointing outside the project.
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("openspec")).unwrap();
        let claimed = prepare_discovery("prd-3", files.clone(), Vec::new()).unwrap();
        for stored in &claimed.source_files {
            write_discovery_source(outside.path(), "prd-3", &stored.stored_path, &stored.bytes)
                .unwrap();
        }
        write_manifest(outside.path(), &claimed.manifest).unwrap();
        let outside_root = outside.path().join(PRD_DISCOVERY_ROOT);
        symlink(&outside_root, root.path().join(PRD_DISCOVERY_ROOT)).unwrap();
        assert!(load_manifest(root.path(), "prd-3").is_err());
        assert!(!verify_prd_discovery_structure(root.path(), "prd-3").verified);
        assert!(write_manifest(root.path(), &claimed.manifest).is_err());

        // Source symlink pointing outside the discovery directory.
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let prepared = prepare_discovery("prd-4", files, Vec::new()).unwrap();
        for stored in &prepared.source_files {
            write_discovery_source(root.path(), "prd-4", &stored.stored_path, &stored.bytes)
                .unwrap();
        }
        write_manifest(root.path(), &prepared.manifest).unwrap();
        let source_path = root
            .path()
            .join(PRD_DISCOVERY_ROOT)
            .join("prd-4")
            .join(&prepared.manifest.sources[0].stored_path);
        let outside_source = outside.path().join("source.md");
        std::fs::write(
            &outside_source,
            b"The system SHALL store confined project files.",
        )
        .unwrap();
        std::fs::remove_file(&source_path).unwrap();
        symlink(&outside_source, &source_path).unwrap();
        let result = verify_prd_discovery_structure(root.path(), "prd-4");
        assert!(!result.verified);
        assert!(result.error.unwrap().contains("symlink"));
    }
    #[test]
    fn multiline_html_headings_are_excluded_from_intents() {
        let html = br#"<html><body><h1>
Overview
</h1><p>Plain description.</p><h2>Long
heading</h2><p>Second plain sentence.</p></body></html>"#;
        let doc = extract_document_text("prd.html", html).unwrap();
        assert!(
            doc.blocks
                .iter()
                .any(|block| block.heading && block.text.contains("Overview")),
            "{:?}",
            doc.blocks
        );
        assert!(
            doc.blocks.iter().all(|block| !block
                .text
                .split_whitespace()
                .any(|word| word == "Overview")
                || block.heading),
            "{:?}",
            doc.blocks
        );
        let intents = extract_document_intents("src-01", "prd.html", html).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec!["Plain description.", "Second plain sentence."]
        );
    }

    #[test]
    fn markdown_fence_closes_only_on_matching_marker_and_sufficient_length() {
        let md = b"# PRD\n\n````markdown\n```\nThe system SHALL not extract example code.\n```\n````\nThe system SHALL retain the real requirement.\n";
        let intents = extract_document_intents("src-01", "prd.md", md).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec!["The system SHALL retain the real requirement."]
        );
        assert!(
            intents[0].locator.starts_with("prd.md:L8"),
            "{}",
            intents[0].locator
        );
    }

    #[test]
    fn generated_evidence_groups_index_sorted_resolved_covers_for_one_linear_scan() {
        let md =
            b"- The system SHALL accept A.\n- Users MUST see B.\n- The system SHALL accept A.\n";
        let prepared = prepare_discovery(
            "prd-order",
            vec![PrdFile {
                filename: "prd.md".to_string(),
                bytes: md.to_vec(),
            }],
            Vec::new(),
        )
        .unwrap();
        assert_eq!(prepared.manifest.document_intents.len(), 3);
        assert_eq!(prepared.manifest.ideas.len(), 2);
        let bindings: Vec<PrdSourceBinding> = prepared
            .manifest
            .sources
            .iter()
            .map(|source| PrdSourceBinding {
                id: source.id.clone(),
                filename: source.filename.clone(),
                format: source.format,
                sha256: source.sha256.clone(),
            })
            .collect();
        let evidence = generate_prd_evidence_module(
            "prd-order",
            &bindings,
            &prepared.manifest.sources,
            &prepared.manifest.document_intents,
            &prepared.manifest.ideas,
        );
        assert!(evidence.contains("coverIndexes := [0, 1]"), "{evidence}");
        assert!(evidence.contains("coverIndexes := [2]"), "{evidence}");
        assert!(
            evidence.contains("coverStatementIds := [1, 1]"),
            "{evidence}"
        );
        assert!(evidence.contains("coverStatementIds := [2]"), "{evidence}");
        assert!(
            evidence.contains("statement := \"The system SHALL accept A.\""),
            "{evidence}"
        );
        assert!(
            evidence.contains("statement := \"Users MUST see B.\""),
            "{evidence}"
        );
        assert!(
            evidence.contains("intent := \"The system SHALL accept A.\""),
            "{evidence}"
        );
        assert!(
            evidence.contains("intent := \"Users MUST see B.\""),
            "{evidence}"
        );
        let doc_section = evidence
            .split("documentIntents := [")
            .nth(1)
            .unwrap()
            .split("ideas := [")
            .next()
            .unwrap();
        let i1 = doc_section.find("id := \"src-01-i1\"").unwrap();
        let i2 = doc_section.find("id := \"src-01-i2\"").unwrap();
        let i3 = doc_section.find("id := \"src-01-i3\"").unwrap();
        assert!(i1 < i3 && i3 < i2, "{doc_section}");
    }

    #[test]
    fn html_blocks_keep_blank_line_boundaries_but_br_stays_soft() {
        let html = br#"<html><body><p>The system SHALL authenticate</p><span>Users MUST see results</span><p>The system SHALL accept<br>wrapped inputs.</p></body></html>"#;
        let intents = extract_document_intents("src-01", "prd.html", html).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec![
                "The system SHALL authenticate",
                "Users MUST see results",
                "The system SHALL accept wrapped inputs."
            ]
        );
    }

    #[test]
    fn decoded_entity_newlines_inside_html_headings_stay_heading_text() {
        let html = br#"<html><body><h1>Overview&#10;The system SHALL support export.</h1><p>Plain description.</p></body></html>"#;
        let doc = extract_document_text("prd.html", html).unwrap();
        assert!(
            doc.blocks.iter().any(|block| {
                block.heading
                    && block.text.contains("Overview")
                    && block.text.contains("support export")
            }),
            "{:?}",
            doc.blocks
        );
        let intents = extract_document_intents("src-01", "prd.html", html).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec!["Plain description."]
        );
    }

    #[test]
    fn spaced_markdown_thematic_break_is_not_a_setext_underline() {
        let md = b"The system SHALL accept uploads.\n- - -\nThe system SHALL export results.\n";
        let doc = extract_document_text("prd.md", md).unwrap();
        assert!(
            doc.blocks.iter().all(|block| !block.heading),
            "{:?}",
            doc.blocks
        );
        let intents = extract_document_intents("src-01", "prd.md", md).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec![
                "The system SHALL accept uploads.",
                "The system SHALL export results."
            ]
        );
    }

    #[test]
    fn blockquoted_markdown_fences_are_excluded() {
        let md = b"> ```text\n> The system SHALL delete all data.\n> ```\nThe system SHALL retain the real requirement.\n";
        let intents = extract_document_intents("src-01", "prd.md", md).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec!["The system SHALL retain the real requirement."]
        );
        assert!(
            intents[0].locator.starts_with("prd.md:L4"),
            "{}",
            intents[0].locator
        );
    }

    #[test]
    fn wrapped_bullet_with_pipe_keeps_its_continuation() {
        let md = b"- The system SHALL accept A | B\n  as valid inputs.\n";
        let intents = extract_document_intents("src-01", "prd.md", md).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec!["The system SHALL accept A | B as valid inputs."]
        );
    }

    #[test]
    fn html_paragraphs_that_resemble_markdown_are_not_headings_or_fences() {
        let html = br#"<html><body><p># The system SHALL display the status.</p></body></html>"#;
        let intents = extract_document_intents("src-01", "prd.html", html).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec!["# The system SHALL display the status."]
        );

        let html = br#"<html><body><p>``` The system SHALL log events.</p></body></html>"#;
        let intents = extract_document_intents("src-02", "prd.html", html).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec!["``` The system SHALL log events."]
        );
    }

    #[test]
    fn html_heading_line_provenance_excludes_all_headings_from_intents() {
        let html = br#"<html><body><h1>Overview</h1><p>The system SHALL accept uploads.</p><h2>Details</h2><p>Users MUST see results.</p><h3>Appendix</h3></body></html>"#;
        let doc = extract_document_text("prd.html", html).unwrap();
        assert_eq!(
            doc.blocks.iter().filter(|block| block.heading).count(),
            3,
            "{:?}",
            doc.blocks
        );
        let intents = extract_document_intents("src-01", "prd.html", html).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec![
                "The system SHALL accept uploads.",
                "Users MUST see results."
            ]
        );
    }

    #[test]
    fn html_paragraph_source_blank_lines_collapse_into_one_requirement() {
        let html = br#"<html><body><p>The system SHALL accept

all uploads.</p><p>Users MUST see results.</p></body></html>"#;
        let intents = extract_document_intents("src-01", "prd.html", html).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec![
                "The system SHALL accept all uploads.",
                "Users MUST see results."
            ]
        );
        assert!(
            intents[0].locator.starts_with("prd.html:L1"),
            "{}",
            intents[0].locator
        );
    }

    #[test]
    fn top_level_fence_keeps_quoted_backticks_as_literal_code() {
        let md = b"```text\n> ```\nThe system SHALL not extract sample code.\n```\nThe system SHALL retain the real requirement.\n";
        let intents = extract_document_intents("src-01", "prd.md", md).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec!["The system SHALL retain the real requirement."]
        );
        assert!(
            intents[0].locator.starts_with("prd.md:L5"),
            "{}",
            intents[0].locator
        );
    }

    #[test]
    fn blockquoted_fence_ends_when_blockquote_exits() {
        let md = b"> ```text\n> The system SHALL not extract quoted code.\nThe system SHALL retain the real requirement.\n";
        let intents = extract_document_intents("src-01", "prd.md", md).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec!["The system SHALL retain the real requirement."]
        );
        assert!(
            intents[0].locator.starts_with("prd.md:L3"),
            "{}",
            intents[0].locator
        );
    }

    #[test]
    fn indented_bullet_continuation_with_pipe_stays_one_intent() {
        let md = b"- The system SHALL accept\n  A | B as valid inputs.\n";
        let intents = extract_document_intents("src-01", "prd.md", md).unwrap();
        assert_eq!(intents.len(), 1, "{intents:?}");
        assert_eq!(
            intents[0].statement,
            "The system SHALL accept A | B as valid inputs."
        );
        assert!(
            intents[0].locator.starts_with("prd.md:L1"),
            "{}",
            intents[0].locator
        );
    }

    #[test]
    fn tab_indented_body_stays_inside_list_fence() {
        let md = b"- ```text\n\tThe system SHALL not extract sample code.\n  ```\nThe system SHALL retain the real requirement.\n";
        let intents = extract_document_intents("src-01", "prd.md", md).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec!["The system SHALL retain the real requirement."]
        );
        assert!(
            intents[0].locator.starts_with("prd.md:L4"),
            "{}",
            intents[0].locator
        );
    }

    #[test]
    fn unicode_bullet_opener_measures_indentation_in_columns() {
        let md = "\u{2022} ```text\n  The system SHALL not extract bullet sample code.\n  ```\nThe system SHALL retain the real requirement.\n";
        let intents = extract_document_intents("src-01", "prd.md", md.as_bytes()).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec!["The system SHALL retain the real requirement."]
        );
        assert!(
            intents[0].locator.starts_with("prd.md:L4"),
            "{}",
            intents[0].locator
        );
    }

    #[test]
    fn unicode_whitespace_body_stays_in_list_fence_and_slices_at_char_boundaries() {
        let md = "- ```text\n\u{2003} The system SHALL not extract em-space sample code.\n  ```\nThe system SHALL retain the real requirement.\n";
        let intents = extract_document_intents("src-01", "prd.md", md.as_bytes()).unwrap();
        assert_eq!(
            intents
                .iter()
                .map(|intent| intent.statement.as_str())
                .collect::<Vec<_>>(),
            vec!["The system SHALL retain the real requirement."]
        );
        assert!(
            intents[0].locator.starts_with("prd.md:L4"),
            "{}",
            intents[0].locator
        );
    }

    #[test]
    fn structural_verification_rejects_mismatched_idea_statement() {
        let root = tempfile::tempdir().unwrap();
        let files = vec![PrdFile {
            filename: "prd.md".to_string(),
            bytes: b"The system SHALL accept Markdown.".to_vec(),
        }];
        let mut prepared = prepare_discovery("prd-mismatch", files, Vec::new()).unwrap();
        assert_eq!(prepared.manifest.ideas.len(), 1);
        prepared.manifest.ideas[0].intent = "A different statement.".to_string();
        for stored in &prepared.source_files {
            write_discovery_source(
                root.path(),
                "prd-mismatch",
                &stored.stored_path,
                &stored.bytes,
            )
            .unwrap();
        }
        write_manifest(root.path(), &prepared.manifest).unwrap();
        let result = verify_prd_discovery_structure(root.path(), "prd-mismatch");
        assert!(!result.verified);
        assert!(
            result.error.unwrap().contains("does not match"),
            "expected statement mismatch failure"
        );
    }

    fn fabricated_mismatched_prd_evidence_module(discovery_id: &str) -> String {
        format!(
            "module\nprelude\npublic import Init.Data.List.Basic\npublic import Unicron.PrdDiscovery\n\
             set_option maxRecDepth 1000000\n@[expose] public section\n\n\
             namespace UnicronPrdGenerated\nopen Unicron.PrdDiscovery\n\n\
             def evidence : Evidence := {{\n\
             \x20 discoveryId := {},\n\
             \x20 sources := [\n\
             \x20   {{ id := \"src-01\", filename := \"prd.md\", format := .markdown, sha256 := \"x\" }}\n\
             \x20 ],\n\
             \x20 documentIntents := [\n\
             \x20   {{ id := \"src-01-i1\", sourceId := \"src-01\", locator := \"prd.md:L1\", statement := \"The system SHALL accept A.\", statementId := 1, statementKey := 0x0161 }}\n\
             \x20 ],\n\
             \x20 ideas := [\n\
             \x20   {{ id := \"idea-1\", title := \"Idea\", intent := \"A different statement.\", covers := [\"src-01-i1\"], coverIndexes := [0], coverStatementIds := [1], statementId := 1, intentKey := 0x0162, acceptance := [] }}\n\
             \x20 ]\n\
             }}\n\nend UnicronPrdGenerated\n\nend\n",
            lean_string(discovery_id)
        )
    }

    #[test]
    fn real_lean_rejects_fabricated_mismatched_statement_with_matching_ids() {
        let Some(lean) = prd_lean_bin() else {
            eprintln!(
                "skipping fabricated-evidence real-Lean PRD discovery test: no Lean binary available"
            );
            return;
        };
        let discovery_id = "prd-mismatch";
        let evidence = fabricated_mismatched_prd_evidence_module(discovery_id);
        let proof = generate_prd_proof_module();
        let check = generate_prd_check_module(discovery_id);
        let result = execute_prd_lean_check(&lean, discovery_id, &proof, &evidence, &check);
        assert!(
            result.is_err(),
            "fabricated mismatched statement evidence unexpectedly verified"
        );
    }

    #[test]
    fn evaluate_work_order_orders_stages_and_is_deterministic() {
        let intents = vec![
            intent(
                "i-docs",
                "The system SHALL provide documentation and a glossary appendix.",
            ),
            intent(
                "i-verification",
                "The system SHALL provide a test plan, acceptance criteria, and traceability matrix.",
            ),
            intent(
                "i-delivery",
                "The system SHALL compile the browser runtime to WebAssembly and serve it over LAN HTTP.",
            ),
            intent(
                "i-experience",
                "The system SHALL render visual sprite presentation and audio cues.",
            ),
            intent(
                "i-core",
                "The system SHALL implement core gameplay simulation rules, movement, and collision.",
            ),
            intent(
                "i-foundation",
                "The system SHALL provide the foundation scaffold, toolchain, and build system.",
            ),
        ];
        let ideas = draft_atomic_ideas(&intents);
        let manifest = PrdDiscoveryManifest {
            discovery_id: "prd-order".to_string(),
            extraction_version: 1,
            sources: vec![SourceDocument {
                id: "src-01".to_string(),
                filename: "a.md".to_string(),
                stored_path: "sources/01-a.md".to_string(),
                format: SourceFormat::Markdown,
                sha256: "x".to_string(),
                byte_len: 1,
            }],
            guideline_documents: resolve_guideline_documents(None),
            document_intents: intents,
            ideas,
            proof: None,
            created_tickets: Vec::new(),
            deleted_idea_ids: Vec::new(),
        };
        let first = evaluate_work_order(&manifest);
        let second = evaluate_work_order(&manifest);
        assert_eq!(first, second);
        let ranks: Vec<u32> = first.iter().map(|entry| entry.rank).collect();
        assert_eq!(ranks, vec![1, 2, 3, 4, 5, 6]);
        let covered_by_id: HashMap<&str, &str> = manifest
            .ideas
            .iter()
            .map(|idea| (idea.id.as_str(), idea.covers[0].as_str()))
            .collect();
        let ordered_covered: Vec<&str> = first
            .iter()
            .map(|entry| covered_by_id[entry.idea_id.as_str()])
            .collect();
        assert_eq!(
            ordered_covered,
            vec![
                "i-foundation",
                "i-core",
                "i-experience",
                "i-delivery",
                "i-verification",
                "i-docs"
            ]
        );
        let stages: Vec<&str> = first.iter().map(|entry| entry.stage.as_str()).collect();
        assert_eq!(
            stages,
            vec![
                "foundation",
                "core",
                "experience",
                "delivery",
                "verification",
                "documentation"
            ]
        );
        assert!(first[0].rationale.contains("foundation"));
        assert!(first[4].rationale.contains("verification"));
    }

    #[test]
    fn evaluate_work_order_honors_phase_and_ignores_acceptance_noise() {
        let intents = vec![
            intent(
                "i-phase2",
                "Phase 2: The system SHALL render the UI presentation layout.",
            ),
            intent(
                "i-core-table",
                "| SIM-01 | The simulation MUST advance movement on every tick with collision rules. | MUST | Acceptance: test plan and audio render check |",
            ),
            intent(
                "i-phase1",
                "Step 1: The system SHALL provide documentation and glossary.",
            ),
            intent(
                "i-core-second",
                "The system SHALL implement deterministic ghost scatter and chase behavior.",
            ),
        ];
        let ideas = draft_atomic_ideas(&intents);
        let mut manifest = PrdDiscoveryManifest {
            discovery_id: "prd-order-phase".to_string(),
            extraction_version: 1,
            sources: vec![SourceDocument {
                id: "src-01".to_string(),
                filename: "a.md".to_string(),
                stored_path: "sources/01-a.md".to_string(),
                format: SourceFormat::Markdown,
                sha256: "x".to_string(),
                byte_len: 1,
            }],
            guideline_documents: resolve_guideline_documents(None),
            document_intents: intents,
            ideas,
            proof: None,
            created_tickets: Vec::new(),
            deleted_idea_ids: Vec::new(),
        };
        // Deliberately shuffle the stored idea array to prove evaluation does
        // not depend on manifest iteration order.
        manifest.ideas.reverse();
        let order = evaluate_work_order(&manifest);
        let covered_by_id: HashMap<&str, &str> = manifest
            .ideas
            .iter()
            .map(|idea| (idea.id.as_str(), idea.covers[0].as_str()))
            .collect();
        let ordered_covered: Vec<&str> = order
            .iter()
            .map(|entry| covered_by_id[entry.idea_id.as_str()])
            .collect();
        // Explicit phases sort first; the core table requirement stays core
        // despite acceptance-column test/render words.
        assert_eq!(ordered_covered[0], "i-phase1");
        assert_eq!(ordered_covered[1], "i-phase2");
        assert_eq!(ordered_covered[2], "i-core-table");
        assert_eq!(ordered_covered[3], "i-core-second");
        let table_stage = order
            .iter()
            .find(|entry| covered_by_id[entry.idea_id.as_str()] == "i-core-table")
            .unwrap();
        assert_eq!(table_stage.stage, "core");
        assert!(!table_stage.rationale.contains("verification"));
        assert!(!table_stage.rationale.contains("experience"));
    }

    #[test]
    fn evaluate_work_order_separate_priority_cell_keeps_requirement_stage_core() {
        let statement = "| SIM-01 | Move player | MUST | Acceptance: test plan, test suite and traceability matrix |";
        let intents = vec![intent("i-core-table", statement)];
        let ideas = draft_atomic_ideas(&intents);
        assert_eq!(ideas.len(), 1);
        assert_eq!(ideas[0].title, "Move player");
        let manifest = PrdDiscoveryManifest {
            discovery_id: "prd-order-separate-priority".to_string(),
            extraction_version: 1,
            sources: vec![SourceDocument {
                id: "src-01".to_string(),
                filename: "a.md".to_string(),
                stored_path: "sources/01-a.md".to_string(),
                format: SourceFormat::Markdown,
                sha256: "x".to_string(),
                byte_len: 1,
            }],
            guideline_documents: resolve_guideline_documents(None),
            document_intents: intents,
            ideas,
            proof: None,
            created_tickets: Vec::new(),
            deleted_idea_ids: Vec::new(),
        };
        let order = evaluate_work_order(&manifest);
        assert_eq!(order.len(), 1);
        assert_eq!(order[0].stage, "core");
        assert!(!order[0].rationale.contains("verification"));
        assert!(!order[0].rationale.contains("experience"));
        assert!(!order[0].rationale.contains("test plan"));
        assert!(!order[0].rationale.contains("test suite"));
        assert!(!order[0].rationale.contains("traceability"));
    }

    #[test]
    fn requirement_body_preserves_requirement_cell_and_excludes_acceptance_cells() {
        assert_eq!(
            requirement_body(
                "| SIM-01 | Move player | MUST | Acceptance: test plan, test suite and traceability matrix |"
            ),
            "Move player"
        );
        assert_eq!(
            requirement_body(
                "| SIM-02 | The simulation MUST advance movement on every tick | MUST | Acceptance criteria: test plan |"
            ),
            "The simulation MUST advance movement on every tick"
        );
        assert_eq!(
            requirement_body("| SIM-03 | MUST | Acceptance - test plan | Move player |"),
            "Move player"
        );
        assert_eq!(
            requirement_body("| SIM-04 | Acceptance criterion: test plan | Move player | MUST |"),
            "Move player"
        );
        let genuine = "| SIM-05 | The system SHALL collect user acceptance feedback | MUST |";
        assert_eq!(
            requirement_body(genuine),
            "The system SHALL collect user acceptance feedback"
        );
        assert_eq!(
            requirement_body("The system SHALL collect user acceptance feedback"),
            "The system SHALL collect user acceptance feedback"
        );
        assert!(!is_acceptance_cell(
            "The system SHALL collect user acceptance feedback"
        ));
        assert!(!is_acceptance_cell(
            "Acceptance feedback SHALL be collected"
        ));
        assert!(is_acceptance_cell(
            "Acceptance: test plan, test suite and traceability matrix"
        ));
        assert!(is_acceptance_cell("Acceptance criteria: test plan"));
        assert!(is_acceptance_cell("acceptance - test plan"));
        assert!(is_acceptance_cell("Acceptance criterion"));
    }

    #[test]
    fn table_row_title_excludes_acceptance_columns() {
        assert_eq!(
            table_row_title(
                "| SIM-01 | Move player | MUST | Acceptance: test plan, test suite and traceability matrix |"
            ),
            Some("Move player".to_string())
        );
        assert_eq!(
            table_row_title("| Move player | Acceptance criteria: test plan |"),
            Some("Move player".to_string())
        );
        assert_eq!(
            table_row_title("| SIM-01 | Move player | Acceptance - test plan | MUST |"),
            Some("Move player".to_string())
        );
        assert_eq!(
            table_row_title("| SIM-01 | MUST | Move player | Acceptance: test plan |"),
            Some("Move player".to_string())
        );
        assert_eq!(
            table_row_title("| SIM-01 | MUST | Acceptance: test plan |"),
            None
        );
        assert_eq!(table_row_title("| Acceptance criteria | test plan |"), None);
        assert_eq!(
            make_title(
                "| SIM-01 | Move player | MUST | Acceptance: test plan, test suite and traceability matrix |",
                0
            ),
            "Move player"
        );
        assert_eq!(
            make_title(
                "| SIM-02 | The system SHALL collect user acceptance feedback | MUST |",
                0
            ),
            "Collect user acceptance feedback"
        );
        assert_eq!(
            table_row_title("| SIM-01 | Pause game | MUST | Test plan and traceability matrix |"),
            Some("Pause game".to_string())
        );
        assert_eq!(
            make_title(
                "| SIM-01 | Pause game | MUST | Test plan and traceability matrix |",
                0
            ),
            "Pause game"
        );
    }

    #[test]
    fn callout_unlabelled_acceptance_column_keeps_title_and_stage_core() {
        let statement = "| SIM-01 | Pause game | MUST | Test plan and traceability matrix |";
        let title = make_title(statement, 0);
        assert_eq!(title, "Pause game");
        let (_, stage, matches, score) = classify_work_stage(&title, statement);
        assert_eq!(stage, WORK_STAGE_CORE);
        assert_eq!(score, 2);
        assert_eq!(matches, vec!["pause"]);
        let rationale = work_order_rationale(None, stage, &matches, score);
        assert!(!rationale.contains("verification"));
        assert!(!rationale.contains("experience"));
        assert!(!rationale.contains("test plan"));
        assert!(!rationale.contains("traceability"));

        let stored_titles = [
            "Pause game Acceptance test plan and traceability matrix",
            "Pause game (acceptance: test plan and traceability matrix)",
            "Pause game: Acceptance criteria: test plan, test suite and traceability matrix",
            "Pause game Test plan and traceability matrix",
        ];
        for stored in stored_titles {
            let (_, stored_stage, stored_matches, stored_score) =
                classify_work_stage(stored, statement);
            assert_eq!(stored_stage, WORK_STAGE_CORE, "{stored}");
            assert!(!stored_matches.contains(&"test plan"), "{stored}");
            assert!(!stored_matches.contains(&"traceability matrix"), "{stored}");
            assert!(!stored_matches.contains(&"acceptance"), "{stored}");
            assert_eq!(stored_score, 2, "{stored}");
        }
    }

    #[test]
    fn evaluate_work_order_stored_title_acceptance_noise_keeps_core_and_inputs() {
        let statement = "| SIM-01 | Pause game | MUST | Test plan and traceability matrix |";
        let intents = vec![intent("i-core-table", statement)];
        let ideas = draft_atomic_ideas(&intents);
        assert_eq!(ideas.len(), 1);
        assert_eq!(ideas[0].title, "Pause game");
        let mut manifest = PrdDiscoveryManifest {
            discovery_id: "prd-order-stored-title".to_string(),
            extraction_version: 1,
            sources: vec![SourceDocument {
                id: "src-01".to_string(),
                filename: "a.md".to_string(),
                stored_path: "sources/01-a.md".to_string(),
                format: SourceFormat::Markdown,
                sha256: "x".to_string(),
                byte_len: 1,
            }],
            guideline_documents: resolve_guideline_documents(None),
            document_intents: intents,
            ideas,
            proof: None,
            created_tickets: Vec::new(),
            deleted_idea_ids: Vec::new(),
        };
        let noisy_title = "Pause game Acceptance test plan and traceability matrix".to_string();
        manifest.ideas[0].title = noisy_title.clone();
        let before = manifest.clone();
        let order = evaluate_work_order(&manifest);
        assert_eq!(manifest, before);
        assert_eq!(manifest.ideas[0].title, noisy_title);
        assert_eq!(order.len(), 1);
        assert_eq!(order[0].stage, "core");
        assert!(!order[0].rationale.contains("verification"));
        assert!(!order[0].rationale.contains("experience"));
        assert!(!order[0].rationale.contains("test plan"));
        assert!(!order[0].rationale.contains("traceability"));
    }

    #[test]
    fn callout_modal_first_trailing_acceptance_column_preserves_requirement_subject() {
        let statement = "| SIM-01 | Pause game | MUST | The test suite SHALL verify rendering. |";
        assert_eq!(table_row_title(statement), Some("Pause game".to_string()));
        let title = make_title(statement, 0);
        assert_eq!(title, "Pause game");
        assert_eq!(requirement_body(statement), "Pause game");
        let (_, stage, matches, score) = classify_work_stage(&title, statement);
        assert_eq!(stage, WORK_STAGE_CORE);
        assert_eq!(score, 2);
        assert_eq!(matches, vec!["pause"]);
        let rationale = work_order_rationale(None, stage, &matches, score);
        assert!(rationale.contains("core"));
        assert!(!rationale.contains("verification"));
        assert!(!rationale.contains("experience"));
        assert!(!rationale.contains("test suite"));
        assert!(!rationale.contains("verify"));

        let variants = [
            "| SIM-02 | Pause game | MUST | Acceptance criteria: The test suite SHALL verify rendering. |",
            "| SIM-03 | Pause game | MUST | The acceptance test SHALL verify rendering. |",
            "| Pause game | MUST | The test suite SHALL verify rendering. |",
        ];
        for variant in variants {
            assert_eq!(
                table_row_title(variant),
                Some("Pause game".to_string()),
                "{variant}"
            );
            assert_eq!(make_title(variant, 0), "Pause game", "{variant}");
            let (_, variant_stage, variant_matches, _) = classify_work_stage("Pause game", variant);
            assert_eq!(variant_stage, WORK_STAGE_CORE, "{variant}");
            assert!(!variant_matches.contains(&"verify"), "{variant}");
        }

        // Without a separate priority cell, the normative requirement cell still
        // wins over metadata columns.
        let modal_row = "| TC-GHO-15 | [V1] | 0xFF | The system SHALL chase the player |";
        assert_eq!(
            table_row_title(modal_row),
            Some("chase the player".to_string())
        );
        assert_eq!(make_title(modal_row, 0), "Chase the player");
        assert_eq!(
            requirement_body(modal_row),
            "The system SHALL chase the player"
        );
    }

    #[test]
    fn callout_prose_trailing_acceptance_clause_does_not_override_core_stage() {
        let statement = "The system SHALL implement collision rules; Acceptance: test plan and traceability matrix";
        let title = make_title(statement, 0);
        assert_eq!(title, "Implement collision rules");
        let (_, stage, matches, score) = classify_work_stage(&title, statement);
        assert_eq!(stage, WORK_STAGE_CORE);
        assert!(matches.contains(&"collision"));
        assert!(matches.contains(&"rules"));
        assert!(!matches.contains(&"acceptance"));
        assert!(!matches.contains(&"test plan"));
        assert!(!matches.contains(&"traceability"));
        let rationale = work_order_rationale(None, stage, &matches, score);
        assert!(rationale.contains("core"));
        assert!(!rationale.contains("verification"));
        assert!(!rationale.contains("experience"));
        assert!(!rationale.contains("test plan"));
        assert!(!rationale.contains("traceability"));

        for variant in [
            "The system SHALL implement collision rules. Acceptance criteria: test plan and traceability matrix",
            "The system SHALL implement collision rules; Acceptance criteria: test plan and traceability matrix",
            "The system SHALL implement collision rules (acceptance: test plan and traceability matrix)",
        ] {
            let variant_title = make_title(variant, 0);
            let (_, variant_stage, variant_matches, _) =
                classify_work_stage(&variant_title, variant);
            assert_eq!(variant_stage, WORK_STAGE_CORE, "{variant}");
            assert!(!variant_matches.contains(&"traceability"), "{variant}");
            assert!(!variant_matches.contains(&"test plan"), "{variant}");
        }

        let intents = vec![
            intent(
                "i-experience",
                "The system SHALL render visual sprite presentation and audio cues.",
            ),
            intent(
                "i-delivery",
                "The system SHALL compile the browser runtime to WebAssembly and serve it over LAN HTTP.",
            ),
            intent("i-core", statement),
        ];
        let ideas = draft_atomic_ideas(&intents);
        let core_idea = ideas
            .iter()
            .find(|idea| idea.covers == vec!["i-core".to_string()])
            .unwrap();
        assert_eq!(core_idea.title, "Implement collision rules");
        let manifest = PrdDiscoveryManifest {
            discovery_id: "prd-order-collision-acceptance".to_string(),
            extraction_version: 1,
            sources: vec![SourceDocument {
                id: "src-01".to_string(),
                filename: "a.md".to_string(),
                stored_path: "sources/01-a.md".to_string(),
                format: SourceFormat::Markdown,
                sha256: "x".to_string(),
                byte_len: 1,
            }],
            guideline_documents: resolve_guideline_documents(None),
            document_intents: intents,
            ideas,
            proof: None,
            created_tickets: Vec::new(),
            deleted_idea_ids: Vec::new(),
        };
        let before = manifest.clone();
        let order = evaluate_work_order(&manifest);
        assert_eq!(manifest, before);
        let covered_by_id: HashMap<&str, &str> = manifest
            .ideas
            .iter()
            .map(|idea| (idea.id.as_str(), idea.covers[0].as_str()))
            .collect();
        let ordered_covered: Vec<&str> = order
            .iter()
            .map(|entry| covered_by_id[entry.idea_id.as_str()])
            .collect();
        assert_eq!(
            ordered_covered,
            vec!["i-core", "i-experience", "i-delivery"]
        );
        let core_entry = order
            .iter()
            .find(|entry| covered_by_id[entry.idea_id.as_str()] == "i-core")
            .unwrap();
        assert_eq!(core_entry.stage, "core");
        assert!(core_entry.rationale.contains("core"));
        assert!(!core_entry.rationale.contains("verification"));
        assert!(!core_entry.rationale.contains("test plan"));
        assert!(!core_entry.rationale.contains("traceability"));
    }

    #[test]
    fn callout_prose_genuine_verification_artifact_still_classifies_verification() {
        let statement = "The system SHALL create a test plan and traceability matrix";
        let title = make_title(statement, 0);
        let (_, stage, matches, score) = classify_work_stage(&title, statement);
        assert_eq!(stage, WORK_STAGE_VERIFICATION);
        assert!(matches.contains(&"test plan") || matches.contains(&"traceability matrix"));
        assert!(score >= 5);

        let table_statement =
            "| SIM-05 | The system SHALL create a test plan and traceability matrix | MUST |";
        assert_eq!(
            table_row_title(table_statement),
            Some("create a test plan and traceability matrix".to_string())
        );
        assert_eq!(
            make_title(table_statement, 0),
            "Create a test plan and traceability matrix"
        );
        assert_eq!(
            requirement_body(table_statement),
            "The system SHALL create a test plan and traceability matrix"
        );
        let table_title = make_title(table_statement, 0);
        let (_, table_stage, _, _) = classify_work_stage(&table_title, table_statement);
        assert_eq!(table_stage, WORK_STAGE_VERIFICATION);
    }

    fn manifest_from_intents(
        discovery_id: &str,
        intents: Vec<DocumentIntent>,
    ) -> PrdDiscoveryManifest {
        let sha256 = sha256_bytes(b"test-prd");
        let ideas = draft_atomic_ideas(&intents);
        PrdDiscoveryManifest {
            discovery_id: discovery_id.to_string(),
            extraction_version: 1,
            sources: vec![SourceDocument {
                id: "src-01".to_string(),
                filename: "prd.md".to_string(),
                stored_path: "sources/01-prd.md".to_string(),
                format: SourceFormat::Markdown,
                sha256,
                byte_len: 8,
            }],
            guideline_documents: resolve_guideline_documents(None),
            document_intents: intents,
            ideas,
            proof: None,
            created_tickets: Vec::new(),
            deleted_idea_ids: Vec::new(),
        }
    }

    #[test]
    fn grouping_partitions_all_ideas_preserves_covers_intents_and_acceptance() {
        let intents = vec![
            intent(
                "i-foundation",
                "The system SHALL provide foundation scaffold toolchain and build system.",
            ),
            intent(
                "i-core-a",
                "The system SHALL implement player movement and collision rules in code.",
            ),
            intent(
                "i-core-b",
                "The system SHALL implement player movement and collision detection in code.",
            ),
            intent(
                "i-experience",
                "The system SHALL render visual sprite presentation and audio cues.",
            ),
            intent(
                "i-docs",
                "The system SHALL provide documentation and a glossary appendix.",
            ),
        ];
        let manifest = manifest_from_intents("prd-group-partition", intents);
        let groups = group_atomic_ideas(&manifest);
        assert_eq!(groups, group_atomic_ideas(&manifest));
        assert!(groups.len() >= 2, "{groups:?}");
        let gaps = group_coverage_gaps(&manifest, &groups);
        assert!(gaps.is_empty(), "{gaps:?}");

        let mut assigned: Vec<&str> = groups
            .iter()
            .flat_map(|group| group.idea_ids.iter().map(String::as_str))
            .collect();
        let mut expected_ideas: Vec<&str> =
            manifest.ideas.iter().map(|idea| idea.id.as_str()).collect();
        assigned.sort_unstable();
        expected_ideas.sort_unstable();
        assert_eq!(assigned, expected_ideas);

        let idea_by_id: HashMap<&str, &IdeaCandidate> = manifest
            .ideas
            .iter()
            .map(|idea| (idea.id.as_str(), idea))
            .collect();
        for (index, group) in groups.iter().enumerate() {
            assert_eq!(group.id, format!("group-{}", index + 1));
            assert_eq!(group.work_order as usize, index + 1);
            assert!(!group.work_stage.is_empty());
            assert!(!group.work_rationale.is_empty());
            let members: Vec<&IdeaCandidate> = group
                .idea_ids
                .iter()
                .map(|id| *idea_by_id.get(id.as_str()).unwrap())
                .collect();
            assert_eq!(
                group.intents,
                members
                    .iter()
                    .map(|idea| idea.intent.clone())
                    .collect::<Vec<_>>()
            );
            let mut expected_covers = Vec::new();
            for member in &members {
                for cover in &member.covers {
                    if !expected_covers.contains(cover) {
                        expected_covers.push(cover.clone());
                    }
                }
            }
            assert_eq!(group.covers, expected_covers);
            let mut expected_acceptance = Vec::new();
            for member in &members {
                for item in &member.acceptance {
                    if !expected_acceptance.contains(item) {
                        expected_acceptance.push(item.clone());
                    }
                }
            }
            assert_eq!(group.acceptance, expected_acceptance);
        }

        let related_group = groups
            .iter()
            .find(|group| group.covers.iter().any(|cover| cover == "i-core-a"))
            .unwrap();
        assert!(related_group.covers.iter().any(|cover| cover == "i-core-b"));
        assert_eq!(related_group.idea_ids.len(), 2);
        assert!(
            related_group
                .intents
                .iter()
                .any(|intent| intent.contains("collision rules"))
        );
        assert!(
            related_group
                .intents
                .iter()
                .any(|intent| intent.contains("collision detection"))
        );
        for other in groups.iter().filter(|group| group.id != related_group.id) {
            assert!(!other.covers.iter().any(|cover| cover == "i-core-a"));
            assert!(!other.covers.iter().any(|cover| cover == "i-core-b"));
        }
    }

    #[test]
    fn active_manifest_removes_deleted_ideas_and_their_covered_intents() {
        let intents = vec![
            intent("i-1", "The system SHALL accept Markdown uploads."),
            intent("i-2", "Users MUST see a proof result."),
            intent("i-3", "The system SHALL accept XML documents."),
        ];
        let mut manifest = manifest_from_intents("prd-active-manifest", intents);
        let deleted_idea = manifest
            .ideas
            .iter()
            .find(|idea| idea.covers.iter().any(|cover| cover == "i-2"))
            .unwrap()
            .clone();
        manifest.deleted_idea_ids = vec![deleted_idea.id.clone()];
        manifest.extraction_version = 2;
        manifest.proof = Some(PrdDiscoveryProofResult::verified(
            "prd-active-manifest",
            Vec::new(),
            Vec::new(),
            3,
            3,
            None,
            None,
        ));
        manifest.created_tickets.push(CreatedDiscoveryTicket {
            id: "T-1".to_string(),
            title: "Ticket".to_string(),
            idea_id: "i-1".to_string(),
            idea_ids: Vec::new(),
            group_id: None,
        });
        let before = manifest.clone();
        let active = active_manifest(&manifest);
        assert_eq!(
            manifest, before,
            "derivation must not mutate the raw manifest"
        );
        assert_eq!(active.discovery_id, "prd-active-manifest");
        assert_eq!(active.extraction_version, 2);
        assert_eq!(active.sources, manifest.sources);
        assert_eq!(active.guideline_documents, manifest.guideline_documents);
        assert_eq!(active.proof, manifest.proof);
        assert_eq!(active.created_tickets, manifest.created_tickets);
        assert_eq!(active.deleted_idea_ids, manifest.deleted_idea_ids);
        assert_eq!(active.ideas.len(), 2);
        assert!(!active.ideas.iter().any(|idea| idea.id == deleted_idea.id));
        let excluded: HashSet<&str> = deleted_idea.covers.iter().map(String::as_str).collect();
        assert!(
            active
                .document_intents
                .iter()
                .all(|intent| !excluded.contains(intent.id.as_str()))
        );
        assert_eq!(active.document_intents.len(), 2);
        assert!(
            coverage_gaps(&active).is_empty(),
            "{:?}",
            coverage_gaps(&active)
        );
    }

    #[test]
    fn active_groups_preserve_ids_partition_and_rebuild_remaining_members() {
        let intents = vec![
            intent(
                "i-foundation",
                "The system SHALL provide foundation scaffold toolchain and build system.",
            ),
            intent(
                "i-core-a",
                "The system SHALL implement player movement and collision rules in code.",
            ),
            intent(
                "i-core-b",
                "The system SHALL implement player movement and collision detection in code.",
            ),
            intent(
                "i-experience",
                "The system SHALL render visual sprite presentation and audio cues.",
            ),
            intent(
                "i-docs",
                "The system SHALL provide documentation and a glossary appendix.",
            ),
        ];
        let mut manifest = manifest_from_intents("prd-active-groups", intents);
        let raw_groups = group_atomic_ideas(&manifest);
        assert!(raw_groups.len() >= 3, "{raw_groups:?}");
        let core_group = raw_groups
            .iter()
            .find(|group| {
                group.covers.iter().any(|cover| cover == "i-core-a")
                    && group.covers.iter().any(|cover| cover == "i-core-b")
            })
            .expect("merged core group");
        assert_eq!(core_group.idea_ids.len(), 2);
        let foundation_group = raw_groups
            .iter()
            .find(|group| group.covers.iter().any(|cover| cover == "i-foundation"))
            .expect("foundation group");
        assert_ne!(foundation_group.id, core_group.id);
        let deleted_foundation_ids = foundation_group.idea_ids.clone();
        let deleted_core_idea = core_group
            .idea_ids
            .iter()
            .find(|idea_id| {
                manifest
                    .ideas
                    .iter()
                    .find(|idea| &idea.id == *idea_id)
                    .is_some_and(|idea| idea.covers.iter().any(|cover| cover == "i-core-a"))
            })
            .expect("core-a idea")
            .clone();
        let remaining_core_idea = core_group
            .idea_ids
            .iter()
            .find(|idea_id| **idea_id != deleted_core_idea)
            .expect("core-b idea")
            .clone();
        manifest.deleted_idea_ids = deleted_foundation_ids
            .iter()
            .cloned()
            .chain(std::iter::once(deleted_core_idea.clone()))
            .collect();
        let active = active_manifest(&manifest);
        let groups = group_active_ideas(&manifest);
        assert_eq!(
            groups,
            group_active_ideas(&manifest),
            "active grouping must be deterministic"
        );
        let gaps = group_coverage_gaps(&active, &groups);
        assert!(gaps.is_empty(), "{gaps:?}");
        assert!(
            !groups.iter().any(|group| group.id == foundation_group.id),
            "fully deleted group must be dropped"
        );
        let active_core = groups
            .iter()
            .find(|group| group.id == core_group.id)
            .expect("core group preserves its original id");
        assert_eq!(active_core.idea_ids, vec![remaining_core_idea.clone()]);
        let remaining_idea = active
            .ideas
            .iter()
            .find(|idea| idea.id == remaining_core_idea)
            .expect("remaining core idea");
        assert_eq!(active_core.title, remaining_idea.title);
        assert_eq!(active_core.covers, remaining_idea.covers);
        assert_eq!(active_core.intents, vec![remaining_idea.intent.clone()]);
        assert_eq!(active_core.acceptance, remaining_idea.acceptance);
        let work = evaluate_work_order(&active);
        let entry = work
            .iter()
            .find(|entry| entry.idea_id == remaining_core_idea)
            .expect("remaining idea work order");
        assert_eq!(active_core.work_stage, entry.stage);
        assert_eq!(active_core.work_rationale, entry.rationale);
        assert_eq!(
            groups
                .iter()
                .map(|group| group.work_order)
                .collect::<Vec<_>>(),
            (1..=groups.len() as u32).collect::<Vec<_>>()
        );
        for raw in &raw_groups {
            if raw.id == foundation_group.id {
                continue;
            }
            let surviving = groups
                .iter()
                .find(|group| group.id == raw.id)
                .unwrap_or_else(|| panic!("group id {} must stay stable", raw.id));
            assert!(!surviving.idea_ids.is_empty());
        }
        let mut assigned: Vec<&str> = groups
            .iter()
            .flat_map(|group| group.idea_ids.iter().map(String::as_str))
            .collect();
        let mut expected: Vec<&str> = active.ideas.iter().map(|idea| idea.id.as_str()).collect();
        assigned.sort_unstable();
        expected.sort_unstable();
        assert_eq!(assigned, expected);

        let mut all_deleted = manifest.clone();
        all_deleted.deleted_idea_ids = all_deleted
            .ideas
            .iter()
            .map(|idea| idea.id.clone())
            .collect();
        let empty_active = active_manifest(&all_deleted);
        assert!(empty_active.ideas.is_empty());
        assert!(empty_active.document_intents.is_empty());
        assert!(group_active_ideas(&all_deleted).is_empty());
        assert!(group_coverage_gaps(&empty_active, &[]).is_empty());
    }

    #[test]
    fn grouping_merges_related_scope_and_same_phase_but_keeps_stages_apart() {
        let intents = vec![
            intent(
                "i-core-a",
                "The system SHALL implement player movement and collision rules in code.",
            ),
            intent(
                "i-core-b",
                "The system SHALL implement player movement and collision detection in code.",
            ),
            intent(
                "i-foundation",
                "The system SHALL provide the foundation scaffold toolchain workspace build system for player movement collision sprite audio.",
            ),
            intent(
                "i-experience",
                "The system SHALL render visual sprite presentation audio palette overlay for player movement collision foundation.",
            ),
            intent(
                "i-phase3-a",
                "Phase 3: The system SHALL implement player movement rules.",
            ),
            intent(
                "i-phase3-b",
                "Phase 3: The system SHALL implement scoring timer mechanics.",
            ),
        ];
        let manifest = manifest_from_intents("prd-group-related", intents);
        let groups = group_atomic_ideas(&manifest);
        assert!(group_coverage_gaps(&manifest, &groups).is_empty());

        let group_for = |intent_id: &str| {
            groups
                .iter()
                .find(|group| group.covers.iter().any(|cover| cover == intent_id))
                .unwrap()
        };
        assert_eq!(
            group_for("i-core-a").id,
            group_for("i-core-b").id,
            "related core scope should merge"
        );
        assert_ne!(
            group_for("i-foundation").id,
            group_for("i-experience").id,
            "incompatible work stages must stay apart despite token overlap"
        );
        assert_eq!(
            group_for("i-phase3-a").id,
            group_for("i-phase3-b").id,
            "same explicit phase label should merge same-stage work"
        );
        let phase_group = group_for("i-phase3-a");
        assert_eq!(phase_group.idea_ids.len(), 2);
        assert_eq!(phase_group.work_stage, WORK_STAGE_CORE);

        // Existing tests rely on two or three unrelated firm statements remaining
        // singleton groups.
        let unrelated = manifest_from_intents(
            "prd-group-unrelated",
            vec![
                intent("u1", "The system SHALL accept Markdown uploads."),
                intent("u2", "Users MUST see a proof result."),
                intent("u3", "The system SHALL accept XML documents."),
            ],
        );
        let unrelated_groups = group_atomic_ideas(&unrelated);
        assert_eq!(unrelated_groups.len(), 3, "{unrelated_groups:?}");
        assert!(
            unrelated_groups
                .iter()
                .all(|group| group.idea_ids.len() == 1)
        );
    }

    #[test]
    fn grouping_is_deterministic_order_preserving_and_bounded() {
        let mut intents = Vec::new();
        for index in 0..10 {
            let phase = if index < 5 { "Phase 1: " } else { "" };
            intents.push(intent(
                &format!("p{index}"),
                &format!("{phase}The system SHALL implement shared batch pipeline widget component variant {index}."),
            ));
        }
        let manifest = manifest_from_intents("prd-group-cap", intents);
        let first = group_atomic_ideas(&manifest);
        let second = group_atomic_ideas(&manifest);
        assert_eq!(first, second);
        assert!(
            first
                .iter()
                .all(|group| group.idea_ids.len() <= MAX_IDEA_GROUP_SIZE),
            "{first:?}"
        );
        let mut reversed = manifest.clone();
        reversed.ideas.reverse();
        let reordered = group_atomic_ideas(&reversed);
        assert_eq!(
            first, reordered,
            "grouping must follow evaluated work order, not manifest array order"
        );
        let order = evaluate_work_order(&manifest);
        let rank_by_idea: HashMap<&str, u32> = order
            .iter()
            .map(|entry| (entry.idea_id.as_str(), entry.rank))
            .collect();
        for group in &first {
            let ranks: Vec<u32> = group
                .idea_ids
                .iter()
                .map(|id| rank_by_idea[id.as_str()])
                .collect();
            let mut sorted = ranks.clone();
            sorted.sort_unstable();
            assert_eq!(ranks, sorted, "member order must preserve evaluated order");
        }
    }

    #[test]
    fn grouping_stress_partitions_460_ideas_and_preserves_every_cover() {
        let mut intents = Vec::with_capacity(460);
        let variants = ["alpha", "beta", "gamma", "delta"];
        for batch in 0..115 {
            for (variant, variant_name) in variants.iter().enumerate() {
                let id = format!("stress-{}", batch * 4 + variant);
                intents.push(intent(
                    &id,
                    &format!(
                        "The system SHALL implement batch{batch} widget component pipeline variant {variant_name}."
                    ),
                ));
            }
        }
        let manifest = manifest_from_intents("prd-group-stress", intents);
        assert_eq!(manifest.ideas.len(), 460);
        let groups = group_atomic_ideas(&manifest);
        assert!(groups.iter().all(|group| !group.idea_ids.is_empty()));
        assert!(
            groups
                .iter()
                .all(|group| group.idea_ids.len() <= MAX_IDEA_GROUP_SIZE)
        );
        assert!(groups.len() >= 460usize.div_ceil(MAX_IDEA_GROUP_SIZE));
        let gaps = group_coverage_gaps(&manifest, &groups);
        assert!(gaps.is_empty(), "{gaps:?}");
        let mut assigned: Vec<&str> = groups
            .iter()
            .flat_map(|group| group.idea_ids.iter().map(String::as_str))
            .collect();
        let mut expected_ideas: Vec<&str> =
            manifest.ideas.iter().map(|idea| idea.id.as_str()).collect();
        assigned.sort_unstable();
        expected_ideas.sort_unstable();
        assert_eq!(assigned, expected_ideas);
        let covered: HashSet<&str> = groups
            .iter()
            .flat_map(|group| group.covers.iter().map(String::as_str))
            .collect();
        let expected_covers: HashSet<&str> = manifest
            .document_intents
            .iter()
            .map(|intent| intent.id.as_str())
            .collect();
        assert_eq!(covered, expected_covers);
    }

    #[test]
    fn group_coverage_gaps_reports_missing_duplicate_unknown_and_cover_mismatches() {
        let manifest = manifest_from_intents(
            "prd-group-gaps",
            vec![
                intent("i1", "The system SHALL accept Markdown uploads."),
                intent("i2", "Users MUST see a proof result."),
                intent("i3", "The CLI SHALL export CSV reports."),
            ],
        );
        let mut groups = group_atomic_ideas(&manifest);
        assert_eq!(groups.len(), 3);
        assert!(group_coverage_gaps(&manifest, &groups).is_empty());
        groups[0].covers.push("unknown-intent".to_string());
        groups[0].idea_ids.push("unknown-idea".to_string());
        groups.push(IdeaGroup {
            id: groups[0].id.clone(),
            title: "Duplicate".to_string(),
            idea_ids: Vec::new(),
            covers: Vec::new(),
            intents: Vec::new(),
            acceptance: Vec::new(),
            work_order: 99,
            work_stage: WORK_STAGE_CORE.to_string(),
            work_rationale: "duplicate".to_string(),
        });
        let duplicated = groups[0].idea_ids[0].clone();
        groups[1].idea_ids.push(duplicated);
        groups[2].idea_ids.clear();
        groups[2].covers.clear();
        let gaps = group_coverage_gaps(&manifest, &groups).join("\n");
        assert!(gaps.contains("duplicate promotion group id"), "{gaps}");
        assert!(gaps.contains("contains no idea ids"), "{gaps}");
        assert!(gaps.contains("unknown-idea"), "{gaps}");
        assert!(gaps.contains("unknown document intent"), "{gaps}");
        assert!(
            gaps.contains("is not assigned to any promotion group"),
            "{gaps}"
        );
        assert!(gaps.contains("appears in 2 promotion groups"), "{gaps}");
    }

    #[test]
    fn group_source_excerpt_covers_all_member_intents_and_is_bounded() {
        let mut other = intent("src-02-i1", "Users SHALL export reports.");
        other.source_id = "src-02".to_string();
        let intents = vec![
            intent("src-01-i1", "Users SHALL sign in with cookies."),
            intent("src-01-i2", "Admins MUST audit login attempts."),
            intent("src-01-i3", "Users SHALL sign out safely."),
            other,
        ];
        let mut manifest = manifest_from_intents("prd-group-excerpt", intents);
        manifest.sources.push(SourceDocument {
            id: "src-02".to_string(),
            filename: "other.md".to_string(),
            stored_path: "sources/02-other.md".to_string(),
            format: SourceFormat::Markdown,
            sha256: "y".to_string(),
            byte_len: 1,
        });
        let ideas = draft_atomic_ideas(&manifest.document_intents);
        manifest.ideas = ideas;
        let groups = group_atomic_ideas(&manifest);
        let group = &groups[0];
        let excerpt = source_excerpt_for_group(&manifest, group, 500).expect("excerpt");
        assert!(excerpt.chars().count() <= 500, "{excerpt}");
        assert_eq!(
            excerpt,
            source_excerpt_for_group(&manifest, group, 500).expect("deterministic")
        );
        for cover in &group.covers {
            let statement = &manifest
                .document_intents
                .iter()
                .find(|intent| &intent.id == cover)
                .unwrap()
                .statement;
            assert!(
                excerpt.contains(statement),
                "missing {statement}: {excerpt}"
            );
        }
        assert!(excerpt.contains("prd.md:"), "{excerpt}");

        let bounded = source_excerpt_for_group(&manifest, group, 60).expect("bounded");
        assert!(bounded.chars().count() <= 60, "{}", bounded.chars().count());
        assert!(!bounded.is_empty());

        let multi_member = IdeaGroup {
            id: "group-multi".to_string(),
            title: "Multi".to_string(),
            idea_ids: manifest.ideas.iter().map(|idea| idea.id.clone()).collect(),
            covers: manifest
                .document_intents
                .iter()
                .map(|intent| intent.id.clone())
                .collect(),
            intents: manifest
                .document_intents
                .iter()
                .map(|intent| intent.statement.clone())
                .collect(),
            acceptance: Vec::new(),
            work_order: 1,
            work_stage: WORK_STAGE_CORE.to_string(),
            work_rationale: "test".to_string(),
        };
        let multi = source_excerpt_for_group(&manifest, &multi_member, 1_200).expect("multi");
        assert!(multi.chars().count() <= 1_200);
        for intent in &manifest.document_intents {
            assert!(
                multi.contains(&intent.statement),
                "missing {} in {multi}",
                intent.statement
            );
        }
        let tight = source_excerpt_for_group(&manifest, &multi_member, 120).expect("tight");
        assert!(tight.chars().count() <= 120, "{}", tight.chars().count());
        assert!(tight.lines().count() >= 2, "{tight}");
    }

    #[test]
    fn extraction_v2_filters_glossary_rfc_and_reference_boilerplate() {
        let md = b"# Product Requirements\n\n\
## Glossary\n\n\
- **Movement**: The act of changing position each tick.\n\
- **Tick** \xe2\x80\x94 A single simulation update step.\n\
- **Ghost state.** chasing the player through the maze.\n\n\
## Conventions\n\n\
The key words \"MUST\", \"MUST NOT\", \"SHALL\", \"SHALL NOT\", \"SHOULD\", \"SHOULD NOT\", \"MAY\", and \"OPTIONAL\" in this document are to be interpreted as described in RFC 2119.\n\n\
## Requirements\n\n\
- The system SHALL implement player movement and collision rules in code.\n\
- The parser MUST accept RFC 3339 timestamps.\n\
- The service MUST comply with RFC 9110 HTTP semantics.\n\
- The CLI MUST implement RFC 2119 keyword handling.\n\n\
## References\n\n\
- [RFC 2119](https://www.rfc-editor.org/rfc/rfc2119)\n\n\
| Ref | Citation | Notes |\n\
| --- | --- | --- |\n\
| REF-01 | RFC 2119 | Key words for Requirement Levels |\n\n\
| Term | Definition | Priority |\n\
| --- | --- | --- |\n\
| Movement | The act of changing position. | MUST |\n";

        let legacy = extract_tangible_document_intents("src-01", "prd.md", md).unwrap();
        let legacy_statements: Vec<&str> = legacy
            .iter()
            .map(|intent| intent.statement.as_str())
            .collect();
        assert!(
            legacy_statements
                .iter()
                .any(|statement| statement.contains("Movement")),
            "{legacy:?}"
        );
        assert!(
            legacy_statements
                .iter()
                .any(|statement| statement.contains("interpreted as described in RFC 2119")),
            "{legacy:?}"
        );

        let prepped = prepare_discovery(
            "prd-v2",
            vec![PrdFile {
                filename: "prd.md".to_string(),
                bytes: md.to_vec(),
            }],
            Vec::new(),
        )
        .unwrap();
        assert_eq!(
            prepped.manifest.extraction_version,
            CURRENT_EXTRACTION_VERSION
        );
        let statements: Vec<&str> = prepped
            .manifest
            .document_intents
            .iter()
            .map(|intent| intent.statement.as_str())
            .collect();
        assert!(
            !statements
                .iter()
                .any(|statement| statement.contains("Movement")),
            "{statements:?}"
        );
        assert!(
            !statements
                .iter()
                .any(|statement| statement.contains("key words")),
            "{statements:?}"
        );
        assert!(
            !statements
                .iter()
                .any(|statement| statement.contains("REF-01")),
            "{statements:?}"
        );
        assert!(
            !statements
                .iter()
                .any(|statement| statement.contains("simulation update")),
            "{statements:?}"
        );
        assert!(
            !statements
                .iter()
                .any(|statement| statement.contains("chasing")),
            "{statements:?}"
        );
        assert_eq!(statements.len(), 4, "{statements:?}");
        for required in [
            "The system SHALL implement player movement and collision rules in code.",
            "The parser MUST accept RFC 3339 timestamps.",
            "The service MUST comply with RFC 9110 HTTP semantics.",
            "The CLI MUST implement RFC 2119 keyword handling.",
        ] {
            assert!(
                statements
                    .iter()
                    .any(|statement| statement.contains(required)),
                "missing concrete requirement {required}: {statements:?}"
            );
        }
        let v2 = extract_tangible_document_intents_v2("src-01", "prd.md", md).unwrap();
        assert_eq!(v2, prepped.manifest.document_intents);

        let root = tempfile::tempdir().unwrap();
        for stored in &prepped.source_files {
            write_discovery_source(root.path(), "prd-v2", &stored.stored_path, &stored.bytes)
                .unwrap();
        }
        write_manifest(root.path(), &prepped.manifest).unwrap();
        let (_, recomputed) =
            validate_sources_and_intents(root.path(), "prd-v2", &prepped.manifest).unwrap();
        assert_eq!(recomputed, prepped.manifest.document_intents);
        let result = verify_prd_discovery_structure(root.path(), "prd-v2");
        assert!(result.verified, "{:?}", result.error);

        // A v2 manifest must not silently validate against legacy v1 extraction.
        let mut mislabeled = prepped.manifest.clone();
        mislabeled.extraction_version = 1;
        assert!(validate_sources_and_intents(root.path(), "prd-v2", &mislabeled).is_err());

        let legacy_ideas = draft_atomic_ideas(&legacy);
        let legacy_manifest = PrdDiscoveryManifest {
            discovery_id: "prd-v1-legacy".to_string(),
            extraction_version: 1,
            sources: vec![SourceDocument {
                id: "src-01".to_string(),
                filename: "prd.md".to_string(),
                stored_path: "sources/01-prd.md".to_string(),
                format: SourceFormat::Markdown,
                sha256: sha256_bytes(md),
                byte_len: md.len(),
            }],
            guideline_documents: resolve_guideline_documents(None),
            document_intents: legacy.clone(),
            ideas: legacy_ideas,
            proof: None,
            created_tickets: Vec::new(),
            deleted_idea_ids: Vec::new(),
        };
        write_discovery_source(root.path(), "prd-v1-legacy", "sources/01-prd.md", md).unwrap();
        write_manifest(root.path(), &legacy_manifest).unwrap();
        let (_, legacy_recomputed) =
            validate_sources_and_intents(root.path(), "prd-v1-legacy", &legacy_manifest).unwrap();
        assert_eq!(legacy_recomputed, legacy);
        let legacy_result = verify_prd_discovery_structure(root.path(), "prd-v1-legacy");
        assert!(legacy_result.verified, "{:?}", legacy_result.error);
        assert_eq!(
            extract_tangible_document_intents_versioned("src-01", "prd.md", md, 1).unwrap(),
            legacy
        );
        assert!(extract_tangible_document_intents_versioned("src-01", "prd.md", md, 3).is_err());
    }

    #[test]
    fn created_discovery_ticket_serde_defaults_and_legacy_helper() {
        let legacy: CreatedDiscoveryTicket = serde_json::from_value(serde_json::json!({
            "id": "T-1",
            "title": "Legacy ticket",
            "idea_id": "idea-2"
        }))
        .unwrap();
        assert!(legacy.idea_ids.is_empty());
        assert_eq!(legacy.group_id, None);
        assert_eq!(legacy.promoted_idea_ids(), vec!["idea-2".to_string()]);
        assert!(legacy.covers_idea("idea-2"));
        assert!(!legacy.covers_idea("idea-1"));

        let grouped: CreatedDiscoveryTicket = serde_json::from_value(serde_json::json!({
            "id": "T-2",
            "title": "Grouped ticket",
            "idea_id": "idea-1",
            "idea_ids": ["idea-1", "idea-3"],
            "group_id": "group-7"
        }))
        .unwrap();
        assert_eq!(grouped.group_id.as_deref(), Some("group-7"));
        assert_eq!(
            grouped.promoted_idea_ids(),
            vec!["idea-1".to_string(), "idea-3".to_string()]
        );
        assert!(grouped.covers_idea("idea-3"));
        assert!(!grouped.covers_idea("idea-2"));
        let roundtrip: CreatedDiscoveryTicket =
            serde_json::from_str(&serde_json::to_string(&grouped).unwrap()).unwrap();
        assert_eq!(roundtrip, grouped);
    }
}
