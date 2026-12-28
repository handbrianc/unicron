//! Parsing bestpractices sidecar Markdown documents into selectable pieces.
//!
//! The sidecar's `src/*.md` documents are indexed as documents (stable id,
//! path, title, summary) and selectable pieces delimited by Markdown headings.
//! Role steps first determine the documents necessary for the ticket, then
//! prune only the pieces of those selected documents needed for the current
//! agent's context; `resolve_pieces` turns the chosen piece ids back into
//! verbatim text scoped to the selected documents.

use std::collections::HashSet;
use std::path::Path;

use sha2::{Digest, Sha256};

/// Schema tag mixed into [`SidecarLibrary::fingerprint`] so a future library
/// format change is guaranteed to produce a distinct fingerprint.
const FINGERPRINT_SCHEMA_TAG: &str = "unicron-sidecar-library-v1";

fn hash_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

/// Maximum characters of a document summary rendered in selection catalogs.
/// Longer summaries are cut at a word boundary and end with an ellipsis.
pub const DOCUMENT_CATALOG_SUMMARY_MAX_CHARS: usize = 160;

/// One bestpractices document: a sidecar Markdown file with stable identity
/// metadata for document-first selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarDocument {
    /// Stable document identifier within the sidecar (the file stem, e.g.
    /// `vol-12-dark-factory`; duplicate stems get numeric suffixes).
    pub id: String,
    /// Sidecar-relative document path, e.g. `src/vol-01-software-engineering-foundations.md`.
    pub path: String,
    /// Cleaned first title heading (its first level-1 heading when present).
    pub title: String,
    /// Concise summary: the first prose paragraph after the document title.
    pub summary: String,
}

/// One selectable piece of a bestpractices document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarPiece {
    /// Stable identifier within the sidecar (`<doc-key>#<heading-slug>`).
    pub id: String,
    /// The owning document's stable id (the `<doc-key>` prefix).
    pub document_id: String,
    /// Sidecar-relative document path, e.g. `src/vol-01-software-engineering-foundations.md`.
    pub document: String,
    /// Document display title (its first level-1 heading when present).
    pub document_title: String,
    /// Cleaned heading text of this piece.
    pub heading: String,
    /// Heading level (`1` through `6`; the preamble/fallback pieces use `1`).
    pub level: u8,
    /// Zero-based line index of the heading line (inclusive).
    pub line_start: usize,
    /// Zero-based line index where the piece ends (exclusive).
    pub line_end: usize,
    /// Verbatim Markdown from the heading through its nested subsections.
    pub text: String,
}

impl SidecarPiece {
    /// Character length of the piece's verbatim text (`chars().count()`,
    /// consistent with UTF-8/user-facing Markdown length).
    pub fn char_count(&self) -> usize {
        self.text.chars().count()
    }
}

/// Historical name for a selectable piece, kept for callers that speak of
/// bestpractices "sections".
pub type SidecarSection = SidecarPiece;

/// The parsed bestpractices sidecar library: documents and their selectable
/// pieces.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidecarLibrary {
    documents: Vec<SidecarDocument>,
    sections: Vec<SidecarPiece>,
    /// Precomputed document catalog shown to the role agent for document
    /// selection (harden-factory-run-quality D5): the library is immutable
    /// after construction, so the catalog is rendered once.
    document_catalog: String,
}

/// Renders the deterministic document catalog: document id, title, path,
/// and a bounded summary excerpt (see [`compact_summary`]).
fn render_document_catalog(documents: &[SidecarDocument]) -> String {
    let mut out = String::new();
    for document in documents {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&format!(
            "### [{}] {} ({})",
            document.id, document.title, document.path
        ));
        let summary = compact_summary(&document.summary, DOCUMENT_CATALOG_SUMMARY_MAX_CHARS);
        if !summary.is_empty() {
            out.push('\n');
            out.push_str(&summary);
        }
    }
    out.trim_end().to_string()
}

impl SidecarLibrary {
    /// Parses documents `(path, content)` into a document and piece library.
    /// Documents are processed in sorted path order so catalog output is
    /// deterministic.
    pub fn from_documents(documents: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut documents: Vec<(String, String)> = documents.into_iter().collect();
        documents.sort_by(|left, right| left.0.cmp(&right.0));

        let mut parsed_documents = Vec::new();
        let mut sections = Vec::new();
        let mut used_ids = HashSet::new();
        let mut used_document_ids = HashSet::new();
        for (document, content) in documents {
            parse_document(
                document,
                &content,
                &mut used_document_ids,
                &mut used_ids,
                &mut parsed_documents,
                &mut sections,
            );
        }
        let document_catalog = render_document_catalog(&parsed_documents);
        Self {
            documents: parsed_documents,
            sections,
            document_catalog,
        }
    }

    /// The indexed documents in deterministic (sorted path) order.
    pub fn documents(&self) -> &[SidecarDocument] {
        &self.documents
    }

    /// The selectable pieces in document order.
    pub fn sections(&self) -> &[SidecarSection] {
        &self.sections
    }

    /// Whether the library holds no selectable pieces.
    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }

    /// Renders the deterministic document catalog shown to a role agent for
    /// document selection: document id, title, path, and a bounded summary
    /// excerpt (see [`compact_summary`]).
    pub fn document_catalog(&self) -> String {
        self.document_catalog.clone()
    }

    /// Renders the deterministic piece catalog for the whole library:
    /// documents grouped by path, each piece shown with its id and heading
    /// indented by heading level.
    pub fn catalog(&self) -> String {
        let ids: Vec<String> = self
            .documents
            .iter()
            .map(|document| document.id.clone())
            .collect();
        self.catalog_for_documents(&ids)
    }

    /// Deterministic SHA-256 fingerprint of the library's format/schema tag
    /// and every document and piece in sorted order, with length-prefixed
    /// encoding so concatenation cannot collide. Any added, removed, or
    /// edited document or piece changes the fingerprint.
    pub fn fingerprint(&self) -> String {
        let mut hasher = Sha256::new();
        hash_bytes(&mut hasher, FINGERPRINT_SCHEMA_TAG.as_bytes());

        let mut documents: Vec<&SidecarDocument> = self.documents.iter().collect();
        documents.sort_by(|left, right| {
            left.id
                .cmp(&right.id)
                .then_with(|| left.path.cmp(&right.path))
        });
        hasher.update((documents.len() as u64).to_le_bytes());
        for document in documents {
            hash_bytes(&mut hasher, document.id.as_bytes());
            hash_bytes(&mut hasher, document.path.as_bytes());
            hash_bytes(&mut hasher, document.title.as_bytes());
            hash_bytes(&mut hasher, document.summary.as_bytes());
        }

        let mut pieces: Vec<&SidecarPiece> = self.sections.iter().collect();
        pieces.sort_by(|left, right| left.id.cmp(&right.id));
        hasher.update((pieces.len() as u64).to_le_bytes());
        for piece in pieces {
            hash_bytes(&mut hasher, piece.id.as_bytes());
            hash_bytes(&mut hasher, piece.document_id.as_bytes());
            hash_bytes(&mut hasher, piece.document.as_bytes());
            hasher.update(piece.level.to_le_bytes());
            hasher.update((piece.line_start as u64).to_le_bytes());
            hasher.update((piece.line_end as u64).to_le_bytes());
            hash_bytes(&mut hasher, piece.heading.as_bytes());
            hash_bytes(&mut hasher, piece.text.as_bytes());
        }

        format!("{:x}", hasher.finalize())
    }

    /// Renders the deterministic piece catalog limited to the given selected
    /// document ids or paths, in selection order. Unknown document ids are
    /// ignored. Documents show their title, path, and summary; pieces show
    /// their id and heading indented by heading level, without character
    /// lengths or totals.
    pub fn catalog_for_documents(&self, document_ids: &[String]) -> String {
        let selected = self.resolve_documents(document_ids);
        let mut out = String::new();
        for document in selected {
            let pieces: Vec<&SidecarPiece> = self
                .sections
                .iter()
                .filter(|piece| piece.document_id == document.id)
                .collect();
            if pieces.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("### {} ({})\n", document.title, document.path));
            let summary = compact_summary(&document.summary, DOCUMENT_CATALOG_SUMMARY_MAX_CHARS);
            if !summary.is_empty() {
                out.push_str(&format!("{}\n", summary));
            }
            for piece in pieces {
                let indent = "  ".repeat(piece.level.saturating_sub(1) as usize);
                out.push_str(&format!("{indent}- [{}] {}\n", piece.id, piece.heading));
            }
        }
        out.trim_end().to_string()
    }

    /// Resolves document ids (or paths/filenames) in selection order, ignoring
    /// unknown ids and duplicate repeats.
    pub fn resolve_documents(&self, ids: &[String]) -> Vec<&SidecarDocument> {
        let mut selected: Vec<&SidecarDocument> = Vec::new();
        for raw in ids {
            let candidate = raw.trim().trim_matches(|ch| matches!(ch, '`' | '"' | '\''));
            let Some(document) = self.documents.iter().find(|document| {
                document.id == candidate
                    || document.path == candidate
                    || Path::new(&document.path)
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy() == candidate)
            }) else {
                continue;
            };
            if selected.iter().any(|chosen| chosen.id == document.id) {
                continue;
            }
            selected.push(document);
        }
        selected
    }

    /// Resolves piece ids in selection order across the whole library,
    /// ignoring unknown ids and duplicate repeats. When both an ancestor piece
    /// and one of its descendants are selected, the ancestor subsumes the
    /// descendant so the same text is not loaded twice.
    pub fn resolve(&self, ids: &[String]) -> Vec<&SidecarSection> {
        self.resolve_within(None, ids)
    }

    /// Resolves piece ids scoped to the given selected documents: pieces from
    /// other documents are ignored, as are unknown ids and duplicate repeats.
    /// Ancestor selection subsumes descendants as in [`Self::resolve`].
    pub fn resolve_pieces(&self, document_ids: &[String], ids: &[String]) -> Vec<&SidecarPiece> {
        let allowed: HashSet<&str> = self
            .resolve_documents(document_ids)
            .into_iter()
            .map(|document| document.id.as_str())
            .collect();
        self.resolve_within(Some(&allowed), ids)
    }

    fn resolve_within(
        &self,
        allowed_documents: Option<&HashSet<&str>>,
        ids: &[String],
    ) -> Vec<&SidecarSection> {
        let mut selected: Vec<&SidecarSection> = Vec::new();
        for id in ids {
            let Some(section) = self.sections.iter().find(|section| {
                &section.id == id
                    && allowed_documents
                        .is_none_or(|allowed| allowed.contains(section.document_id.as_str()))
            }) else {
                continue;
            };
            if selected.iter().any(|chosen| chosen.id == section.id) {
                continue;
            }
            selected.push(section);
        }
        let keep: Vec<bool> = selected
            .iter()
            .map(|candidate| {
                !selected.iter().any(|other| {
                    other.id != candidate.id
                        && other.document == candidate.document
                        && other.line_start <= candidate.line_start
                        && other.line_end >= candidate.line_end
                })
            })
            .collect();
        selected
            .into_iter()
            .zip(keep)
            .filter_map(|(section, keep)| keep.then_some(section))
            .collect()
    }
}

/// A parsed Markdown heading outside a code fence.
struct Heading {
    line: usize,
    level: u8,
    text: String,
}

fn parse_document(
    document: String,
    content: &str,
    used_document_ids: &mut HashSet<String>,
    used_ids: &mut HashSet<String>,
    documents: &mut Vec<SidecarDocument>,
    out: &mut Vec<SidecarPiece>,
) {
    let lines: Vec<&str> = content.lines().collect();
    let base_key = Path::new(&document)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| document.clone());
    let doc_key = unique_id(base_key, used_document_ids);

    let headings = collect_headings(&lines);
    let title_heading = headings
        .iter()
        .find(|heading| heading.level == 1)
        .or_else(|| headings.first());
    let document_title = title_heading
        .map(|heading| heading.text.clone())
        .unwrap_or_else(|| doc_key.clone());
    let summary = document_summary(&lines, title_heading.map(|heading| heading.line));
    documents.push(SidecarDocument {
        id: doc_key.clone(),
        path: document.clone(),
        title: document_title.clone(),
        summary,
    });

    if headings.is_empty() {
        let heading = document_title.clone();
        let text = lines.join("\n");
        let id = unique_id(format!("{doc_key}#document"), used_ids);
        out.push(SidecarPiece {
            id,
            document_id: doc_key.clone(),
            document: document.clone(),
            document_title: document_title.clone(),
            heading,
            level: 1,
            line_start: 0,
            line_end: lines.len(),
            text,
        });
        return;
    }

    let first_heading_line = headings[0].line;
    if first_heading_line > 0 && lines[..first_heading_line].join("\n").trim() != "" {
        let text = lines[..first_heading_line].join("\n");
        push_section(
            out,
            used_ids,
            &doc_key,
            &document,
            &document_title,
            "Preamble".to_string(),
            1,
            0,
            first_heading_line,
            text,
        );
    }

    for (index, heading) in headings.iter().enumerate() {
        let end = headings[index + 1..]
            .iter()
            .find(|next| next.level <= heading.level)
            .map(|next| next.line)
            .unwrap_or(lines.len());
        let text = lines[heading.line..end].join("\n");
        push_section(
            out,
            used_ids,
            &doc_key,
            &document,
            &document_title,
            heading.text.clone(),
            heading.level,
            heading.line,
            end,
            text,
        );
    }
}

/// The first prose paragraph after the document's title heading, collapsed to
/// one line. Used in the document catalog so document selection needs only
/// document-level overview text.
fn document_summary(lines: &[&str], title_line: Option<usize>) -> String {
    let start = title_line.map(|line| line + 1).unwrap_or(0);
    let mut summary_lines = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for line in &lines[start..] {
        if let Some((marker, len)) = fence {
            if is_fence_close(line, marker, len) {
                fence = None;
            }
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !summary_lines.is_empty() {
                break;
            }
            continue;
        }
        if let Some(open_fence) = fence_open(line) {
            if !summary_lines.is_empty() {
                break;
            }
            fence = Some(open_fence);
            continue;
        }
        if parse_heading(line).is_some() {
            if !summary_lines.is_empty() {
                break;
            }
            continue;
        }
        summary_lines.push(trimmed);
    }
    summary_lines
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Bounds a document summary for catalog rendering: summaries within
/// `max_chars` are returned trimmed unchanged; longer summaries are cut to at
/// most `max_chars` characters at the last whitespace boundary inside the
/// reserved prefix and end with a single-character ellipsis. The result never
/// exceeds `max_chars` Unicode scalar values.
fn compact_summary(summary: &str, max_chars: usize) -> String {
    let summary = summary.trim();
    if summary.is_empty() || max_chars == 0 {
        return String::new();
    }
    if summary.chars().count() <= max_chars {
        return summary.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let prefix_chars = max_chars - 1;
    let end = summary
        .char_indices()
        .nth(prefix_chars)
        .map(|(index, _)| index)
        .unwrap_or(summary.len());
    let prefix = &summary[..end];
    let head = prefix
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map(|(index, _)| prefix[..index].trim_end())
        .filter(|candidate| !candidate.is_empty())
        .unwrap_or_else(|| prefix.trim_end());
    format!("{head}…")
}

fn collect_headings(lines: &[&str]) -> Vec<Heading> {
    let mut headings = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for (line_index, line) in lines.iter().enumerate() {
        if let Some((open_char, open_len)) = fence {
            if is_fence_close(line, open_char, open_len) {
                fence = None;
            }
            continue;
        }
        if let Some((marker, len)) = fence_open(line) {
            fence = Some((marker, len));
            continue;
        }
        if let Some((level, raw)) = parse_heading(line) {
            headings.push(Heading {
                line: line_index,
                level,
                text: clean_heading(raw),
            });
        }
    }
    headings
}

fn fence_open(line: &str) -> Option<(char, usize)> {
    let indent = leading_spaces(line);
    if indent > 3 || line.as_bytes().get(indent) == Some(&b'\t') {
        return None;
    }
    let rest = &line[indent..];
    let marker = rest.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let len = rest
        .bytes()
        .take_while(|byte| *byte == marker as u8)
        .count();
    if len < 3 {
        return None;
    }
    if marker == '`' && rest[len..].contains('`') {
        return None;
    }
    Some((marker, len))
}

fn is_fence_close(line: &str, marker: char, open_len: usize) -> bool {
    let indent = leading_spaces(line);
    if indent > 3 || line.as_bytes().get(indent) == Some(&b'\t') {
        return false;
    }
    let rest = &line[indent..];
    let len = rest
        .bytes()
        .take_while(|byte| *byte == marker as u8)
        .count();
    len >= open_len && rest[len..].chars().all(|ch| ch == ' ' || ch == '\t')
}

fn leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|byte| *byte == b' ').count()
}

fn parse_heading(line: &str) -> Option<(u8, &str)> {
    let indent = leading_spaces(line);
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    if rest.starts_with('\t') {
        return None;
    }
    let hashes = rest.bytes().take_while(|byte| *byte == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let raw_rest = &rest[hashes..];
    let mut chars = raw_rest.chars();
    match chars.next() {
        Some(' ' | '\t') => Some((hashes as u8, chars.as_str().trim())),
        _ => None,
    }
}

fn clean_heading(raw: &str) -> String {
    let cleaned = raw
        .replace("<mark>", "")
        .replace("</mark>", "")
        .replace("**", "")
        .replace("__", "");
    let trimmed = cleaned
        .trim()
        .trim_matches(|c| matches!(c, '*' | '_' | '`'));
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn heading_slug(heading: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for ch in heading.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(ch.to_ascii_lowercase());
        } else {
            pending_dash = true;
        }
    }
    if slug.is_empty() {
        "section".to_string()
    } else {
        slug
    }
}

fn unique_id(base: String, used_ids: &mut HashSet<String>) -> String {
    if used_ids.insert(base.clone()) {
        return base;
    }
    let mut suffix = 2u64;
    loop {
        let candidate = format!("{base}-{suffix}");
        if used_ids.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn push_section(
    out: &mut Vec<SidecarPiece>,
    used_ids: &mut HashSet<String>,
    document_id: &str,
    document: &str,
    document_title: &str,
    heading: String,
    level: u8,
    line_start: usize,
    line_end: usize,
    text: String,
) {
    let id = unique_id(
        format!("{document_id}#{}", heading_slug(&heading)),
        used_ids,
    );
    out.push(SidecarPiece {
        id,
        document_id: document_id.to_string(),
        document: document.to_string(),
        document_title: document_title.to_string(),
        heading,
        level,
        line_start,
        line_end,
        text,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(path: &str, content: &str) -> (String, String) {
        (path.to_string(), content.to_string())
    }

    #[test]
    fn parses_all_heading_levels_into_pieces_with_nested_text() {
        let content = "# 1. Scope\n\nIntro paragraph.\n\n# 2. Writing Code\n\nChapter intro.\n\n## 2.1 Clarity\n\nBe clear.\n\n### 2.1.1 Detail\n\nDeep detail.\n\n## 2.2 Tests\n\nTest things.\n";
        let library =
            SidecarLibrary::from_documents([document("src/vol-01-foundations.md", content)]);
        assert_eq!(library.sections().len(), 5);
        let ids: Vec<&str> = library
            .sections()
            .iter()
            .map(|section| section.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec![
                "vol-01-foundations#1-scope",
                "vol-01-foundations#2-writing-code",
                "vol-01-foundations#2-1-clarity",
                "vol-01-foundations#2-1-1-detail",
                "vol-01-foundations#2-2-tests",
            ]
        );
        let writing = &library.sections()[1];
        assert_eq!(writing.level, 1);
        assert_eq!(writing.document_id, "vol-01-foundations");
        assert_eq!(writing.document_title, "1. Scope");
        assert!(writing.text.contains("## 2.1 Clarity"));
        assert!(writing.text.contains("Deep detail."));
        assert!(writing.text.contains("## 2.2 Tests"));
        assert!(!writing.text.contains("# 1. Scope"));
        let clarity = &library.sections()[2];
        assert_eq!(clarity.level, 2);
        assert!(clarity.text.contains("### 2.1.1 Detail"));
        assert!(!clarity.text.contains("## 2.2 Tests"));
        assert_eq!(clarity.line_start, 8);
        assert_eq!(clarity.line_end, 16);
        let detail = &library.sections()[3];
        assert_eq!(detail.level, 3);
        assert!(detail.text.contains("Deep detail."));
        assert!(!detail.text.contains("Be clear."));
    }

    #[test]
    fn indexes_documents_with_title_summary_and_scoped_catalogs() {
        let library = SidecarLibrary::from_documents([
            document(
                "src/vol-02-deps.md",
                "# **2. Scope**\n\nDependency guidance summary.\n\nContinues here.\n\n## 2.1 Selection\n\nBody.\n",
            ),
            document(
                "src/vol-01-code.md",
                "# 1. Scope\n\nCode guidance summary.\n\n## 1.1 Clarity\n\nBe clear.\n\n### 1.1.1 Detail\n\nDeep.\n",
            ),
        ]);
        let documents = library.documents();
        assert_eq!(documents.len(), 2);
        assert_eq!(documents[0].id, "vol-01-code");
        assert_eq!(documents[0].path, "src/vol-01-code.md");
        assert_eq!(documents[0].title, "1. Scope");
        assert_eq!(documents[0].summary, "Code guidance summary.");
        assert_eq!(documents[1].summary, "Dependency guidance summary.");

        let document_catalog = library.document_catalog();
        assert!(document_catalog.contains("[vol-01-code] 1. Scope (src/vol-01-code.md)"));
        assert!(document_catalog.contains("[vol-02-deps] 2. Scope (src/vol-02-deps.md)"));
        assert!(document_catalog.contains("Code guidance summary."));
        assert!(
            !document_catalog.contains("vol-01-code#1-1-clarity"),
            "document catalog does not list piece ids: {document_catalog}"
        );

        let scoped = library.catalog_for_documents(&["vol-02-deps".to_string()]);
        assert!(scoped.contains("vol-02-deps#2-1-selection"), "{scoped}");
        assert!(
            !scoped.contains("vol-01-code#"),
            "unselected document pieces stay out of the scoped catalog: {scoped}"
        );

        let all = library.catalog();
        assert!(all.contains("vol-01-code#1-1-clarity"));
        assert!(all.contains("vol-01-code#1-1-1-detail"));
        assert!(all.contains("vol-02-deps#2-1-selection"));
    }

    #[test]
    fn summary_follows_the_selected_title_heading() {
        let library = SidecarLibrary::from_documents([document(
            "src/guide.md",
            "## Navigation\n\nNavigation prose.\n\n# Title\n\nActual overview.\n",
        )]);
        assert_eq!(library.documents()[0].title, "Title");
        assert_eq!(library.documents()[0].summary, "Actual overview.");
        for catalog in [
            library.document_catalog(),
            library.catalog_for_documents(&["guide".to_string()]),
        ] {
            assert!(catalog.contains("Actual overview."), "{catalog}");
            assert!(!catalog.contains("Navigation prose."), "{catalog}");
        }

        let fallback = SidecarLibrary::from_documents([document(
            "src/fallback.md",
            "## First heading\n\nFallback overview.\n",
        )]);
        assert_eq!(fallback.documents()[0].title, "First heading");
        assert_eq!(fallback.documents()[0].summary, "Fallback overview.");
    }

    #[test]
    fn summary_skips_complete_fenced_blocks() {
        let library = SidecarLibrary::from_documents([document(
            "src/guide.md",
            "# Title\n\n````md\nExample code.\n```\nStill code.\n````\n\n~~~rust\nlet example = 1;\n~~~\n\nReal overview\ncontinues here.\n\nLater paragraph.\n",
        )]);
        assert_eq!(
            library.documents()[0].summary,
            "Real overview continues here."
        );
        for catalog in [
            library.document_catalog(),
            library.catalog_for_documents(&["guide".to_string()]),
        ] {
            assert!(
                catalog.contains("Real overview continues here."),
                "{catalog}"
            );
            assert!(!catalog.contains("Example code."), "{catalog}");
            assert!(!catalog.contains("let example"), "{catalog}");
        }

        let unclosed = SidecarLibrary::from_documents([document(
            "src/unclosed.md",
            "# Title\n\n~~~\nNot prose.\n",
        )]);
        assert_eq!(unclosed.documents()[0].summary, "");
        let no_heading = SidecarLibrary::from_documents([document(
            "src/no-heading.md",
            "```\nNot prose.\n```\n\nOverview.\n",
        )]);
        assert_eq!(no_heading.documents()[0].summary, "Overview.");
    }

    #[test]
    fn ignores_headings_inside_fenced_code_blocks() {
        let content = "# 1. Scope\n\n```md\n# not a heading\n## also not\n```\n\n## 1.1 Real\n\nStill body.\n";
        let library = SidecarLibrary::from_documents([document("src/vol-03-security.md", content)]);
        let headings: Vec<&str> = library
            .sections()
            .iter()
            .map(|section| section.heading.as_str())
            .collect();
        assert_eq!(headings, vec!["1. Scope", "1.1 Real"]);
        assert!(library.sections()[0].text.contains("# not a heading"));
        assert_eq!(library.sections().len(), 2);
    }

    #[test]
    fn fence_close_requires_matching_length() {
        let content = "# 1. Scope\n\n````md\n# hidden\n```\n## still hidden\n````\n\n## 1.1 Real\n";
        let library = SidecarLibrary::from_documents([document("src/vol-04-fences.md", content)]);
        let headings: Vec<&str> = library
            .sections()
            .iter()
            .map(|section| section.heading.as_str())
            .collect();
        assert_eq!(headings, vec!["1. Scope", "1.1 Real"]);
    }

    #[test]
    fn fence_close_must_have_no_trailing_content() {
        let content =
            "# 1. Scope\n\n```md\n# hidden\n``` trailing\n## still hidden\n```\n\n## 1.1 Real\n";
        let library = SidecarLibrary::from_documents([document("src/vol-05-fences.md", content)]);
        let headings: Vec<&str> = library
            .sections()
            .iter()
            .map(|section| section.heading.as_str())
            .collect();
        assert_eq!(headings, vec!["1. Scope", "1.1 Real"]);
    }

    #[test]
    fn ignores_atx_headings_with_four_spaces_or_tab_indentation() {
        let content =
            "# 1. Scope\n\n    # Not a heading\n\t## Also not a heading\n\n   ## 1.1 Real\n";
        let library = SidecarLibrary::from_documents([document("src/vol-06-headings.md", content)]);
        let headings: Vec<&str> = library
            .sections()
            .iter()
            .map(|section| section.heading.as_str())
            .collect();
        assert_eq!(headings, vec!["1. Scope", "1.1 Real"]);
    }

    #[test]
    fn cleans_markdown_decoration_from_headings() {
        let content = "# **Foundations**\n\n## **<mark>1.1 Clarity</mark>**\n\nBody.\n";
        let library = SidecarLibrary::from_documents([document("src/vol-17-story.md", content)]);
        assert_eq!(library.sections()[0].heading, "Foundations");
        assert_eq!(library.sections()[1].heading, "1.1 Clarity");
        assert_eq!(library.sections()[1].id, "vol-17-story#1-1-clarity");
    }

    #[test]
    fn document_catalog_is_deterministic_and_lists_ids_titles_and_summaries() {
        let library = SidecarLibrary::from_documents([
            document(
                "src/vol-02-deps.md",
                "# 1. Scope\n\nDependency summary.\n\n## 1.1 Selection\n\nBody.\n",
            ),
            document(
                "src/vol-01-code.md",
                "# 1. Scope\n\nCode summary.\n\n## 1.1 Clarity\n\nBody.\n",
            ),
        ]);
        let catalog = library.document_catalog();
        let code_position = catalog.find("vol-01-code").expect("code doc");
        let deps_position = catalog.find("vol-02-deps").expect("deps doc");
        assert!(code_position < deps_position, "documents sort by path");
        assert_eq!(catalog, library.document_catalog());
        assert_eq!(
            catalog,
            "### [vol-01-code] 1. Scope (src/vol-01-code.md)\nCode summary.\n\n### [vol-02-deps] 1. Scope (src/vol-02-deps.md)\nDependency summary."
        );
    }

    #[test]
    fn compact_summary_bounds_long_summaries_at_word_boundaries() {
        assert_eq!(compact_summary("short summary", 160), "short summary");
        assert_eq!(
            compact_summary("exactly twenty chars", 20),
            "exactly twenty chars"
        );
        assert_eq!(
            compact_summary("one two three four five six", 20),
            "one two three four…"
        );
        let compact = compact_summary("word ".repeat(100).trim(), 160);
        assert!(compact.ends_with('…'), "{compact}");
        assert!(compact.chars().count() <= 160, "{compact}");
        assert!(
            !compact.contains("wor…"),
            "cuts only at a word boundary: {compact}"
        );
    }

    #[test]
    fn compact_summary_counts_unicode_scalars_and_handles_tiny_caps() {
        let summary = "Café naïve résumé ".repeat(20);
        let compact = compact_summary(&summary, 30);
        assert!(compact.ends_with('…'), "{compact}");
        assert!(compact.chars().count() <= 30, "{compact}");
        assert!(compact.starts_with("Café "), "{compact}");
        assert_eq!(compact_summary("anything", 0), "");
        assert_eq!(compact_summary("anything", 1), "…");
        assert_eq!(compact_summary("", 10), "");
    }

    #[test]
    fn catalogs_render_compact_summary_excerpts_without_mutating_full_summary() {
        let summary = "One two three four five six seven eight nine ten eleven twelve \
            thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty \
            twenty-one twenty-two twenty-three twenty-four twenty-five";
        let content = format!("# 1. Scope\n\n{summary}\n");
        let library = SidecarLibrary::from_documents([document("src/long.md", &content)]);
        assert_eq!(
            library.documents()[0].summary,
            summary.split_whitespace().collect::<Vec<_>>().join(" ")
        );
        assert!(
            library.documents()[0].summary.chars().count() > DOCUMENT_CATALOG_SUMMARY_MAX_CHARS
        );
        let catalog = library.document_catalog();
        let rendered_summary = catalog.lines().nth(1).expect("summary line");
        assert!(rendered_summary.ends_with('…'), "{catalog}");
        assert!(!rendered_summary.contains("twenty-four"), "{catalog}");
        assert!(
            rendered_summary.chars().count() <= DOCUMENT_CATALOG_SUMMARY_MAX_CHARS,
            "{rendered_summary}"
        );
        let piece_catalog = library.catalog_for_documents(&["long".to_string()]);
        let rendered_header_summary = piece_catalog.lines().nth(1).expect("header summary");
        assert_eq!(rendered_header_summary, rendered_summary);
    }

    #[test]
    fn piece_catalog_for_selected_documents_keeps_nested_indentation() {
        let library = SidecarLibrary::from_documents([
            document(
                "src/vol-02-deps.md",
                "# 1. Scope\n\n## 1.1 Selection\n\nBody.\n",
            ),
            document(
                "src/vol-01-code.md",
                "# 1. Scope\n\n## 1.1 Clarity\n\n### 1.1.1 Detail\n\nBody.\n",
            ),
        ]);
        let catalog = library.catalog_for_documents(&[
            "vol-01-code".to_string(),
            "missing-doc".to_string(),
            "vol-01-code".to_string(),
        ]);
        assert!(catalog.starts_with("### 1. Scope (src/vol-01-code.md)"));
        let pieces: Vec<&SidecarPiece> = library
            .sections()
            .iter()
            .filter(|piece| piece.document_id == "vol-01-code")
            .collect();
        for piece in &pieces {
            let expected = format!("- [{}] {}", piece.id, piece.heading);
            assert!(catalog.contains(&expected), "{catalog}");
        }
        assert!(catalog.contains("  - [vol-01-code#1-1-clarity] 1.1 Clarity"));
        assert!(catalog.contains("    - [vol-01-code#1-1-1-detail] 1.1.1 Detail"));
        assert_eq!(
            catalog,
            "### 1. Scope (src/vol-01-code.md)\nBody.\n- [vol-01-code#1-scope] 1. Scope\n  - [vol-01-code#1-1-clarity] 1.1 Clarity\n    - [vol-01-code#1-1-1-detail] 1.1.1 Detail"
        );
        assert!(!catalog.contains("Total:"), "{catalog}");
        assert!(!catalog.contains("c)"), "{catalog}");
        assert!(!catalog.contains("vol-02-deps"));
        assert!(!catalog.contains("Dependency"));
    }

    #[test]
    fn piece_char_count_counts_unicode_scalars() {
        let library =
            SidecarLibrary::from_documents([document("src/unicode.md", "# Café\n\nnaïve 😀\n")]);
        let piece = &library.sections()[0];
        assert_eq!(piece.text, "# Café\n\nnaïve 😀");
        assert_eq!(piece.char_count(), 15);
        assert_eq!(piece.char_count(), piece.text.chars().count());
    }

    #[test]
    fn piece_catalog_omits_lengths_and_totals_and_is_empty_without_documents() {
        let library = SidecarLibrary::from_documents([document("src/notes.md", "Hello\n")]);
        let catalog = library.catalog_for_documents(&["notes".to_string()]);
        assert_eq!(
            catalog,
            "### notes (src/notes.md)\nHello\n- [notes#document] notes"
        );
        assert!(!catalog.contains("5c"), "{catalog}");
        assert!(!catalog.contains("Total:"), "{catalog}");
        assert_eq!(library.catalog(), catalog);

        assert_eq!(library.catalog_for_documents(&["missing".to_string()]), "");
        assert_eq!(SidecarLibrary::default().catalog(), "");
    }

    #[test]
    fn fingerprint_is_stable_for_equal_libraries_and_differs_across_construction_order() {
        let docs_a = [
            document(
                "src/vol-02-deps.md",
                "# 2. Scope\n\nDependency summary.\n\n## 2.1 Selection\n\nPick.\n",
            ),
            document(
                "src/vol-01-code.md",
                "# 1. Scope\n\nCode summary.\n\n## 1.1 Clarity\n\nBe clear.\n",
            ),
        ];
        let docs_b = [docs_a[1].clone(), docs_a[0].clone()];
        let library_a = SidecarLibrary::from_documents(docs_a.clone());
        let library_b = SidecarLibrary::from_documents(docs_b);
        let library_same = SidecarLibrary::from_documents(docs_a);
        assert_eq!(library_a.fingerprint(), library_b.fingerprint());
        assert_eq!(library_a.fingerprint(), library_same.fingerprint());
        assert_eq!(library_a.fingerprint().len(), 64);
        assert!(
            library_a
                .fingerprint()
                .chars()
                .all(|ch| ch.is_ascii_hexdigit())
        );
    }

    #[test]
    fn fingerprint_changes_when_document_or_piece_content_changes_or_is_added() {
        let base_docs = vec![document(
            "src/vol-01-code.md",
            "# 1. Scope\n\nCode summary.\n\n## 1.1 Clarity\n\nBe clear.\n",
        )];
        let base = SidecarLibrary::from_documents(base_docs.clone());

        let edited_piece = SidecarLibrary::from_documents([document(
            "src/vol-01-code.md",
            "# 1. Scope\n\nCode summary.\n\n## 1.1 Clarity\n\nBe clear and concise.\n",
        )]);
        assert_ne!(base.fingerprint(), edited_piece.fingerprint());

        let edited_document = SidecarLibrary::from_documents([document(
            "src/vol-02-code.md",
            "# 1. Scope\n\nCode summary.\n\n## 1.1 Clarity\n\nBe clear.\n",
        )]);
        assert_ne!(base.fingerprint(), edited_document.fingerprint());

        let edited_summary = SidecarLibrary::from_documents([document(
            "src/vol-01-code.md",
            "# 1. Scope\n\nDifferent summary.\n\n## 1.1 Clarity\n\nBe clear.\n",
        )]);
        assert_ne!(base.fingerprint(), edited_summary.fingerprint());

        let added = SidecarLibrary::from_documents([
            base_docs.into_iter().next().expect("base document"),
            document("src/vol-02-deps.md", "# 2. Scope\n\nDependency guidance.\n"),
        ]);
        assert_ne!(base.fingerprint(), added.fingerprint());

        let empty = SidecarLibrary::default().fingerprint();
        assert_ne!(empty, base.fingerprint());
        assert_eq!(empty, SidecarLibrary::default().fingerprint());
    }

    #[test]
    fn resolve_documents_preserves_order_and_accepts_paths_or_filenames() {
        let library = SidecarLibrary::from_documents([
            document("src/vol-01-code.md", "# 1. Scope\n\nBody.\n"),
            document("src/vol-02-deps.md", "# 1. Scope\n\nBody.\n"),
        ]);
        let resolved = library.resolve_documents(&[
            "missing".to_string(),
            "vol-02-deps".to_string(),
            "src/vol-01-code.md".to_string(),
            "vol-02-deps.md".to_string(),
            "vol-02-deps".to_string(),
        ]);
        let ids: Vec<&str> = resolved.iter().map(|doc| doc.id.as_str()).collect();
        assert_eq!(ids, vec!["vol-02-deps", "vol-01-code"]);
    }

    #[test]
    fn resolve_pieces_is_scoped_to_selected_documents_and_subsumes_descendants() {
        let library = SidecarLibrary::from_documents([
            document(
                "src/vol-01-code.md",
                "# 1. Scope\n\nChapter.\n\n## 1.1 Child\n\nChild body.\n\n# 2. Other\n\nOther body.\n",
            ),
            document("src/vol-02-deps.md", "# 1. Scope\n\nDependency body.\n"),
        ]);
        let resolved = library.resolve_pieces(
            &["vol-01-code".to_string()],
            &[
                "vol-02-deps#1-scope".to_string(),
                "missing#nope".to_string(),
                "vol-01-code#1-1-child".to_string(),
                "vol-01-code#1-scope".to_string(),
                "vol-01-code#2-other".to_string(),
            ],
        );
        let ids: Vec<&str> = resolved.iter().map(|piece| piece.id.as_str()).collect();
        assert_eq!(ids, vec!["vol-01-code#1-scope", "vol-01-code#2-other"]);

        let all = library.resolve(&[
            "vol-01-code#2-other".to_string(),
            "missing#nope".to_string(),
            "vol-01-code#1-1-child".to_string(),
            "vol-01-code#1-scope".to_string(),
            "vol-01-code#2-other".to_string(),
        ]);
        let ids: Vec<&str> = all.iter().map(|section| section.id.as_str()).collect();
        assert_eq!(ids, vec!["vol-01-code#2-other", "vol-01-code#1-scope"]);
    }

    #[test]
    fn duplicate_slug_ids_get_numeric_suffixes() {
        let content = "# Overview\n\nOne.\n\n# Overview\n\nTwo.\n";
        let library = SidecarLibrary::from_documents([document("src/vol-09-delivery.md", content)]);
        let ids: Vec<&str> = library
            .sections()
            .iter()
            .map(|section| section.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec!["vol-09-delivery#overview", "vol-09-delivery#overview-2"]
        );
    }

    #[test]
    fn fallback_piece_covers_a_document_without_headings() {
        let library = SidecarLibrary::from_documents([document(
            "src/loose-notes.md",
            "Just prose without a heading.\n",
        )]);
        assert_eq!(library.sections().len(), 1);
        let section = &library.sections()[0];
        assert_eq!(section.id, "loose-notes#document");
        assert_eq!(section.document_id, "loose-notes");
        assert_eq!(section.text, "Just prose without a heading.");
        assert_eq!(
            library.documents()[0].summary,
            "Just prose without a heading."
        );
    }

    #[test]
    fn preamble_before_the_first_heading_is_preserved() {
        let content = "Preamble line.\n\n# 1. Scope\n\nBody.\n";
        let library = SidecarLibrary::from_documents([document("src/vol-00-charter.md", content)]);
        let headings: Vec<&str> = library
            .sections()
            .iter()
            .map(|section| section.heading.as_str())
            .collect();
        assert_eq!(headings, vec!["Preamble", "1. Scope"]);
        assert_eq!(library.sections()[0].id, "vol-00-charter#preamble");
        assert!(library.sections()[0].text.contains("Preamble line."));
    }
}
