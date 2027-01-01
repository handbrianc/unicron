//! Canonical project execution-environment preflight artifact
//! (`openspec/changes/<id>/environment-preflight.json`): read-only probe
//! results shared across roles and consumed by the Definition of Ready gate.

use serde::{Deserialize, Deserializer, Serialize};

fn deserialize_text<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(text) => text,
        other => serde_json::to_string(&other).unwrap_or_else(|_| other.to_string()),
    })
}

fn deserialize_optional_text<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| match value {
        serde_json::Value::Null => None,
        serde_json::Value::String(text) => Some(text),
        other => Some(serde_json::to_string(&other).unwrap_or_else(|_| other.to_string())),
    }))
}

fn deserialize_schema<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    deserialize_text(deserializer)
}

/// One probed executable entry recorded by the preflight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProbedExecutable {
    #[serde(default, alias = "tool", alias = "executable")]
    pub name: String,
    #[serde(default)]
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(
        default,
        alias = "version_or_output",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_text"
    )]
    pub version: Option<String>,
    #[serde(default, alias = "command")]
    pub probe_command: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(
        default,
        alias = "output",
        deserialize_with = "deserialize_optional_text"
    )]
    pub probe_output: Option<String>,
}

impl ProbedExecutable {
    pub fn is_complete(&self) -> bool {
        !self.name.trim().is_empty() && !self.probe_command.trim().is_empty()
    }
}

/// The canonical environment preflight artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EnvironmentPreflight {
    #[serde(alias = "schema_version", deserialize_with = "deserialize_schema")]
    pub schema: String,
    #[serde(
        alias = "environment_summary",
        alias = "summary",
        deserialize_with = "deserialize_text"
    )]
    pub environment: String,
    #[serde(
        default,
        alias = "probed_executables",
        alias = "executables",
        deserialize_with = "deserialize_tools"
    )]
    pub tools: Vec<ProbedExecutable>,
    #[serde(
        default,
        alias = "missing_executables",
        alias = "missing_required_executables"
    )]
    pub missing_required: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ToolsValue {
    List(Vec<ProbedExecutable>),
    Map(std::collections::BTreeMap<String, serde_json::Value>),
}

fn deserialize_tools<'de, D>(deserializer: D) -> Result<Vec<ProbedExecutable>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<ToolsValue>::deserialize(deserializer)?;
    Ok(match value {
        None => Vec::new(),
        Some(ToolsValue::List(tools)) => tools,
        Some(ToolsValue::Map(map)) => map
            .into_iter()
            .map(|(name, value)| {
                let mut tool: ProbedExecutable =
                    serde_json::from_value(value).map_err(|error| {
                        <D::Error as serde::de::Error>::custom(format!(
                            "invalid preflight tool entry `{name}`: {error}"
                        ))
                    })?;
                if tool.name.trim().is_empty() {
                    tool.name = name;
                }
                Ok(tool)
            })
            .collect::<Result<Vec<ProbedExecutable>, D::Error>>()?,
    })
}

/// Project-level shared preflight cache path (`<root>/.unicron/environment-preflight.json`).
pub fn project_preflight_path(project_root: &std::path::Path) -> std::path::PathBuf {
    project_root
        .join(".unicron")
        .join("environment-preflight.json")
}

/// Reads and validates the shared project-level preflight cache. Missing,
/// malformed, invalid, or symlinked artifacts return `None` so callers fall
/// back to on-demand probing, matching the writer's confinement checks for
/// `.unicron` and `environment-preflight.json`.
pub fn read_project_preflight(project_root: &std::path::Path) -> Option<EnvironmentPreflight> {
    let dir = project_root.join(".unicron");
    let dir_metadata = std::fs::symlink_metadata(&dir).ok()?;
    if dir_metadata.file_type().is_symlink() || !dir_metadata.is_dir() {
        return None;
    }
    let path = project_preflight_path(project_root);
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(path).ok()?;
    EnvironmentPreflight::parse(&raw).ok()
}

/// Best-effort atomic write of the shared project-level preflight cache.
/// Uses a unique same-directory temporary file and rename; refuses a
/// symlink/escape path under `.unicron`. Returns the path on success.
pub fn write_project_preflight(
    project_root: &std::path::Path,
    preflight: &EnvironmentPreflight,
) -> Result<std::path::PathBuf, String> {
    preflight.validate()?;
    let dir = project_root.join(".unicron");
    match std::fs::symlink_metadata(&dir) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(format!(
                    "project preflight cache parent `{}` is not a regular directory",
                    dir.display()
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "inspecting project preflight cache parent `{}`: {error}",
                dir.display()
            ));
        }
    }
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("creating `{}`: {error}", dir.display()))?;
    let path = project_preflight_path(project_root);
    if let Ok(metadata) = std::fs::symlink_metadata(&path)
        && (metadata.file_type().is_symlink() || !metadata.is_file())
    {
        return Err(format!(
            "project preflight cache `{}` is not a regular file",
            path.display()
        ));
    }
    let body = serde_json::to_string_pretty(preflight)
        .map_err(|error| format!("serializing project preflight cache: {error}"))?;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let (temp_path, mut file) = loop {
        let counter = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temp_path = dir.join(format!(".tmp-preflight-{}-{counter}", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => break (temp_path, file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!(
                    "creating temporary project preflight cache `{}`: {error}",
                    temp_path.display()
                ));
            }
        }
    };
    let write_result = std::io::Write::write_all(&mut file, body.as_bytes())
        .and_then(|_| file.sync_all())
        .and_then(|_| std::fs::rename(&temp_path, &path));
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temp_path);
        return Err(format!(
            "writing project preflight cache `{}`: {error}",
            path.display()
        ));
    }
    Ok(path)
}

impl EnvironmentPreflight {
    /// Parses, validating the structural requirements: non-empty schema,
    /// environment summary, at least one probed tool, and every entry names
    /// an executable, availability state, path or probe output when present,
    /// probe command, and exit code when recorded.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let preflight: Self = serde_json::from_str(raw)
            .map_err(|error| format!("environment preflight JSON is malformed: {error}"))?;
        preflight.validate()?;
        Ok(preflight)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema.trim().is_empty() {
            return Err("environment preflight schema must not be empty".to_string());
        }
        if self.environment.trim().is_empty() {
            return Err("environment preflight environment summary must not be empty".to_string());
        }
        if self.tools.is_empty() {
            return Err("environment preflight records no probed executables".to_string());
        }
        for tool in &self.tools {
            if tool.name.trim().is_empty() {
                return Err("environment preflight has a tool entry with an empty name".to_string());
            }
            if tool.probe_command.trim().is_empty() {
                return Err(format!(
                    "environment preflight tool `{}` has no probe command",
                    tool.name
                ));
            }
            if tool.exit_code.is_none() {
                return Err(format!(
                    "environment preflight tool `{}` has no probe exit code",
                    tool.name
                ));
            }
            if tool.available
                && tool
                    .path
                    .as_deref()
                    .is_none_or(|path| path.trim().is_empty())
            {
                return Err(format!(
                    "environment preflight available tool `{}` has no resolved path",
                    tool.name
                ));
            }
            if tool.available
                && tool.version.as_deref().is_none_or(|v| v.trim().is_empty())
                && tool
                    .probe_output
                    .as_deref()
                    .is_none_or(|v| v.trim().is_empty())
            {
                return Err(format!(
                    "environment preflight available tool `{}` records no version or probe output",
                    tool.name
                ));
            }
        }
        Ok(())
    }

    pub fn tool(&self, name: &str) -> Option<&ProbedExecutable> {
        self.tools.iter().find(|tool| tool.name == name)
    }

    pub fn is_missing(&self, name: &str) -> bool {
        self.missing_required.iter().any(|missing| missing == name)
            || self
                .tool(name)
                .is_some_and(|tool| !tool.available || tool.exit_code != Some(0))
    }

    pub fn is_available(&self, name: &str) -> bool {
        self.tool(name)
            .is_some_and(|tool| tool.available && tool.exit_code == Some(0))
            && !self.missing_required.iter().any(|missing| missing == name)
    }

    /// Every executable identified unavailable by this preflight, in stable
    /// order: unavailable probed entries first, then any missing required names
    /// not already listed. Names that are not valid executable basenames
    /// (language or capability labels) are skipped because they cannot be host
    /// installation targets.
    pub fn missing_executable_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut push = |name: &str| {
            if crate::host_tool::is_valid_host_tool_name(name) && seen.insert(name.to_string()) {
                names.push(name.to_string());
            }
        };
        for tool in &self.tools {
            if !tool.available || tool.exit_code != Some(0) {
                push(&tool.name);
            }
        }
        for name in &self.missing_required {
            push(name);
        }
        names
    }

    /// A bounded prompt summary naming the probed environment and tools.
    ///
    /// Each field is bounded and the whole summary stays within
    /// [`PROMPT_SUMMARY_MAX_CHARS`] characters, with an explicit truncation
    /// marker when anything is omitted or cut. The missing-required list is
    /// emitted before tool lines so it survives tool-line capping.
    pub fn prompt_summary(&self) -> String {
        let marker_chars = PROMPT_SUMMARY_TRUNCATION_MARKER.chars().count();
        let body_budget = PROMPT_SUMMARY_MAX_CHARS.saturating_sub(marker_chars + 1);
        let mut truncated = false;
        let (schema, schema_truncated) = bound_summary_field(&self.schema, 80);
        truncated |= schema_truncated;
        let (environment, environment_truncated) = bound_summary_field(&self.environment, 600);
        truncated |= environment_truncated;
        let mut lines = vec![
            format!("environment preflight schema {schema}"),
            format!("environment: {environment}"),
        ];
        if !self.missing_required.is_empty() {
            let joined = self.missing_required.join(", ");
            let (missing, missing_truncated) = bound_summary_field(&joined, 400);
            truncated |= missing_truncated;
            lines.push(format!("missing required executables: {missing}"));
        }
        let mut used_chars = lines.iter().map(|line| line.chars().count()).sum::<usize>()
            + lines.len().saturating_sub(1);
        let mut included_tools = 0usize;
        for tool in &self.tools {
            if included_tools >= PROMPT_SUMMARY_MAX_TOOLS {
                truncated = true;
                break;
            }
            let (name, name_truncated) = bound_summary_field(&tool.name, 80);
            truncated |= name_truncated;
            let (path, path_truncated) =
                bound_summary_field(tool.path.as_deref().unwrap_or("-"), 200);
            truncated |= path_truncated;
            let raw_version = tool
                .version
                .as_deref()
                .or(tool.probe_output.as_deref())
                .unwrap_or("-");
            let (version, version_truncated) = bound_summary_field(raw_version, 120);
            truncated |= version_truncated;
            let (probe, probe_truncated) = bound_summary_field(&tool.probe_command, 200);
            truncated |= probe_truncated;
            let state = if tool.available && tool.exit_code == Some(0) {
                "available"
            } else {
                "unavailable"
            };
            let line = format!(
                "- {name}: {state} path={path} version={version} exit={:?} probe=`{probe}`",
                tool.exit_code
            );
            let line_chars = line.chars().count();
            if used_chars + 1 + line_chars > body_budget {
                truncated = true;
                break;
            }
            used_chars += 1 + line_chars;
            lines.push(line);
            included_tools += 1;
        }
        let mut summary = lines.join("\n");
        if truncated {
            summary.push('\n');
            summary.push_str(PROMPT_SUMMARY_TRUNCATION_MARKER);
        }
        debug_assert!(summary.chars().count() <= PROMPT_SUMMARY_MAX_CHARS);
        summary
    }
}

const PROMPT_SUMMARY_MAX_CHARS: usize = 4000;
const PROMPT_SUMMARY_TRUNCATION_MARKER: &str = "… (summary truncated)";
const PROMPT_SUMMARY_MAX_TOOLS: usize = 32;

/// Truncates to at most `max_chars` Unicode scalar values, appending an
/// ellipsis when any content was dropped.
fn bound_summary_field(value: &str, max_chars: usize) -> (String, bool) {
    let trimmed = value.trim();
    if trimmed.chars().count() <= max_chars {
        return (trimmed.to_string(), false);
    }
    if max_chars == 0 {
        return (String::new(), true);
    }
    let mut bounded: String = trimmed.chars().take(max_chars - 1).collect();
    bounded.push('…');
    (bounded, true)
}

/// Extracts the executable basename from a planned suite command.
///
/// Supports leading `VAR=value` assignments and common wrappers (`env
/// VAR=value ...`, `unicron host-exec <tool> ...`, and shell `sh -c`/`bash
/// -lc` invocations) by resolving the actual command executable. Compound
/// shell syntax (`&&`, `||`, `;`, `|`, background `&`, subshells, command
/// substitution, or multiple lines) is rejected (`None`) rather than silently
/// checking only its first executable; the Definition of Ready gate therefore
/// refuses such plans as malformed/unsupported instead of accepting a command
/// whose later toolchain was never verified.
pub fn command_executable(command: &str) -> Option<&str> {
    parse_command_executable(command.trim(), 0)
}

fn parse_command_executable(command: &str, depth: u8) -> Option<&str> {
    if depth > 8 {
        return None;
    }
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    let words = parse_shell_words(command)?;
    resolve_command_executable(&words, depth)
}

fn resolve_command_executable<'a>(words: &[&'a str], depth: u8) -> Option<&'a str> {
    if depth > 8 {
        return None;
    }
    let mut index = 0;
    while index < words.len() && is_shell_assignment(words[index]) {
        index += 1;
    }
    if index >= words.len() {
        return None;
    }
    let first_base = executable_basename(words[index]);
    if first_base.is_empty() {
        return None;
    }
    if first_base == "env" {
        let mut rest_index = index + 1;
        while rest_index < words.len() {
            let word = words[rest_index];
            if word == "--" {
                rest_index += 1;
                break;
            }
            if word.starts_with("--") {
                if matches!(
                    word,
                    "--unset"
                        | "--chdir"
                        | "--block-signal"
                        | "--default-signal"
                        | "--ignore-signal"
                        | "--split-string"
                ) {
                    rest_index += 2;
                } else {
                    rest_index += 1;
                }
                continue;
            }
            if word.starts_with('-') && word.len() > 1 {
                if word == "-u" || word == "-C" {
                    rest_index += 2;
                } else {
                    rest_index += 1;
                }
                continue;
            }
            if is_shell_assignment(word) {
                rest_index += 1;
                continue;
            }
            break;
        }
        if rest_index >= words.len() {
            return None;
        }
        return resolve_command_executable(&words[rest_index..], depth + 1);
    }
    if first_base == "unicron" {
        let rest = &words[index + 1..];
        if rest.first().copied() == Some("host-exec") {
            let mut rest = &rest[1..];
            if rest.first().copied() == Some("--") {
                rest = &rest[1..];
            }
            return resolve_command_executable(rest, depth + 1);
        }
        return Some(first_base);
    }
    if is_posix_shell(first_base) {
        return match shell_command_string(&words[index + 1..]) {
            Ok(Some(inner)) => parse_command_executable(inner, depth + 1),
            Ok(None) => Some(first_base),
            Err(()) => None,
        };
    }
    Some(first_base)
}

fn executable_basename(word: &str) -> &str {
    word.rsplit(['/', '\\']).next().unwrap_or(word)
}

fn is_shell_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn is_posix_shell(name: &str) -> bool {
    matches!(
        name,
        "sh" | "bash" | "dash" | "zsh" | "ksh" | "ash" | "fish"
    )
}

/// Extract the command string passed to `shell -c`/`-lc` style options.
/// `Ok(None)` means the shell invocation runs a script file rather than a
/// command string; `Err(())` means `-c` was present without its argument.
fn shell_command_string<'a>(args: &[&'a str]) -> Result<Option<&'a str>, ()> {
    let mut index = 0;
    while index < args.len() {
        let arg = args[index];
        if arg == "--" || arg == "-" || !arg.starts_with('-') {
            return Ok(None);
        }
        if arg.starts_with("--") {
            index += 1;
            continue;
        }
        let options = &arg[1..];
        if options.contains('c') {
            return match args.get(index + 1) {
                Some(inner) => Ok(Some(*inner)),
                None => Err(()),
            };
        }
        if options == "o" || options == "O" {
            if index + 1 >= args.len() {
                return Err(());
            }
            index += 2;
        } else {
            index += 1;
        }
    }
    Ok(None)
}

/// Split a simple command into shell words. Returns `None` for compound shell
/// syntax (separators, pipelines, subshells, command substitution), multiple
/// lines, or unbalanced quoting so callers refuse rather than validate only a
/// prefix of the command. Redirection tokens are kept as ordinary words.
fn parse_shell_words(input: &str) -> Option<Vec<&str>> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut words = Vec::new();
    let mut index = 0;
    while index < len {
        let byte = bytes[index];
        if matches!(byte, b' ' | b'\t' | b'\r') {
            index += 1;
            continue;
        }
        if byte == b'\n' {
            return None;
        }
        if matches!(byte, b';' | b'|' | b'(' | b')' | b'`' | b'&') {
            return None;
        }
        if byte == b'$' && bytes.get(index + 1) == Some(&b'(') {
            return None;
        }
        let word_start = index;
        let first_char_quote = matches!(byte, b'\'' | b'"');
        let mut quote: Option<u8> = None;
        let mut outside_quote_chars = !first_char_quote;
        let mut closing_quote_index: Option<usize> = None;
        while index < len {
            let byte = bytes[index];
            match quote {
                Some(b'\'') => {
                    if byte == b'\'' {
                        quote = None;
                        closing_quote_index = Some(index);
                        index += 1;
                    } else {
                        index += 1;
                    }
                }
                Some(b'"') => {
                    if byte == b'\\' {
                        if index + 1 >= len {
                            return None;
                        }
                        index += 2;
                    } else if byte == b'"' {
                        quote = None;
                        closing_quote_index = Some(index);
                        index += 1;
                    } else if byte == b'`' || (byte == b'$' && bytes.get(index + 1) == Some(&b'('))
                    {
                        return None;
                    } else {
                        index += 1;
                    }
                }
                Some(_) => return None,
                None => {
                    if matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
                        break;
                    }
                    if matches!(byte, b';' | b'|' | b'(' | b')' | b'`') {
                        break;
                    }
                    if byte == b'&' {
                        let previous = if index > word_start {
                            Some(bytes[index - 1])
                        } else {
                            None
                        };
                        let next = bytes.get(index + 1).copied();
                        if previous == Some(b'>') || next == Some(b'>') {
                            index += 1;
                            continue;
                        }
                        break;
                    }
                    if byte == b'$' && bytes.get(index + 1) == Some(&b'(') {
                        return None;
                    }
                    if byte == b'\\' {
                        if index + 1 >= len {
                            return None;
                        }
                        if index > word_start || closing_quote_index.is_some() {
                            outside_quote_chars = true;
                        }
                        index += 2;
                        continue;
                    }
                    if byte == b'\'' || byte == b'"' {
                        if index != word_start || closing_quote_index.is_some() {
                            outside_quote_chars = true;
                        }
                        quote = Some(byte);
                        index += 1;
                        continue;
                    }
                    if index != word_start || closing_quote_index.is_some() {
                        outside_quote_chars = true;
                    }
                    index += 1;
                }
            }
        }
        if quote.is_some() || index == word_start {
            return None;
        }
        let slice =
            if first_char_quote && !outside_quote_chars && closing_quote_index == Some(index - 1) {
                &input[word_start + 1..closing_quote_index.unwrap()]
            } else {
                &input[word_start..index]
            };
        words.push(slice);
    }
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_preflight_and_extracts_commands() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": 1,
              "environment": "linux container with rust",
              "tools": [
                {"name":"cargo","available":true,"path":"/usr/bin/cargo","version":"1.97","probe_command":"cargo --version","exit_code":0},
                {"name":"playwright","available":false,"probe_command":"playwright --version","exit_code":127,"probe_output":"not found"}
              ],
              "missing_required": ["playwright"]
            }"#,
        )
        .expect("parse preflight");
        assert_eq!(preflight.schema, "1");
        assert!(preflight.is_available("cargo"));
        assert!(preflight.is_missing("playwright"));
        assert_eq!(command_executable("cargo test --unit"), Some("cargo"));
        assert_eq!(command_executable("CI=1 npx playwright test"), Some("npx"));
        assert_eq!(
            command_executable("/usr/bin/cargo test --unit"),
            Some("cargo")
        );
        assert_eq!(
            command_executable("\"/usr/local/bin/npx\" playwright test"),
            Some("npx")
        );
    }

    #[test]
    fn command_executable_unwraps_env_host_exec_and_shell_wrappers() {
        assert_eq!(command_executable("env CI=1 cargo test"), Some("cargo"));
        assert_eq!(
            command_executable("env -i CI=1 /usr/bin/cargo test"),
            Some("cargo")
        );
        assert_eq!(
            command_executable("env -u RUST_LOG cargo test"),
            Some("cargo")
        );
        assert_eq!(
            command_executable("unicron host-exec cargo test --unit"),
            Some("cargo")
        );
        assert_eq!(
            command_executable("unicron host-exec -- node tests/check.js"),
            Some("node")
        );
        assert_eq!(
            command_executable("sh -c 'cargo test --unit'"),
            Some("cargo")
        );
        assert_eq!(
            command_executable("bash -lc \"cargo test --unit\""),
            Some("cargo")
        );
        assert_eq!(
            command_executable("env CI=1 sh -c 'cargo test --unit'"),
            Some("cargo")
        );
        assert_eq!(command_executable("sh -e -c 'cargo test'"), Some("cargo"));
    }

    #[test]
    fn command_executable_rejects_compound_and_unsupported_shell_syntax() {
        for command in [
            "cargo test && node tests/check.js",
            "cargo test || node tests/check.js",
            "cargo test; node tests/check.js",
            "cargo test | node tests/check.js",
            "cargo test & node tests/check.js",
            "(cargo test)",
            "cargo $(node tests/check.js)",
            "cargo `node tests/check.js`",
            "cargo test\nnode tests/check.js",
            "sh -c 'cargo test && node tests/check.js'",
            "bash -lc \"cargo test || node tests/check.js\"",
            "sh -c",
            "cargo 'unterminated",
        ] {
            assert_eq!(command_executable(command), None, "{command:?}");
        }
        // Redirection does not introduce another executable.
        assert_eq!(command_executable("cargo test 2>&1"), Some("cargo"));
    }

    #[test]
    fn gate_validates_the_real_executable_behind_wrappers_and_refuses_compounds() {
        use crate::gate::check_definition_of_ready;
        use crate::test_support::{dor_ready_ticket, passing_verification_plan, planned_suite};

        // `env CI=1 cargo test` must validate `cargo`, not `env`.
        let mut wrapped = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        let mut unit = planned_suite("unit");
        unit.command = "env CI=1 cargo test --unit".to_string();
        plan.unit = Some(unit);
        wrapped.attach_verification_plan(plan);
        assert!(check_definition_of_ready(&wrapped).approved);

        // A wrapped command whose real executable is missing from preflight is
        // refused naming that executable.
        let mut shell_wrapped = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        let mut unit = planned_suite("unit");
        unit.command = "sh -c 'node tests/check.js'".to_string();
        plan.unit = Some(unit);
        shell_wrapped.attach_verification_plan(plan);
        let verdict = check_definition_of_ready(&shell_wrapped);
        assert!(!verdict.approved, "{verdict:?}");
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("`node`")),
            "{verdict:?}"
        );

        // Compound commands are refused rather than checking only their first
        // executable (here `cargo` is available but `node` was never checked).
        let mut compound = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        let mut unit = planned_suite("unit");
        unit.command = "cargo test && node tests/check.js".to_string();
        plan.unit = Some(unit);
        compound.attach_verification_plan(plan);
        let verdict = check_definition_of_ready(&compound);
        assert!(!verdict.approved, "{verdict:?}");
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("unit command")),
            "{verdict:?}"
        );
    }

    #[test]
    fn parses_alternate_field_names_from_generated_preflight() {
        // Shape produced by the planner when following the prose field list:
        // `probed_executables`, `version_or_output`, string schema, and
        // `missing_required_executables`.
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight/v1",
              "environment": "Linux x86_64 container; cargo missing",
              "platform": {"os": "linux", "arch": "x86_64"},
              "probed_executables": [
                {"name":"rustc","available":false,"path":null,"version_or_output":"bash: rustc: command not found","probe_command":"rustc --version","exit_code":127},
                {"name":"cargo","available":false,"path":null,"version_or_output":"bash: cargo: command not found","probe_command":"cargo --version","exit_code":127},
                {"name":"node","available":true,"path":"/usr/local/bin/node","version_or_output":"v24.16.0","probe_command":"node --version","exit_code":0}
              ],
              "missing_required_executables": ["rustc", "cargo"]
            }"#,
        )
        .expect("alternate generated preflight parses");
        assert_eq!(preflight.schema, "unicron.environment-preflight/v1");
        assert!(preflight.is_missing("cargo"));
        assert!(!preflight.is_available("cargo"));
        assert!(preflight.is_available("node"));
        assert_eq!(
            preflight.missing_required,
            vec!["rustc".to_string(), "cargo".to_string()]
        );
        assert!(preflight.prompt_summary().contains("cargo: unavailable"));
    }

    #[test]
    fn map_tool_entries_inherit_their_key_as_the_tool_name() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": 1,
              "environment": "map-shaped probe",
              "tools": {
                "cargo": {"available":true,"path":"/usr/bin/cargo","version":"1.97","probe_command":"cargo --version","exit_code":0},
                "playwright": {"available":false,"probe_command":"playwright --version","exit_code":127,"probe_output":"not found"}
              },
              "missing_required": ["playwright"]
            }"#,
        )
        .expect("map-shaped preflight parses");
        assert!(preflight.is_available("cargo"));
        assert!(preflight.is_missing("playwright"));
        assert_eq!(preflight.tool("cargo").unwrap().name, "cargo");
    }

    #[test]
    fn malformed_map_tool_entry_fails_closed_instead_of_dropping_it() {
        let error = EnvironmentPreflight::parse(
            r#"{
              "schema": 1,
              "environment": "map-shaped probe",
              "tools": {
                "cargo": {"available":true,"path":"/usr/bin/cargo","version":"1.97","probe_command":"cargo --version","exit_code":0},
                "playwright": {"available":"not-a-bool","probe_command":"playwright --version","exit_code":127}
              }
            }"#,
        )
        .expect_err("malformed map entry must fail closed");
        assert!(error.contains("malformed"), "{error}");
        assert!(error.contains("playwright"), "{error}");
    }

    #[test]
    fn validation_rejects_missing_fields() {
        for raw in [
            r#"{"schema":"","environment":"x","tools":[]}"#,
            r#"{"schema":1,"environment":"x","tools":[]}"#,
            r#"{"schema":1,"environment":"","tools":[{"name":"cargo","probe_command":"cargo --version","exit_code":0,"available":false}]}"#,
            r#"{"schema":1,"environment":"x","tools":[{"name":"cargo","probe_command":"cargo --version","exit_code":0,"available":true}]}"#,
            r#"{"schema":1,"environment":"x","tools":[{"name":"cargo","available":true,"path":"/usr/bin/cargo","version":"1.97","exit_code":0}]}"#,
            r#"{"schema":1,"environment":"x","tools":[{"name":"cargo","available":true,"path":"/usr/bin/cargo","version":"1.97","probe_command":"cargo --version"}]}"#,
        ] {
            assert!(EnvironmentPreflight::parse(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn malformed_json_and_missing_probe_output_fail_closed() {
        assert!(
            EnvironmentPreflight::parse("not json")
                .unwrap_err()
                .contains("malformed")
        );
        let unavailable = EnvironmentPreflight::parse(
            r#"{
              "schema": 1,
              "environment": "probed environment",
              "tools": [{"name":"playwright","available":false,"probe_command":"playwright --version","exit_code":127,"probe_output":"not found"}],
              "missing_required": ["playwright"]
            }"#,
        )
        .expect("unavailable probe parses without path/version");
        assert!(unavailable.is_missing("playwright"));
        assert!(!unavailable.is_available("playwright"));
        assert!(unavailable.tool("cargo").is_none());

        let failed_probe = EnvironmentPreflight::parse(
            r#"{
              "schema": 1,
              "environment": "probed environment",
              "tools": [{"name":"cargo","available":true,"path":"/usr/bin/cargo","version":"1.97","probe_command":"cargo --version","exit_code":101}],
              "missing_required": []
            }"#,
        )
        .expect("nonzero probe parses");
        assert!(failed_probe.is_missing("cargo"));
        assert!(
            !failed_probe.is_available("cargo"),
            "nonzero probe exit must not count as available"
        );
    }

    #[test]
    fn prompt_summary_is_bounded_and_names_missing_executables() {
        let preflight = EnvironmentPreflight {
            schema: "1".to_string(),
            environment: "probed environment".to_string(),
            tools: vec![ProbedExecutable {
                name: "playwright".to_string(),
                available: true,
                path: Some("/usr/local/bin/playwright".to_string()),
                version: Some("x".repeat(300)),
                probe_command: "playwright --version".to_string(),
                exit_code: Some(0),
                probe_output: None,
            }],
            missing_required: vec!["zip".to_string()],
        };
        let summary = preflight.prompt_summary();
        assert!(summary.contains("environment: probed environment"));
        assert!(summary.contains("playwright: available"));
        assert!(summary.contains("missing required executables: zip"));
        assert!(
            !summary.contains(&"x".repeat(121)),
            "version must be bounded"
        );
    }

    #[test]
    fn prompt_summary_enforces_total_budget_with_marker_and_retains_missing() {
        let mut tools = Vec::new();
        for index in 0..80 {
            tools.push(ProbedExecutable {
                name: format!("tool{index}-{}", "n".repeat(300)),
                available: index % 2 == 0,
                path: Some(format!("/very/long/path/{}", "p".repeat(1000))),
                version: Some("v".repeat(1000)),
                probe_command: format!("probe {} {}", "c".repeat(1000), "x".repeat(1000)),
                exit_code: Some(if index % 2 == 0 { 0 } else { 127 }),
                probe_output: Some("o".repeat(1000)),
            });
        }
        let preflight = EnvironmentPreflight {
            schema: "s".repeat(1000),
            environment: "environment-detail ".repeat(1000),
            tools,
            missing_required: vec!["zip".to_string()],
        };
        let summary = preflight.prompt_summary();
        assert!(
            summary.chars().count() <= PROMPT_SUMMARY_MAX_CHARS,
            "summary must stay within the total character budget: {} chars",
            summary.chars().count()
        );
        assert!(
            summary.contains(PROMPT_SUMMARY_TRUNCATION_MARKER),
            "{summary}"
        );
        assert!(
            summary.contains("missing required executables: zip"),
            "{summary}"
        );
        assert!(
            summary.contains("environment: environment-detail"),
            "{summary}"
        );
        assert!(!summary.contains(&"p".repeat(201)), "path must be bounded");
        assert!(!summary.contains(&"c".repeat(201)), "probe must be bounded");
        assert!(
            !summary.contains(&"v".repeat(121)),
            "version must be bounded"
        );
    }

    #[test]
    fn project_preflight_cache_round_trips_atomically_and_rejects_corruption() {
        let dir = tempfile::tempdir().expect("tempdir");
        let preflight = EnvironmentPreflight {
            schema: "1".to_string(),
            environment: "probed environment".to_string(),
            tools: vec![ProbedExecutable {
                name: "cargo".to_string(),
                available: true,
                path: Some("/usr/bin/cargo".to_string()),
                version: Some("cargo 1.97".to_string()),
                probe_command: "cargo --version".to_string(),
                exit_code: Some(0),
                probe_output: None,
            }],
            missing_required: Vec::new(),
        };
        assert!(read_project_preflight(dir.path()).is_none());
        let path = write_project_preflight(dir.path(), &preflight).expect("write cache");
        assert_eq!(path, project_preflight_path(dir.path()));
        assert_eq!(read_project_preflight(dir.path()), Some(preflight));
        assert!(
            dir.path()
                .join(".unicron")
                .join("environment-preflight.json")
                .is_file()
        );
        std::fs::write(&path, "not json").expect("corrupt cache");
        assert!(read_project_preflight(dir.path()).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn project_preflight_cache_refuses_symlinked_parent_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir_all(&real).expect("real dir");
        std::os::unix::fs::symlink(&real, dir.path().join(".unicron")).expect("symlink");
        let preflight = EnvironmentPreflight {
            schema: "1".to_string(),
            environment: "probed".to_string(),
            tools: vec![ProbedExecutable {
                name: "cargo".to_string(),
                available: true,
                path: Some("/usr/bin/cargo".to_string()),
                version: Some("1.97".to_string()),
                probe_command: "cargo --version".to_string(),
                exit_code: Some(0),
                probe_output: None,
            }],
            missing_required: Vec::new(),
        };
        let error = write_project_preflight(dir.path(), &preflight).expect_err("symlink refused");
        assert!(
            error.contains("symlink") || error.contains("not a regular directory"),
            "{error}"
        );
        assert!(!real.join("environment-preflight.json").exists());
    }

    #[cfg(unix)]
    #[test]
    fn project_preflight_reader_refuses_symlinked_cache_and_accepts_regular_file() {
        let preflight = EnvironmentPreflight {
            schema: "1".to_string(),
            environment: "probed".to_string(),
            tools: vec![ProbedExecutable {
                name: "cargo".to_string(),
                available: true,
                path: Some("/usr/bin/cargo".to_string()),
                version: Some("1.97".to_string()),
                probe_command: "cargo --version".to_string(),
                exit_code: Some(0),
                probe_output: None,
            }],
            missing_required: Vec::new(),
        };
        let serialized = serde_json::to_string_pretty(&preflight).expect("serialize preflight");

        // A symlinked `.unicron` directory pointing at a valid external cache
        // must not be followed on read.
        let dir = tempfile::tempdir().expect("tempdir");
        let external = dir.path().join("external");
        std::fs::create_dir_all(&external).expect("external dir");
        std::fs::write(external.join("environment-preflight.json"), &serialized)
            .expect("external cache");
        std::os::unix::fs::symlink(&external, dir.path().join(".unicron")).expect("dir symlink");
        assert!(
            read_project_preflight(dir.path()).is_none(),
            "symlinked .unicron directory must be refused"
        );

        // A symlinked cache file inside a real `.unicron` directory pointing
        // at a valid external file must not be followed on read.
        let second = tempfile::tempdir().expect("tempdir");
        let external_file = second.path().join("outside-cache.json");
        std::fs::write(&external_file, &serialized).expect("external cache file");
        std::fs::create_dir_all(second.path().join(".unicron")).expect("unicron dir");
        std::os::unix::fs::symlink(
            &external_file,
            second.path().join(".unicron/environment-preflight.json"),
        )
        .expect("file symlink");
        assert!(
            read_project_preflight(second.path()).is_none(),
            "symlinked cache file must be refused"
        );

        // A normal regular file still reads.
        let normal = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(normal.path().join(".unicron")).expect("unicron dir");
        std::fs::write(
            normal.path().join(".unicron/environment-preflight.json"),
            &serialized,
        )
        .expect("normal cache file");
        assert_eq!(read_project_preflight(normal.path()), Some(preflight));
    }
}
