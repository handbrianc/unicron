//! Canonical project execution-environment preflight artifact
//! (`openspec/changes/<id>/environment-preflight.json`): read-only probe
//! results shared across roles and consumed by the Definition of Ready gate.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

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

    /// Whether this entry's probe command runs through the host tool bridge
    /// (`unicron host-exec ...`), possibly wrapped in `env` or a shell.
    pub fn is_host_bridge(&self) -> bool {
        command_uses_host_exec(&self.probe_command)
    }
}

/// Which execution environment's probe evidence satisfies a planned command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceContext {
    /// The command runs inside the runtime container; host-bridge evidence is
    /// not accepted.
    Container,
    /// The command runs through `unicron host-exec`; only host-bridge evidence
    /// is accepted.
    HostBridge,
    /// Either execution environment is acceptable, such as for verified
    /// Dockerfile host-tool shims.
    Any,
}

impl EvidenceContext {
    fn accepts(self, tool: &ProbedExecutable) -> bool {
        match self {
            Self::Container => !tool.is_host_bridge(),
            Self::HostBridge => tool.is_host_bridge(),
            Self::Any => true,
        }
    }
}

/// The canonical environment preflight artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct EnvironmentPreflight {
    pub schema: String,
    pub environment: String,
    pub tools: Vec<ProbedExecutable>,
    pub missing_required: Vec<String>,
}

impl<'de> Deserialize<'de> for EnvironmentPreflight {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        normalize_preflight_value(value).map_err(serde::de::Error::custom)
    }
}

fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Array(_) | Value::Object(_) => serde_json::to_string(value)
            .ok()
            .or_else(|| Some(value.to_string())),
    }
}

fn schema_text(obj: &Map<String, Value>) -> String {
    for key in ["schema", "schema_version"] {
        if let Some(value) = obj.get(key)
            && let Some(text) = scalar_text(value)
            && !text.trim().is_empty()
        {
            return text;
        }
    }
    String::new()
}

fn environment_text_from_value(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Object(map) => {
            if let Some(summary) = map.get("summary")
                && let Some(text) = scalar_text(summary)
                && !text.trim().is_empty()
            {
                return Some(text);
            }
            serde_json::to_string(value)
                .ok()
                .filter(|text| !text.trim().is_empty())
        }
        _ => scalar_text(value).filter(|text| !text.trim().is_empty()),
    }
}

fn environment_summary(obj: &Map<String, Value>) -> String {
    // Explicit environment_summary wins over a structured environment object
    // so documents carrying both fields do not collide on a single key.
    for key in ["environment_summary", "summary", "environment"] {
        if let Some(value) = obj.get(key)
            && let Some(text) = environment_text_from_value(value)
        {
            return text;
        }
    }
    String::new()
}

fn checked_text(value: &Value, field: &str) -> Result<Option<String>, String> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text.clone())),
        Value::Number(number) => Ok(Some(number.to_string())),
        Value::Bool(flag) => Ok(Some(flag.to_string())),
        Value::Array(_) | Value::Object(_) => Err(format!("`{field}` must be a string or scalar")),
    }
}

fn non_empty_checked_text(value: &Value, field: &str) -> Result<Option<String>, String> {
    Ok(checked_text(value, field)?.filter(|text| !text.trim().is_empty()))
}

fn first_checked_text(obj: &Map<String, Value>, keys: &[&str]) -> Result<Option<String>, String> {
    for key in keys {
        if let Some(value) = obj.get(*key)
            && let Some(text) = non_empty_checked_text(value, key)?
        {
            return Ok(Some(text));
        }
    }
    Ok(None)
}

fn nested_object<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a Map<String, Value>>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => Ok(Some(map)),
        Some(_) => Err(format!("`{key}` must be an object")),
    }
}

fn parse_exit_code(value: &Value, field: &str) -> Result<Option<i32>, String> {
    match value {
        Value::Null => Ok(None),
        Value::Number(number) => number
            .as_i64()
            .and_then(|code| i32::try_from(code).ok())
            .map(Some)
            .ok_or_else(|| format!("`{field}` must be an integer")),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                trimmed
                    .parse::<i32>()
                    .map(Some)
                    .map_err(|_| format!("`{field}` must be an integer"))
            }
        }
        _ => Err(format!("`{field}` must be an integer")),
    }
}

fn entry_label(entry: &Value, index: usize) -> String {
    if let Some(obj) = entry.as_object() {
        for key in ["name", "tool", "executable"] {
            if let Some(name) = obj.get(key).and_then(Value::as_str)
                && !name.trim().is_empty()
            {
                return name.to_string();
            }
        }
    }
    format!("#{index}")
}

fn parse_probe_source(
    map: &Map<String, Value>,
) -> Result<Option<(String, Option<i32>, Option<String>)>, String> {
    let Some(command) = first_checked_text(map, &["command"])? else {
        return Ok(None);
    };
    let exit_code = match map.get("exit_code") {
        Some(value) => parse_exit_code(value, "exit_code")?,
        None => None,
    };
    let output = first_checked_text(map, &["output"])?;
    Ok(Some((command, exit_code, output)))
}

fn parse_tool_entry(value: &Value, map_name: Option<&str>) -> Result<ProbedExecutable, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "entry must be an object".to_string())?;

    let mut name = first_checked_text(obj, &["name", "tool", "executable"])?.unwrap_or_default();
    if name.trim().is_empty()
        && let Some(map_name) = map_name
        && !map_name.trim().is_empty()
    {
        name = map_name.to_string();
    }

    let available = match obj.get("available") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => match text.trim().to_ascii_lowercase().as_str() {
            "true" => true,
            "false" => false,
            _ => return Err("`available` must be a boolean".to_string()),
        },
        Some(_) => return Err("`available` must be a boolean".to_string()),
    };

    let path = match obj.get("path") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() || trimmed == "-" {
                None
            } else {
                Some(text.clone())
            }
        }
        Some(_) => return Err("`path` must be a string or null".to_string()),
    };

    let version_probe = nested_object(obj, "version_probe")?;
    let path_probe = nested_object(obj, "path_probe")?;
    let probe_object = match obj.get("probe") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => Some(map),
        Some(Value::String(_)) => None,
        Some(_) => return Err("`probe` must be a string or object".to_string()),
    };

    let top_command = match first_checked_text(obj, &["probe_command", "command"])? {
        Some(command) => Some(command),
        None => match obj.get("probe") {
            Some(Value::String(text)) if !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        },
    };
    let top_exit_code = match obj.get("exit_code") {
        Some(value) => parse_exit_code(value, "exit_code")?,
        None => None,
    };
    let top_output = first_checked_text(obj, &["output", "probe_output", "bounded_output"])?;

    // Resolve the command, exit code, and output from the same probe source so
    // a failed container `probe` cannot inherit a successful host
    // `version_probe` exit code or output.
    let (probe_command, exit_code, selected_output) = if let Some(command) = top_command {
        (command, top_exit_code, top_output)
    } else if let Some(map) = probe_object
        && let Some((command, exit_code, output)) = parse_probe_source(map)?
    {
        (command, exit_code, output)
    } else if let Some(map) = version_probe
        && let Some((command, exit_code, output)) = parse_probe_source(map)?
    {
        (command, exit_code, output)
    } else if let Some(map) = path_probe
        && let Some((command, exit_code, output)) = parse_probe_source(map)?
    {
        (command, exit_code, output)
    } else {
        (String::new(), top_exit_code, top_output)
    };

    let explicit_version = first_checked_text(obj, &["version"])?;
    let alias_version =
        first_checked_text(obj, &["version_or_output", "version_or_bounded_output"])?;

    let (version, probe_output) = if available {
        (explicit_version.or(alias_version), selected_output)
    } else {
        (explicit_version, selected_output.or(alias_version))
    };

    Ok(ProbedExecutable {
        name,
        available,
        path,
        version,
        probe_command,
        exit_code,
        probe_output,
    })
}

fn parse_tool_list(field: &str, value: &Value) -> Result<Vec<ProbedExecutable>, String> {
    match value {
        Value::Array(entries) => {
            let mut tools = Vec::with_capacity(entries.len());
            for (index, entry) in entries.iter().enumerate() {
                let label = entry_label(entry, index);
                let parsed = parse_tool_entry(entry, None)
                    .map_err(|error| format!("entry `{label}` is malformed: {error}"))?;
                tools.push(parsed);
            }
            Ok(tools)
        }
        Value::Object(entries) => {
            let mut tools = Vec::with_capacity(entries.len());
            for (name, entry) in entries {
                let parsed = parse_tool_entry(entry, Some(name))
                    .map_err(|error| format!("entry `{name}` is malformed: {error}"))?;
                tools.push(parsed);
            }
            Ok(tools)
        }
        _ => Err(format!("`{field}` must be an array or object")),
    }
}

fn parse_name_list(field: &str, value: &Value) -> Result<Vec<String>, String> {
    match value {
        Value::Array(items) => {
            let mut names = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::Null => {}
                    Value::String(text) => names.push(text.clone()),
                    other => {
                        if let Some(text) = scalar_text(other) {
                            names.push(text);
                        }
                    }
                }
            }
            Ok(names)
        }
        Value::String(text) => Ok(vec![text.clone()]),
        Value::Null => Ok(Vec::new()),
        _ => Err(format!("`{field}` must be an array of strings")),
    }
}

/// Preserve host-bridge provenance for entries coming from the legacy
/// `host_bridge_probes` list. `is_host_bridge()` recognizes provenance from
/// the probe command, so bare commands (for example `cargo --version`) are
/// normalized to an explicit `unicron host-exec` invocation instead of being
/// mistaken for container evidence.
fn ensure_host_bridge_probe_command(entry: &mut ProbedExecutable) {
    if entry.probe_command.trim().is_empty() || entry.is_host_bridge() {
        return;
    }
    entry.probe_command = format!("unicron host-exec {}", entry.probe_command.trim());
}

fn normalize_preflight_value(value: Value) -> Result<EnvironmentPreflight, String> {
    let Value::Object(obj) = value else {
        return Err("expected a JSON object".to_string());
    };
    let schema = schema_text(&obj);
    let environment = environment_summary(&obj);

    let mut tools = Vec::new();
    for field in ["tools", "probes", "probed_executables", "executables"] {
        if let Some(value) = obj.get(field)
            && !value.is_null()
        {
            let entries =
                parse_tool_list(field, value).map_err(|error| format!("`{field}`: {error}"))?;
            tools.extend(entries);
        }
    }

    let mut host_available = std::collections::HashSet::new();
    if let Some(value) = obj.get("host_bridge_probes")
        && !value.is_null()
    {
        let mut entries = parse_tool_list("host_bridge_probes", value)
            .map_err(|error| format!("`host_bridge_probes`: {error}"))?;
        for entry in &mut entries {
            ensure_host_bridge_probe_command(entry);
            if entry.available && entry.exit_code == Some(0) {
                record_host_available(&mut host_available, entry);
            }
        }
        tools.extend(entries);
    }
    // Host-availability reconciliation covers every merged tool entry, not just
    // legacy `host_bridge_probes`: prompts/artifacts place host probe evidence
    // inside canonical `tools` and the other accepted lists.
    for entry in &tools {
        if entry.available && entry.exit_code == Some(0) && entry.is_host_bridge() {
            record_host_available(&mut host_available, entry);
        }
    }

    let mut missing_required = Vec::new();
    for field in [
        "missing_required",
        "missing_required_executables",
        "missing_executables",
    ] {
        if let Some(value) = obj.get(field)
            && !value.is_null()
        {
            let names =
                parse_name_list(field, value).map_err(|error| format!("`{field}`: {error}"))?;
            missing_required.extend(names);
        }
    }
    if !host_available.is_empty() {
        missing_required.retain(|name| !host_available.contains(name));
    }

    Ok(EnvironmentPreflight {
        schema,
        environment,
        tools,
        missing_required,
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

/// Whether a probed entry identifies the requested executable, either by its
/// exact name, its first name token (`cargo (host bridge)` -> `cargo`), or the
/// executable its probe command actually invokes (`npx-playwright` probing
/// `unicron host-exec npx ...` -> `npx`).
fn tool_name_matches(tool: &ProbedExecutable, requested: &str) -> bool {
    let name = tool.name.trim();
    if name == requested {
        return true;
    }
    if name.split_whitespace().next() == Some(requested) {
        return true;
    }
    command_executable(&tool.probe_command).as_deref() == Some(requested)
}

/// The canonical executable name to report for a tool entry, preferring its
/// valid raw name, then its first name token, then the probe command's
/// executable.
fn missing_tool_candidate(tool: &ProbedExecutable) -> Option<String> {
    let trimmed = tool.name.trim();
    if crate::host_tool::is_valid_host_tool_name(trimmed) {
        return Some(trimmed.to_string());
    }
    if let Some(base) = trimmed.split_whitespace().next()
        && crate::host_tool::is_valid_host_tool_name(base)
    {
        return Some(base.to_string());
    }
    command_executable(&tool.probe_command)
        .filter(|name| crate::host_tool::is_valid_host_tool_name(name))
        .map(str::to_string)
}

fn record_host_available(
    host_available: &mut std::collections::HashSet<String>,
    entry: &ProbedExecutable,
) {
    let trimmed = entry.name.trim();
    if !trimmed.is_empty() {
        host_available.insert(entry.name.clone());
        host_available.insert(trimmed.to_string());
        if let Some(base) = trimmed.split_whitespace().next() {
            host_available.insert(base.to_string());
        }
    }
    if let Some(executable) = command_executable(&entry.probe_command) {
        host_available.insert(executable.to_string());
    }
}

impl EnvironmentPreflight {
    /// Parses, validating the structural requirements: non-empty schema,
    /// environment summary, at least one probed tool, and every entry names
    /// an executable, availability state, path or probe output when present,
    /// probe command, and exit code when recorded.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(raw)
            .map_err(|error| format!("environment preflight JSON is malformed: {error}"))?;
        let preflight = normalize_preflight_value(value)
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
                && tool.path.as_deref().is_none_or(|path| {
                    let path = path.trim();
                    path.is_empty() || path == "-"
                })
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

    /// All entries that effectively identify a tool name (exact name, name
    /// first token, or probe-command executable), in canonical order.
    pub fn tools_named<'a>(
        &'a self,
        name: &str,
    ) -> impl Iterator<Item = &'a ProbedExecutable> + 'a {
        let name = name.to_string();
        self.tools
            .iter()
            .filter(move |tool| tool_name_matches(tool, &name))
    }

    /// Prefer an available, exit-0 entry when multiple entries share a name
    /// (for example a container probe and a host-bridge probe); otherwise the
    /// first matching entry.
    pub fn tool(&self, name: &str) -> Option<&ProbedExecutable> {
        self.tool_for_execution(name, true)
    }

    /// Execution-context-aware variant of [`Self::tool`]: only entries whose
    /// probe evidence matches `context` are considered, preferring an
    /// available, exit-0 entry and otherwise falling back to the first matching
    /// entry.
    pub fn tool_for_context(
        &self,
        name: &str,
        context: EvidenceContext,
    ) -> Option<&ProbedExecutable> {
        let mut fallback = None;
        for tool in self
            .tools
            .iter()
            .filter(|tool| tool_name_matches(tool, name) && context.accepts(tool))
        {
            if tool.available && tool.exit_code == Some(0) {
                return Some(tool);
            }
            if fallback.is_none() {
                fallback = Some(tool);
            }
        }
        fallback
    }

    /// Environment-aware variant of [`Self::tool`]: when `allow_host_bridge`
    /// is false, host-bridge evidence (`unicron host-exec ...` probes) is
    /// excluded so it cannot satisfy a command that runs inside the container.
    pub fn tool_for_execution(
        &self,
        name: &str,
        allow_host_bridge: bool,
    ) -> Option<&ProbedExecutable> {
        self.tool_for_context(
            name,
            if allow_host_bridge {
                EvidenceContext::Any
            } else {
                EvidenceContext::Container
            },
        )
    }

    pub fn is_missing(&self, name: &str) -> bool {
        self.is_missing_for_execution(name, true)
    }

    /// Execution-context-aware variant of [`Self::is_missing`]: only entries
    /// matching `context` can establish availability.
    pub fn is_missing_for_context(&self, name: &str, context: EvidenceContext) -> bool {
        if self.missing_required.iter().any(|missing| missing == name) {
            return true;
        }
        let mut any_entry = false;
        for tool in self
            .tools
            .iter()
            .filter(|tool| tool_name_matches(tool, name) && context.accepts(tool))
        {
            any_entry = true;
            if tool.available && tool.exit_code == Some(0) {
                return false;
            }
        }
        any_entry
    }

    /// Environment-aware variant of [`Self::is_missing`]: host-bridge evidence
    /// does not count when `allow_host_bridge` is false.
    pub fn is_missing_for_execution(&self, name: &str, allow_host_bridge: bool) -> bool {
        self.is_missing_for_context(
            name,
            if allow_host_bridge {
                EvidenceContext::Any
            } else {
                EvidenceContext::Container
            },
        )
    }

    pub fn is_available(&self, name: &str) -> bool {
        self.is_available_for_execution(name, true)
    }

    /// Execution-context-aware variant of [`Self::is_available`]: a tool is
    /// available only when evidence matching `context` records an available,
    /// exit-0 probe.
    pub fn is_available_for_context(&self, name: &str, context: EvidenceContext) -> bool {
        !self.missing_required.iter().any(|missing| missing == name)
            && self.tools.iter().any(|tool| {
                tool_name_matches(tool, name)
                    && context.accepts(tool)
                    && tool.available
                    && tool.exit_code == Some(0)
            })
    }

    /// Environment-aware variant of [`Self::is_available`]: host-bridge
    /// evidence does not count when `allow_host_bridge` is false.
    pub fn is_available_for_execution(&self, name: &str, allow_host_bridge: bool) -> bool {
        self.is_available_for_context(
            name,
            if allow_host_bridge {
                EvidenceContext::Any
            } else {
                EvidenceContext::Container
            },
        )
    }

    /// Every executable identified unavailable by this preflight, in stable
    /// order: probed tool names first, then any missing required names not
    /// already listed, deduplicated and using effective availability so a tool
    /// with an available host-bridge probe is not reported missing. Names that
    /// are not valid executable basenames (language or capability labels) are
    /// skipped because they cannot be host installation targets.
    pub fn missing_executable_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for tool in &self.tools {
            let Some(name) = missing_tool_candidate(tool) else {
                continue;
            };
            if seen.insert(name.clone()) && self.is_missing(&name) {
                names.push(name);
            }
        }
        for name in &self.missing_required {
            if crate::host_tool::is_valid_host_tool_name(name)
                && seen.insert(name.clone())
                && self.is_missing(name)
            {
                names.push(name.clone());
            }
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
        for (included_tools, tool) in self.tools.iter().enumerate() {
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
    parse_command_invocation(command.trim(), 0).map(|invocation| invocation.executable)
}

struct CommandInvocation<'a> {
    /// The executable basename used to look up preflight evidence.
    executable: &'a str,
    /// The executable word exactly as invoked, preserving an explicit path.
    invoked: &'a str,
}

fn parse_command_invocation<'a>(command: &'a str, depth: u8) -> Option<CommandInvocation<'a>> {
    if depth > 8 {
        return None;
    }
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    let words = parse_shell_words(command)?;
    resolve_command_invocation(&words, depth)
}

/// Skip leading shell assignments and `env` wrappers to the actual command
/// word index.
fn skip_env_prefix(words: &[&str], mut index: usize) -> usize {
    loop {
        while index < words.len() && is_shell_assignment(words[index]) {
            index += 1;
        }
        if index < words.len() && executable_basename(words[index]) == "env" {
            index += 1;
            while index < words.len() {
                let word = words[index];
                if word == "--" {
                    index += 1;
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
                        index += 2;
                    } else {
                        index += 1;
                    }
                    continue;
                }
                if word.starts_with('-') && word.len() > 1 {
                    if word == "-u" || word == "-C" {
                        index += 2;
                    } else {
                        index += 1;
                    }
                    continue;
                }
                if is_shell_assignment(word) {
                    index += 1;
                    continue;
                }
                break;
            }
            continue;
        }
        return index;
    }
}

fn resolve_command_invocation<'a>(words: &[&'a str], depth: u8) -> Option<CommandInvocation<'a>> {
    if depth > 8 {
        return None;
    }
    let index = skip_env_prefix(words, 0);
    if index >= words.len() {
        return None;
    }
    let invoked = words[index];
    let first_base = executable_basename(invoked);
    if first_base.is_empty() {
        return None;
    }
    if first_base == "unicron" {
        let rest = &words[index + 1..];
        if rest.first().copied() == Some("host-exec") {
            let mut rest = &rest[1..];
            if rest.first().copied() == Some("--") {
                rest = &rest[1..];
            }
            // `unicron host-exec CI=1 cargo ...` passes `CI=1` as the host
            // tool name; the CLI rejects it. An explicit `env` wrapper after
            // `host-exec` remains valid.
            if rest.first().is_some_and(|word| is_shell_assignment(word)) {
                return None;
            }
            // The immediate token after `host-exec` is the bridge tool name
            // the CLI validates and forwards its arguments unchanged. Validate
            // it before unwrapping any `env` wrapper so a path-like immediate
            // token such as `/usr/bin/env` is refused, while an absolute path
            // passed as an `env` argument stays valid.
            let tool = rest.first().copied()?;
            if crate::host_tool::validate_host_tool_name(tool).is_err() {
                // The host bridge rejects path-like or otherwise invalid tool
                // tokens, so such a command can never execute there.
                return None;
            }
            return resolve_command_invocation(rest, depth + 1);
        }
        return Some(CommandInvocation {
            executable: first_base,
            invoked,
        });
    }
    if is_posix_shell(first_base) {
        return match shell_command_string(&words[index + 1..]) {
            Ok(Some(inner)) => parse_command_invocation(inner, depth + 1),
            Ok(None) => Some(CommandInvocation {
                executable: first_base,
                invoked,
            }),
            Err(()) => None,
        };
    }
    Some(CommandInvocation {
        executable: first_base,
        invoked,
    })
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

/// Host-tool shims installed in the runtime image (see Dockerfile): these
/// commands safely execute on the host through `unicron host-exec` even when a
/// bare command is planned, so host-bridge preflight evidence satisfies them.
pub const HOST_BRIDGE_SHIM_EXECUTABLES: &[&str] =
    &["tar", "zip", "unzip", "jar", "java", "javac", "mvn"];

/// Whether `executable` is one of the Dockerfile host-tool shims.
pub fn is_verified_host_shim(executable: &str) -> bool {
    HOST_BRIDGE_SHIM_EXECUTABLES
        .iter()
        .any(|shim| *shim == executable)
}

/// Whether a planned command resolves to an installed Dockerfile host-tool
/// shim: a bare shim name (resolved from PATH to `/usr/local/bin/<shim>`) or
/// that exact absolute shim path. Other explicit paths (for example
/// `/usr/bin/mvn`) do not resolve to the runtime image shim and still require
/// container evidence.
pub fn command_resolves_to_verified_host_shim(command: &str) -> bool {
    let Some(invocation) = parse_command_invocation(command.trim(), 0) else {
        return false;
    };
    if !is_verified_host_shim(invocation.executable) {
        return false;
    }
    invocation.invoked == invocation.executable
        || invocation.invoked == format!("/usr/local/bin/{}", invocation.executable)
}

/// Whether a command executes through `unicron host-exec ...`, detecting the
/// bridge through leading `VAR=value` assignments, `env` wrappers, and shell
/// `-c`/`-lc` scripts.
pub fn command_uses_host_exec(command: &str) -> bool {
    command_uses_host_exec_inner(command, 0)
}

fn command_uses_host_exec_inner(command: &str, depth: u8) -> bool {
    if depth > 8 {
        return false;
    }
    let command = command.trim();
    let Some(words) = parse_shell_words(command) else {
        return false;
    };
    let index = skip_env_prefix(&words, 0);
    if index >= words.len() {
        return false;
    }
    let executable = executable_basename(words[index]);
    if executable == "unicron" {
        return words.get(index + 1).copied() == Some("host-exec");
    }
    if is_posix_shell(executable) {
        if let Ok(Some(inner)) = shell_command_string(&words[index + 1..]) {
            return command_uses_host_exec_inner(inner, depth + 1);
        }
    }
    false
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
        assert_eq!(
            command_executable("cargo test --unit").as_deref(),
            Some("cargo")
        );
        assert_eq!(
            command_executable("CI=1 npx playwright test").as_deref(),
            Some("npx")
        );
        assert_eq!(
            command_executable("/usr/bin/cargo test --unit").as_deref(),
            Some("cargo")
        );
        assert_eq!(
            command_executable("\"/usr/local/bin/npx\" playwright test").as_deref(),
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

    #[test]
    fn parses_probes_array_with_command_and_output() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema_version": 1,
              "environment": "linux container with node",
              "probes": [
                {"name":"node","available":true,"path":"/usr/local/bin/node","version":"v24.16.0","command":"node --version","exit_code":0,"output":"v24.16.0"},
                {"name":"pytest","available":false,"path":null,"version":null,"command":"pytest --version","exit_code":127,"output":"pytest: command not found"}
              ],
              "missing_required": ["pytest"]
            }"#,
        )
        .expect("probes shape parses");
        assert_eq!(preflight.schema, "1");
        assert_eq!(preflight.environment, "linux container with node");
        let node = preflight.tool("node").expect("node");
        assert_eq!(node.probe_command, "node --version");
        assert_eq!(node.probe_output.as_deref(), Some("v24.16.0"));
        assert!(preflight.is_available("node"));
        assert!(preflight.is_missing("pytest"));
    }

    #[test]
    fn parses_executables_with_string_probe_bounded_output_and_dash_path() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "linux container",
              "executables": [
                {"name":"node","available":true,"path":"/usr/local/bin/node","version":"v24.16.0","probe":"node --version","exit_code":0},
                {"name":"cargo","available":false,"path":"-","version":null,"bounded_output":"bash: line 1: cargo: command not found","probe":"cargo --version","exit_code":127}
              ],
              "missing_required_executables": ["cargo"]
            }"#,
        )
        .expect("executables shape parses");
        let cargo = preflight.tool("cargo").expect("cargo");
        assert_eq!(cargo.probe_command, "cargo --version");
        assert_eq!(cargo.path, None);
        assert_eq!(
            cargo.probe_output.as_deref(),
            Some("bash: line 1: cargo: command not found")
        );
        assert!(preflight.is_missing("cargo"));
        assert_eq!(preflight.missing_executable_names(), vec!["cargo"]);
    }

    #[test]
    fn parses_version_or_bounded_output_and_nested_environment_summary() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron-environment-preflight/v1",
              "environment": {
                "summary": "Linux container; host bridge exposes cargo",
                "os": "Linux 7.0.2"
              },
              "probed_executables": [
                {"name":"openspec","available":true,"path":"/usr/local/bin/openspec","version_or_bounded_output":"1.13.2","probe_command":"openspec --version","exit_code":0},
                {"name":"cargo","available":false,"path":null,"version_or_bounded_output":"cargo: command not found","probe_command":"cargo --version","exit_code":127}
              ],
              "missing_required_executables": ["cargo"]
            }"#,
        )
        .expect("version_or_bounded_output shape parses");
        assert_eq!(
            preflight.environment,
            "Linux container; host bridge exposes cargo"
        );
        let openspec = preflight.tool("openspec").expect("openspec");
        assert_eq!(openspec.version.as_deref(), Some("1.13.2"));
        let cargo = preflight.tool("cargo").expect("cargo");
        assert_eq!(cargo.version, None);
        assert_eq!(
            cargo.probe_output.as_deref(),
            Some("cargo: command not found")
        );
        assert!(preflight.is_missing("cargo"));
    }

    #[test]
    fn parses_nested_version_and_path_probes_without_duplicate_environment_field() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment_summary": "explicit container and host bridge summary",
              "environment": {"execution_container": {"repository": "/projects/pacman"}},
              "probes": [
                {
                  "name": "cargo",
                  "available": true,
                  "path": "/home/bchand/.cargo/bin/cargo",
                  "path_probe": {"command": "unicron host-exec bash -lc 'command -v cargo'", "exit_code": 0, "output": "/home/bchand/.cargo/bin/cargo"},
                  "version": "cargo 1.97.1 (c980f4866 2026-06-30)",
                  "version_probe": {"command": "unicron host-exec cargo --version", "exit_code": 0, "output": "cargo 1.97.1 (c980f4866 2026-06-30)"}
                }
              ],
              "missing_required_executables": []
            }"#,
        )
        .expect("nested probe shape parses");
        assert_eq!(
            preflight.environment,
            "explicit container and host bridge summary"
        );
        let cargo = preflight.tool("cargo").expect("cargo");
        assert_eq!(cargo.probe_command, "unicron host-exec cargo --version");
        assert_eq!(cargo.exit_code, Some(0));
        assert_eq!(
            cargo.version.as_deref(),
            Some("cargo 1.97.1 (c980f4866 2026-06-30)")
        );
        assert_eq!(
            cargo.probe_output.as_deref(),
            Some(cargo.version.as_deref().unwrap())
        );
        assert!(preflight.is_available("cargo"));
    }

    #[test]
    fn failed_container_probe_does_not_inherit_successful_version_probe_evidence() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "failed container probe plus successful host version probe",
              "probes": [
                {
                  "name": "cargo",
                  "available": true,
                  "path": "/usr/bin/cargo",
                  "version": "cargo 1.97.1",
                  "probe": {"command": "cargo --version", "exit_code": 127, "output": "cargo: command not found"},
                  "version_probe": {"command": "unicron host-exec cargo --version", "exit_code": 0, "output": "cargo 1.97.1"}
                }
              ],
              "missing_required_executables": []
            }"#,
        )
        .expect("mixed probe preflight parses");
        let container = preflight
            .tool_for_context("cargo", EvidenceContext::Container)
            .expect("container probe entry");
        assert_eq!(container.probe_command, "cargo --version");
        assert_eq!(container.exit_code, Some(127));
        assert_eq!(
            container.probe_output.as_deref(),
            Some("cargo: command not found")
        );
        assert!(!container.is_host_bridge());
        assert!(
            !preflight.is_available_for_context("cargo", EvidenceContext::Container),
            "failed container probe must not inherit version_probe exit 0"
        );
        assert!(preflight.is_missing_for_context("cargo", EvidenceContext::Container));
        assert!(
            preflight
                .tool_for_context("cargo", EvidenceContext::HostBridge)
                .is_none(),
            "failed container probe is not host-bridge evidence"
        );
    }

    #[test]
    fn merges_host_bridge_probes_prefers_available_entry_and_overrides_missing_required() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "container lacks cargo; host bridge supplies it",
              "probed_executables": [
                {"name":"cargo","available":false,"path":null,"version_or_output":"cargo: command not found","probe_command":"cargo --version","exit_code":127},
                {"name":"node","available":true,"path":"/usr/local/bin/node","version_or_output":"v24.16.0","probe_command":"node --version","exit_code":0}
              ],
              "host_bridge_probes": [
                {"name":"cargo","available":true,"path":"host bridge (unicron host-exec)","version_or_output":"cargo 1.97.1","probe_command":"unicron host-exec cargo --version","exit_code":0}
              ],
              "missing_required_executables": ["cargo"]
            }"#,
        )
        .expect("host bridge merge parses");
        assert!(
            preflight.missing_required.is_empty(),
            "available host probe overrides stale missing list"
        );
        assert_eq!(preflight.tools_named("cargo").count(), 2);
        let cargo = preflight.tool("cargo").expect("cargo");
        assert!(cargo.available);
        assert_eq!(cargo.probe_command, "unicron host-exec cargo --version");
        assert!(preflight.is_available("cargo"));
        assert!(!preflight.is_missing("cargo"));
        assert!(
            !preflight
                .missing_executable_names()
                .contains(&"cargo".to_string())
        );

        let mapped = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "map-shaped host probes",
              "tools": [
                {"name":"cargo","available":false,"path":null,"version_or_output":"missing","probe_command":"cargo --version","exit_code":127}
              ],
              "host_bridge_probes": {
                "cargo": {"available": true, "path": "host bridge", "version_or_output": "cargo 1.97.1", "probe_command": "unicron host-exec cargo --version", "exit_code": 0}
              },
              "missing_required": ["cargo"]
            }"#,
        )
        .expect("map-shaped host bridge probes parse");
        let cargo = mapped
            .tool("cargo")
            .expect("cargo fallback name from map key");
        assert_eq!(cargo.name, "cargo");
        assert!(cargo.available);
        assert!(mapped.is_available("cargo"));
        assert!(mapped.missing_required.is_empty());
    }

    #[test]
    fn malformed_tool_entries_fail_with_the_entry_name() {
        let error = EnvironmentPreflight::parse(
            r#"{"schema":"1","environment":"x","tools":{"node":"not an object"}}"#,
        )
        .expect_err("malformed map entry must not be dropped");
        assert!(
            error.contains("node") && error.contains("malformed"),
            "{error}"
        );

        let error = EnvironmentPreflight::parse(
            r#"{"schema":"1","environment":"x","probes":[{"name":"cargo","available":"maybe","probe_command":"cargo --version","exit_code":0}]}"#,
        )
        .expect_err("malformed array entry must not be dropped");
        assert!(
            error.contains("cargo") && error.contains("malformed"),
            "{error}"
        );
    }

    #[test]
    fn validation_rejects_empty_or_dash_path_for_available_tool() {
        for path in [None, Some(""), Some("-")] {
            let preflight = EnvironmentPreflight {
                schema: "1".to_string(),
                environment: "x".to_string(),
                tools: vec![ProbedExecutable {
                    name: "cargo".to_string(),
                    available: true,
                    path: path.map(str::to_string),
                    version: Some("1.97".to_string()),
                    probe_command: "cargo --version".to_string(),
                    exit_code: Some(0),
                    probe_output: None,
                }],
                missing_required: Vec::new(),
            };
            let error = preflight.validate().expect_err("path required");
            assert!(error.contains("has no resolved path"), "{error}");
        }
    }

    #[test]
    fn command_executable_unwraps_host_exec_env_and_shell_scripts() {
        assert_eq!(
            command_executable("cargo test --unit").as_deref(),
            Some("cargo")
        );
        assert_eq!(
            command_executable("CI=1 npx playwright test").as_deref(),
            Some("npx")
        );
        assert_eq!(
            command_executable("unicron host-exec cargo test --unit").as_deref(),
            Some("cargo")
        );
        // Compound shell syntax is rejected rather than checking only the
        // first executable.
        assert_eq!(
            command_executable("cargo test && node --test").as_deref(),
            None
        );
        assert_eq!(
            command_executable(
                "unicron host-exec sh -c 'cargo build && node --test tests/x.test.mjs'"
            )
            .as_deref(),
            None
        );
        assert_eq!(
            command_executable("unicron host-exec bash tests/e2e/run.sh").as_deref(),
            Some("bash")
        );
        assert_eq!(
            command_executable("unicron host-exec bash -lc 'cargo test --all && node --test'")
                .as_deref(),
            None
        );
        assert_eq!(
            command_executable("unicron host-exec bash -cl 'node --test tests/x.mjs'").as_deref(),
            Some("node")
        );
        assert_eq!(
            command_executable("unicron host-exec env FOO=1 cargo test").as_deref(),
            Some("cargo")
        );
        assert_eq!(
            command_executable("unicron host-exec node --test tests/x.test.mjs").as_deref(),
            Some("node")
        );
        assert_eq!(
            command_executable("/usr/bin/env FOO=bar /usr/local/bin/cargo test").as_deref(),
            Some("cargo")
        );
        assert_eq!(
            command_executable("\"/opt/tools/node\" --test").as_deref(),
            Some("node")
        );
        assert_eq!(
            command_executable("unicron host-exec sh -c 'node --test' && echo done").as_deref(),
            None
        );
        assert_eq!(
            command_executable("unicron host-exec sh -c 'node --test'").as_deref(),
            Some("node")
        );
        assert_eq!(
            command_executable("unicron host-exec CI=1 cargo test").as_deref(),
            None,
            "assignment directly after host-exec is passed as the host tool name"
        );
        assert_eq!(
            command_executable("unicron host-exec env CI=1 cargo test").as_deref(),
            Some("cargo"),
            "explicit env wrapper after host-exec stays valid"
        );
        assert_eq!(command_executable("   ").as_deref(), None);
        assert_eq!(command_executable("unicron host-exec").as_deref(), None);
    }

    #[test]
    fn command_executable_rejects_invalid_host_exec_tool_tokens() {
        for command in [
            "unicron host-exec /usr/bin/cargo test",
            "unicron host-exec ./cargo test",
            "unicron host-exec ../cargo test",
            "unicron host-exec 'tools\\cargo' test",
            "unicron host-exec /usr/bin/env FOO=1 cargo test",
            "unicron host-exec Rust test",
        ] {
            assert_eq!(
                command_executable(command).as_deref(),
                None,
                "host bridge rejects invalid tool name: {command}"
            );
        }
        assert_eq!(
            command_executable("unicron host-exec cargo test").as_deref(),
            Some("cargo")
        );
        assert_eq!(
            command_executable("unicron host-exec env FOO=1 cargo test").as_deref(),
            Some("cargo")
        );
        assert_eq!(
            command_executable("unicron host-exec env FOO=1 /usr/bin/cargo test").as_deref(),
            Some("cargo"),
            "absolute executable passed as an env argument stays valid"
        );
    }

    #[test]
    fn host_bridge_probes_bare_probe_command_keeps_host_provenance() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "container lacks cargo; host bridge list records a bare probe",
              "tools": [
                {"name":"cargo","available":false,"path":null,"version":"cargo: command not found","probe_command":"cargo --version","exit_code":127}
              ],
              "host_bridge_probes": [
                {"name":"cargo","available":true,"path":"host bridge","version_or_output":"cargo 1.97.1","probe_command":"cargo --version","exit_code":0}
              ],
              "missing_required": ["cargo"]
            }"#,
        )
        .expect("bare host-list probe preflight parses");
        assert!(
            preflight.missing_required.is_empty(),
            "host-list entry still clears stale missing-required cargo"
        );
        let host = preflight
            .tools
            .iter()
            .find(|tool| tool.available)
            .expect("host entry");
        assert!(host.is_host_bridge());
        assert_eq!(host.probe_command, "unicron host-exec cargo --version");
        assert!(preflight.is_available_for_context("cargo", EvidenceContext::HostBridge));
        assert!(!preflight.is_available_for_context("cargo", EvidenceContext::Container));
        assert!(preflight.is_missing_for_context("cargo", EvidenceContext::Container));
        assert_eq!(
            preflight
                .tool_for_context("cargo", EvidenceContext::Container)
                .expect("container entry")
                .probe_command,
            "cargo --version"
        );
        assert!(
            preflight
                .tool_for_context("cargo", EvidenceContext::HostBridge)
                .expect("host entry")
                .available
        );
    }

    #[test]
    fn host_exec_context_requires_host_evidence_not_container_availability() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "container has cargo; host bridge cargo probe failed",
              "tools": [
                {"name":"cargo","available":true,"path":"/usr/bin/cargo","version":"cargo 1.97.1","probe_command":"cargo --version","exit_code":0},
                {"name":"cargo","available":false,"path":null,"version":"host cargo failed","probe_command":"unicron host-exec cargo --version","exit_code":127}
              ],
              "missing_required": []
            }"#,
        )
        .expect("mixed preflight parses");
        assert!(preflight.is_available_for_context("cargo", EvidenceContext::Container));
        assert!(!preflight.is_available_for_context("cargo", EvidenceContext::HostBridge));
        assert!(preflight.is_missing_for_context("cargo", EvidenceContext::HostBridge));
        let host = preflight
            .tool_for_context("cargo", EvidenceContext::HostBridge)
            .expect("failed host entry");
        assert!(!host.available);
        assert_eq!(host.exit_code, Some(127));
    }

    #[test]
    fn command_uses_host_exec_detects_direct_env_and_shell_wrappers() {
        assert!(command_uses_host_exec("unicron host-exec cargo --version"));
        assert!(command_uses_host_exec(
            "/usr/local/bin/unicron host-exec cargo --version"
        ));
        assert!(command_uses_host_exec(
            "CI=1 unicron host-exec cargo --version"
        ));
        assert!(command_uses_host_exec(
            "env FOO=1 unicron host-exec cargo --version"
        ));
        assert!(command_uses_host_exec(
            "sh -c 'unicron host-exec cargo --version'"
        ));
        assert!(command_uses_host_exec(
            "bash -lc 'unicron host-exec bash -lc cargo'"
        ));
        assert!(!command_uses_host_exec("cargo --version"));
        assert!(!command_uses_host_exec(
            "unicron host-exec-bridge cargo --version"
        ));
    }

    #[test]
    fn host_bridge_shims_match_dockerfile_tools() {
        for shim in ["tar", "zip", "unzip", "jar", "java", "javac", "mvn"] {
            assert!(is_verified_host_shim(shim), "{shim}");
        }
        for non_shim in ["cargo", "node", "npx", "rustc", ""] {
            assert!(!is_verified_host_shim(non_shim), "{non_shim}");
        }
    }

    #[test]
    fn verified_host_shim_paths_accept_only_bare_or_usr_local_bin() {
        for shim in ["tar", "zip", "unzip", "jar", "java", "javac", "mvn"] {
            assert!(
                command_resolves_to_verified_host_shim(shim),
                "bare shim {shim}"
            );
            let installed = format!("/usr/local/bin/{shim}");
            assert!(
                command_resolves_to_verified_host_shim(&format!("{installed} -q")),
                "installed shim path {installed}"
            );
            let other = format!("/usr/bin/{shim}");
            assert!(
                !command_resolves_to_verified_host_shim(&other),
                "other explicit path {other} must not use the shim exception"
            );
            assert!(
                !command_resolves_to_verified_host_shim(&format!("./{shim}")),
                "relative shim path ./{shim} must not use the shim exception"
            );
        }
        assert!(command_resolves_to_verified_host_shim(
            "env CI=1 /usr/local/bin/mvn -q test"
        ));
        assert!(!command_resolves_to_verified_host_shim("cargo test"));
    }

    #[test]
    fn host_availability_reconciles_across_all_merged_tool_lists() {
        for field in ["tools", "probes", "probed_executables", "executables"] {
            let raw = format!(
                r#"{{
                  "schema": "unicron.environment-preflight.v1",
                  "environment": "container lacks cargo; host bridge supplies cargo",
                  "{field}": [
                    {{"name":"cargo","available":false,"path":null,"version":"cargo: command not found","probe_command":"cargo --version","exit_code":127}},
                    {{"name":"cargo (host bridge)","available":true,"path":"host bridge (unicron host-exec)","version":"cargo 1.97.1","probe_command":"unicron host-exec cargo --version","exit_code":0}}
                  ],
                  "missing_required": ["cargo"]
                }}"#
            );
            let preflight = EnvironmentPreflight::parse(&raw).expect("preflight parses");
            assert!(
                preflight.missing_required.is_empty(),
                "{field}: successful host probe must clear stale missing_required"
            );
            assert!(preflight.is_available("cargo"), "{field}");
            assert!(!preflight.is_missing("cargo"), "{field}");
            assert!(
                preflight.is_available_for_execution("cargo", true),
                "{field}: host bridge allowed"
            );
            assert!(
                !preflight.is_available_for_execution("cargo", false),
                "{field}: container cargo is unavailable"
            );
            assert!(
                preflight.is_missing_for_execution("cargo", false),
                "{field}: container cargo must be reported missing"
            );
            let container = preflight
                .tool_for_execution("cargo", false)
                .expect("container entry");
            assert!(!container.available, "{field}");
            assert_eq!(container.probe_command, "cargo --version", "{field}");
            let host = preflight
                .tool_for_execution("cargo", true)
                .expect("host entry");
            assert!(host.available, "{field}");
            assert_eq!(
                host.probe_command, "unicron host-exec cargo --version",
                "{field}"
            );
        }
    }

    #[test]
    fn explicit_missing_without_successful_host_probe_stays_missing() {
        let unavailable = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "container lacks cargo; host probe also failed",
              "tools": [
                {"name":"cargo","available":false,"path":null,"version":"cargo: command not found","probe_command":"cargo --version","exit_code":127},
                {"name":"cargo","available":false,"path":null,"version":"host bridge unavailable","probe_command":"unicron host-exec cargo --version","exit_code":127}
              ],
              "missing_required": ["cargo"]
            }"#,
        )
        .expect("failed host probe parses");
        assert_eq!(unavailable.missing_required, vec!["cargo".to_string()]);
        assert!(unavailable.is_missing("cargo"));
        assert!(!unavailable.is_available("cargo"));
        assert!(!unavailable.is_available_for_execution("cargo", true));

        let absent_host = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "container lacks cargo; no host probe recorded",
              "tools": [
                {"name":"cargo","available":false,"path":null,"version":"cargo: command not found","probe_command":"cargo --version","exit_code":127}
              ],
              "missing_required": ["cargo"]
            }"#,
        )
        .expect("container-only preflight parses");
        assert_eq!(absent_host.missing_required, vec!["cargo".to_string()]);
        assert!(absent_host.is_missing("cargo"));
        assert!(!absent_host.is_available_for_execution("cargo", true));
    }

    #[test]
    fn host_bridge_probes_entry_is_host_evidence_even_for_missing_reconciliation() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "legacy host bridge list",
              "tools": [
                {"name":"cargo","available":false,"path":null,"version":"missing","probe_command":"cargo --version","exit_code":127}
              ],
              "host_bridge_probes": [
                {"name":"cargo (host bridge)","available":true,"path":"host bridge","version_or_output":"cargo 1.97.1","probe_command":"unicron host-exec cargo --version","exit_code":0}
              ],
              "missing_required": ["cargo"]
            }"#,
        )
        .expect("legacy host bridge preflight parses");
        assert!(preflight.missing_required.is_empty());
        assert!(preflight.is_available("cargo"));
        assert!(preflight.is_available_for_execution("cargo", true));
        assert!(!preflight.is_available_for_execution("cargo", false));
    }

    #[test]
    fn qualified_duplicate_tool_names_prefer_available_host_entry() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "container lacks cargo; host bridge supplies cargo",
              "probes": [
                {"name":"cargo (container direct)","available":false,"path":null,"version":"bash: line 1: cargo: command not found","command":"cargo --version","exit_code":127},
                {"name":"cargo (host bridge)","available":true,"path":"unicron host-exec cargo","version":"cargo 1.97.1 (c980f4866 2026-06-30)","command":"unicron host-exec cargo --version","exit_code":0}
              ],
              "missing_required_executables": []
            }"#,
        )
        .expect("qualified live preflight parses");
        assert_eq!(preflight.tools_named("cargo").count(), 2);
        let cargo = preflight.tool("cargo").expect("cargo matched");
        assert_eq!(cargo.name, "cargo (host bridge)");
        assert!(cargo.available);
        assert_eq!(cargo.exit_code, Some(0));
        assert!(preflight.is_available("cargo"));
        assert!(!preflight.is_missing("cargo"));
        assert!(
            !preflight
                .missing_executable_names()
                .contains(&"cargo".to_string())
        );
    }

    #[test]
    fn probe_command_executable_alias_matches_npx_playwright_entry() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "host bridge supplies Playwright",
              "host_bridge_probes": [
                {"name":"npx-playwright","available":true,"path":"host bridge (unicron host-exec)","version_or_output":"Version 1.66.1","probe_command":"unicron host-exec npx playwright --version","exit_code":0}
              ],
              "missing_required_executables": ["npx"]
            }"#,
        )
        .expect("npx-playwright preflight parses");
        assert!(
            preflight.missing_required.is_empty(),
            "host probe executable alias must clear stale missing npx"
        );
        let entry = preflight.tool("npx").expect("npx matched via probe");
        assert_eq!(entry.name, "npx-playwright");
        assert!(preflight.is_available("npx"));
        assert!(!preflight.is_missing("npx"));
    }

    #[test]
    fn host_bridge_alias_overrides_stale_missing_required_and_keeps_unrelated_names() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "container lacks cargo; host bridge supplies cargo",
              "probes": [
                {"name":"cargo (container direct)","available":false,"path":null,"version":"cargo: command not found","probe_command":"cargo --version","exit_code":127}
              ],
              "host_bridge_probes": [
                {"name":"cargo (host bridge)","available":true,"path":"host bridge","version_or_output":"cargo 1.97.1","probe_command":"unicron host-exec cargo --version","exit_code":0}
              ],
              "missing_required_executables": ["cargo", "zip"]
            }"#,
        )
        .expect("host bridge alias preflight parses");
        assert_eq!(preflight.missing_required, vec!["zip".to_string()]);
        assert!(preflight.is_available("cargo"));
        assert!(!preflight.is_missing("cargo"));
        assert!(preflight.is_missing("zip"));
        assert_eq!(preflight.missing_executable_names(), vec!["zip"]);
    }
}
