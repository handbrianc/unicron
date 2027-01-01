//! Executable-scoped host tool name validation shared by the runner verdict
//! validation and the host bridge. A host installation request must name a
//! single executable basename on the host PATH, never a language, package
//! label, target triple, version string, or capability label.

/// Language names and capability/package labels that are not executable
/// basenames on the host PATH.
const NON_EXECUTABLE_NAMES: &[&str] = &[
    "rust",
    "golang",
    "typescript",
    "javascript",
    "csharp",
    "wasm",
    "webassembly",
    "browser",
    "browser_e2e",
    "browser-e2e",
    "frontend",
    "backend",
    "capability",
    "toolchain",
    "target",
];

/// Validate that `tool` is a single safe executable basename. Returns a named
/// error describing the violated executable-name rule.
pub fn validate_host_tool_name(tool: &str) -> Result<(), String> {
    if tool.is_empty() || tool.trim() != tool {
        return Err(format!(
            "invalid host tool name `{tool}`: expected a single executable basename without \
             surrounding whitespace"
        ));
    }
    if tool.contains(['/', '\\', '\0']) || tool.chars().any(char::is_whitespace) {
        return Err(format!(
            "invalid host tool name `{tool}`: expected a single executable basename without \
             path separators or whitespace"
        ));
    }
    let lowered = tool.to_ascii_lowercase();
    if NON_EXECUTABLE_NAMES.contains(&lowered.as_str()) {
        return Err(format!(
            "invalid host tool name `{tool}`: language names and capability or package labels \
             are not executable basenames"
        ));
    }
    if looks_like_version_string(tool) {
        return Err(format!(
            "invalid host tool name `{tool}`: version strings are not executable basenames"
        ));
    }
    if looks_like_target_or_package_label(&lowered) {
        return Err(format!(
            "invalid host tool name `{tool}`: toolchain target triples and package labels are \
             not executable basenames"
        ));
    }
    let mut chars = tool.chars();
    let Some(first) = chars.next() else {
        return Err(format!(
            "invalid host tool name `{tool}`: expected a single executable basename"
        ));
    };
    let valid = first.is_ascii_lowercase()
        && chars.all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '.' | '_' | '+' | '-')
        });
    if !valid {
        return Err(format!(
            "invalid host tool name `{tool}`: expected a single executable identifier \
             [a-z][a-z0-9._+-]* without path separators"
        ));
    }
    Ok(())
}

fn looks_like_version_string(tool: &str) -> bool {
    if tool.contains('@') {
        return true;
    }
    if tool.chars().all(|ch| ch.is_ascii_digit() || ch == '.') {
        return true;
    }
    if let Some(rest) = tool.strip_prefix('v')
        && rest.chars().next().is_some_and(|ch| ch.is_ascii_digit())
    {
        return true;
    }
    // Version-suffixed names such as `node-20.11.1` or `python-3.12`.
    if let Some((_, suffix)) = tool.rsplit_once('-')
        && !suffix.is_empty()
        && suffix.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
    {
        return true;
    }
    false
}

fn looks_like_target_or_package_label(lowered: &str) -> bool {
    let parts: Vec<&str> = lowered.split('-').collect();
    if parts.len() < 3 {
        return false;
    }
    let first = parts[0];
    let known_arch = [
        "wasm32",
        "wasm64",
        "i686",
        "i586",
        "x86_64",
        "x86",
        "aarch64",
        "armv7",
        "arm",
        "riscv64",
        "riscv32",
        "thumbv7",
        "powerpc64",
        "s390x",
        "sparc64",
        "loongarch64",
    ];
    let known_os_or_env = [
        "unknown", "linux", "darwin", "windows", "freebsd", "netbsd", "openbsd", "android", "gnu",
        "musl", "msvc", "none", "uefi",
    ];
    let known_package_segments = [
        "openjdk",
        "jdk",
        "jre",
        "headless",
        "devel",
        "default",
        "gnu",
        "win32",
        "gnutarget",
        "maven",
        "apache",
        "microsoft",
    ];
    known_arch.contains(&first)
        || parts
            .iter()
            .any(|part| known_os_or_env.contains(part) || known_package_segments.contains(part))
        || (parts.len() >= 4 && parts.iter().all(|part| !part.is_empty()))
}

/// Whether `tool` is a valid executable basename.
pub fn is_valid_host_tool_name(tool: &str) -> bool {
    validate_host_tool_name(tool).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_executable_basenames_and_rejects_non_executables() {
        for valid in [
            "zip", "tar", "git", "python3", "git-lfs", "java", "mvn", "dotnet", "nodejs",
        ] {
            assert!(validate_host_tool_name(valid).is_ok(), "{valid}");
        }
        for (invalid, expected) in [
            ("../zip", "path separators"),
            ("tools/zip", "path separators"),
            ("wasm32-unknown-unknown", "target"),
            ("x86_64-unknown-linux-gnu", "target"),
            ("Rust", "language"),
            ("rust", "language"),
            ("browser", "capability"),
            ("1.2.3", "version"),
            ("node@20", "version"),
            ("GnuWin32.Tar", "identifier"),
            ("default-jdk-headless", "package"),
        ] {
            let error = validate_host_tool_name(invalid).unwrap_err();
            assert!(error.contains(expected), "{invalid}: {error}");
        }
    }
}
