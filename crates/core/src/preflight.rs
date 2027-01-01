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
            .filter_map(|(name, value)| {
                let mut tool: ProbedExecutable = serde_json::from_value(value).ok()?;
                if tool.name.trim().is_empty() {
                    tool.name = name;
                }
                Some(tool)
            })
            .collect(),
    })
}

/// Project-level shared preflight cache path (`<root>/.unicron/environment-preflight.json`).
pub fn project_preflight_path(project_root: &std::path::Path) -> std::path::PathBuf {
    project_root
        .join(".unicron")
        .join("environment-preflight.json")
}

/// Reads and validates the shared project-level preflight cache. Missing,
/// malformed, or invalid artifacts return `None` so callers fall back to
/// on-demand probing.
pub fn read_project_preflight(project_root: &std::path::Path) -> Option<EnvironmentPreflight> {
    let raw = std::fs::read_to_string(project_preflight_path(project_root)).ok()?;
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
    pub fn prompt_summary(&self) -> String {
        let mut lines = vec![
            format!("environment preflight schema {}", self.schema.trim()),
            format!("environment: {}", self.environment.trim()),
        ];
        for tool in &self.tools {
            let state = if tool.available && tool.exit_code == Some(0) {
                "available"
            } else {
                "unavailable"
            };
            let path = tool.path.as_deref().unwrap_or("-");
            let version = tool
                .version
                .as_deref()
                .or(tool.probe_output.as_deref())
                .unwrap_or("-");
            let version: String = version.chars().take(120).collect();
            lines.push(format!(
                "- {}: {state} path={path} version={version} exit={:?} probe=`{}`",
                tool.name, tool.exit_code, tool.probe_command
            ));
        }
        if !self.missing_required.is_empty() {
            lines.push(format!(
                "missing required executables: {}",
                self.missing_required.join(", ")
            ));
        }
        lines.join("\n")
    }
}

/// Extracts the executable basename from a planned suite command, skipping
/// leading `VAR=value` assignments.
pub fn command_executable(command: &str) -> Option<&str> {
    command
        .split_whitespace()
        .find(|token| !token.contains('='))
        .map(|token| token.trim_matches(|ch| matches!(ch, '"' | '\'' | '`')))
        .map(|token| token.rsplit(['/', '\\']).next().unwrap_or(token))
        .filter(|token| !token.is_empty())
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
}
