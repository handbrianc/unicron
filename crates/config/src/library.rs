//! Parsing bestpractices sidecar Markdown documents into selectable sections.
//!
//! The sidecar's `src/*.md` documents are indexed into level-1/level-2
//! sections with stable ids and their verbatim hierarchical text. Role steps
//! use the catalog to let the agent choose the sections necessary for the
//! ticket being worked; `resolve` turns the chosen ids back into section text.

use std::collections::HashSet;
use std::path::Path;

/// One selectable section of a bestpractices document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarSection {
    /// Stable identifier within the sidecar (`<doc-key>#<heading-slug>`).
    pub id: String,
    /// Sidecar-relative document path, e.g. `src/vol-01-software-engineering-foundations.md`.
    pub document: String,
    /// Document display title (its first level-1 heading when present).
    pub document_title: String,
    /// Cleaned heading text of this section.
    pub heading: String,
    /// Heading level (`1` or `2`; the preamble/fallback sections use `1`).
    pub level: u8,
    /// Zero-based line index of the heading line (inclusive).
    pub line_start: usize,
    /// Zero-based line index where the section ends (exclusive).
    pub line_end: usize,
    /// Verbatim Markdown from the heading through its nested subsections.
    pub text: String,
}

/// The parsed bestpractices sidecar library: a catalog of selectable sections.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidecarLibrary {
    sections: Vec<SidecarSection>,
}

impl SidecarLibrary {
    /// Parses documents `(path, content)` into a section library. Documents
    /// are processed in sorted path order so catalog output is deterministic.
    pub fn from_documents(documents: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut documents: Vec<(String, String)> = documents.into_iter().collect();
        documents.sort_by(|left, right| left.0.cmp(&right.0));

        let mut sections = Vec::new();
        let mut used_ids = HashSet::new();
        for (document, content) in documents {
            parse_document(document, &content, &mut used_ids, &mut sections);
        }
        Self { sections }
    }

    /// The selectable sections in document order.
    pub fn sections(&self) -> &[SidecarSection] {
        &self.sections
    }

    /// Whether the library holds no selectable sections.
    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }

    /// Renders the deterministic catalog shown to a role agent: documents
    /// grouped by path, each section shown with its id and heading indented
    /// by heading level.
    pub fn catalog(&self) -> String {
        let mut out = String::new();
        let mut current_document: Option<&str> = None;
        for section in &self.sections {
            if current_document != Some(section.document.as_str()) {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&format!(
                    "### {} ({})\n",
                    section.document_title, section.document
                ));
                current_document = Some(section.document.as_str());
            }
            let indent = if section.level <= 1 { "- " } else { "  - " };
            out.push_str(&format!("{indent}[{}] {}\n", section.id, section.heading));
        }
        out.trim_end().to_string()
    }

    /// Resolves section ids in selection order, ignoring unknown ids and
    /// duplicate repeats. When both an ancestor section and one of its
    /// descendants are selected, the ancestor subsumes the descendant so the
    /// same text is not loaded twice.
    pub fn resolve(&self, ids: &[String]) -> Vec<&SidecarSection> {
        let mut selected: Vec<&SidecarSection> = Vec::new();
        for id in ids {
            let Some(section) = self.sections.iter().find(|section| &section.id == id) else {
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
    used_ids: &mut HashSet<String>,
    out: &mut Vec<SidecarSection>,
) {
    let lines: Vec<&str> = content.lines().collect();
    let doc_key = Path::new(&document)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| document.clone());

    let headings = collect_headings(&lines);
    let document_title = headings
        .iter()
        .find(|heading| heading.level == 1)
        .or_else(|| headings.first())
        .map(|heading| heading.text.clone())
        .unwrap_or_else(|| doc_key.clone());
    let selectable: Vec<&Heading> = headings.iter().filter(|h| h.level <= 2).collect();

    if selectable.is_empty() {
        let heading = document_title.clone();
        let text = lines.join("\n");
        let id = unique_id(format!("{doc_key}#document"), used_ids);
        out.push(SidecarSection {
            id,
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

    let first_heading_line = selectable[0].line;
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

    for (index, heading) in selectable.iter().enumerate() {
        let end = selectable[index + 1..]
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
    out: &mut Vec<SidecarSection>,
    used_ids: &mut HashSet<String>,
    doc_key: &str,
    document: &str,
    document_title: &str,
    heading: String,
    level: u8,
    line_start: usize,
    line_end: usize,
    text: String,
) {
    let id = unique_id(format!("{doc_key}#{}", heading_slug(&heading)), used_ids);
    out.push(SidecarSection {
        id,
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
    fn parses_level_one_and_two_sections_with_nested_text() {
        let content = "# 1. Scope\n\nIntro paragraph.\n\n# 2. Writing Code\n\nChapter intro.\n\n## 2.1 Clarity\n\nBe clear.\n\n### 2.1.1 Detail\n\nDeep detail.\n\n## 2.2 Tests\n\nTest things.\n";
        let library =
            SidecarLibrary::from_documents([document("src/vol-01-foundations.md", content)]);
        assert_eq!(library.sections().len(), 4);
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
                "vol-01-foundations#2-2-tests",
            ]
        );
        let writing = &library.sections()[1];
        assert_eq!(writing.level, 1);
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
    fn catalog_is_deterministic_and_lists_ids_and_headings() {
        let library = SidecarLibrary::from_documents([
            document(
                "src/vol-02-deps.md",
                "# 1. Scope\n\n## 1.1 Selection\n\nBody.\n",
            ),
            document("src/vol-01-code.md", "# 1. Scope\n\nBody.\n"),
        ]);
        let catalog = library.catalog();
        let code_position = catalog.find("vol-01-code#1-scope").expect("code section");
        let deps_position = catalog.find("vol-02-deps#1-scope").expect("deps section");
        assert!(code_position < deps_position, "documents sort by path");
        assert!(catalog.contains("  - [vol-02-deps#1-1-selection] 1.1 Selection"));
        assert_eq!(catalog, library.catalog());
        assert_eq!(
            catalog,
            "### 1. Scope (src/vol-01-code.md)\n- [vol-01-code#1-scope] 1. Scope\n\n### 1. Scope (src/vol-02-deps.md)\n- [vol-02-deps#1-scope] 1. Scope\n  - [vol-02-deps#1-1-selection] 1.1 Selection"
        );
    }

    #[test]
    fn resolve_preserves_order_ignores_unknown_and_subsumes_descendants() {
        let content =
            "# 1. Scope\n\nChapter.\n\n## 1.1 Child\n\nChild body.\n\n# 2. Other\n\nOther body.\n";
        let library = SidecarLibrary::from_documents([document("src/vol-01-code.md", content)]);
        let resolved = library.resolve(&[
            "vol-01-code#2-other".to_string(),
            "missing#nope".to_string(),
            "vol-01-code#1-1-child".to_string(),
            "vol-01-code#1-scope".to_string(),
            "vol-01-code#2-other".to_string(),
        ]);
        let ids: Vec<&str> = resolved.iter().map(|section| section.id.as_str()).collect();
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
    fn fallback_section_covers_a_document_without_headings() {
        let library = SidecarLibrary::from_documents([document(
            "src/loose-notes.md",
            "Just prose without a heading.\n",
        )]);
        assert_eq!(library.sections().len(), 1);
        let section = &library.sections()[0];
        assert_eq!(section.id, "loose-notes#document");
        assert_eq!(section.text, "Just prose without a heading.");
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
