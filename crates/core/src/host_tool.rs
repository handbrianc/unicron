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

/// Validate that `tool` is a safe executable basename for host bridge
/// execution. This is deliberately separate from installation eligibility:
/// real executables such as `x86_64-linux-gnu-gcc` and
/// `wasm-bindgen-test-runner` are accepted, while unsafe names (empty,
/// surrounding/embedded whitespace, path separators, `.`/`..`, NUL, shell
/// metacharacters, or invalid identifier syntax) are rejected.
pub fn validate_host_tool_basename(tool: &str) -> Result<(), String> {
    validate_host_tool_safety(tool)?;
    validate_host_tool_identifier(tool)
}

/// Validate that `tool` is a single safe executable basename and an eligible
/// host installation target. Rejects the safe-basename violations plus
/// language/capability labels, version strings, actual toolchain target
/// triples, and package labels.
pub fn validate_host_tool_name(tool: &str) -> Result<(), String> {
    validate_host_tool_safety(tool)?;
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
    validate_host_tool_identifier(tool)
}

fn validate_host_tool_safety(tool: &str) -> Result<(), String> {
    if tool.is_empty() || tool.trim() != tool {
        return Err(format!(
            "invalid host tool name `{tool}`: expected a single executable basename without \
             surrounding whitespace"
        ));
    }
    if tool == "." || tool == ".." {
        return Err(format!(
            "invalid host tool name `{tool}`: `.` and `..` are not executable basenames"
        ));
    }
    if tool.contains(['/', '\\', '\0']) || tool.chars().any(char::is_whitespace) {
        return Err(format!(
            "invalid host tool name `{tool}`: expected a single executable basename without \
             path separators or whitespace"
        ));
    }
    const SHELL_METACHARACTERS: &str = ";|&<>$`'\"(){}[]*?!~#";
    if tool
        .chars()
        .any(|character| character.is_control() || SHELL_METACHARACTERS.contains(character))
    {
        return Err(format!(
            "invalid host tool name `{tool}`: shell metacharacters and control characters are \
             not allowed in an executable basename"
        ));
    }
    Ok(())
}

fn validate_host_tool_identifier(tool: &str) -> Result<(), String> {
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
    if parts.len() < 2 || parts.iter().any(|part| part.is_empty()) {
        return false;
    }
    looks_like_target_triple(&parts) || looks_like_package_label(&parts)
}

/// Match actual target triples (`<arch>-<vendor/os/abi>-...`) without treating
/// executable names that merely contain a target segment or a multiarch prefix
/// (such as `x86_64-linux-gnu-gcc`) as target triples.
fn looks_like_target_triple(parts: &[&str]) -> bool {
    let Some((first, rest)) = parts.split_first() else {
        return false;
    };
    is_target_arch(first) && rest.iter().all(|part| is_target_triple_segment(part))
}

fn is_target_arch(part: &str) -> bool {
    const KNOWN_TARGET_ARCHES: &[&str] = &[
        "wasm32",
        "wasm64",
        "i386",
        "i586",
        "i686",
        "x86_64",
        "x86",
        "aarch64",
        "arm",
        "riscv32",
        "riscv64",
        "thumbv7",
        "powerpc",
        "powerpc64",
        "s390x",
        "sparc",
        "sparc64",
        "loongarch64",
        "mips",
        "mips64",
        "avr",
        "hexagon",
        "xtensa",
        "bpf",
        "nvptx64",
    ];
    KNOWN_TARGET_ARCHES.iter().any(|arch| {
        part == *arch
            || part.strip_prefix(arch).is_some_and(|suffix| {
                !suffix.is_empty()
                    && suffix
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_'))
            })
    })
}

fn is_target_triple_segment(part: &str) -> bool {
    if part.is_empty() {
        return false;
    }
    const KNOWN_TARGET_SEGMENTS: &[&str] = &[
        "unknown",
        "pc",
        "apple",
        "ibm",
        "sun",
        "nvidia",
        "wrs",
        "uwp",
        "fortanix",
        "espressif",
        "kmc",
        "sony",
        "nintendo",
        "linux",
        "darwin",
        "windows",
        "freebsd",
        "netbsd",
        "openbsd",
        "dragonfly",
        "android",
        "ios",
        "tvos",
        "watchos",
        "visionos",
        "macos",
        "solaris",
        "illumos",
        "haiku",
        "redox",
        "hermit",
        "fuchsia",
        "aix",
        "vita",
        "psp",
        "psx",
        "espidf",
        "gnu",
        "musl",
        "msvc",
        "none",
        "uefi",
        "elf",
        "eabi",
        "eabihf",
        "sim",
        "sgx",
        "cuda",
        "ohos",
        "nto",
        "vxworks",
        "w64",
        "mingw32",
        "mingw",
        "wasm",
        "wasip1",
        "wasip2",
        "emscripten",
    ];
    KNOWN_TARGET_SEGMENTS.contains(&part)
        || [
            "gnu", "musl", "eabi", "msvc", "wasi", "windows", "linux", "darwin", "android",
            "freebsd", "macos", "ios",
        ]
        .iter()
        .any(|prefix| part.starts_with(prefix))
}

/// Match package/distribution labels such as `default-jdk-headless` or
/// `openjdk-17-jdk-headless`, which consist entirely of package words and
/// numeric version segments.
fn looks_like_package_label(parts: &[&str]) -> bool {
    const PACKAGE_LABEL_SEGMENTS: &[&str] = &[
        "openjdk",
        "jdk",
        "jre",
        "headless",
        "devel",
        "dev",
        "default",
        "maven",
        "apache",
        "microsoft",
        "win32",
        "gnutarget",
        "runtime",
        "sdk",
        "lib",
        "headers",
        "source",
        "sources",
        "docs",
        "bin",
        "common",
        "core",
        "full",
        "minimal",
        "latest",
        "stable",
        "lts",
    ];
    let mut saw_package_segment = false;
    for part in parts {
        if part.is_empty() {
            return false;
        }
        if part.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
            && part.chars().any(|ch| ch.is_ascii_digit())
        {
            continue;
        }
        if PACKAGE_LABEL_SEGMENTS.contains(part) {
            saw_package_segment = true;
            continue;
        }
        return false;
    }
    saw_package_segment
}

/// Whether `tool` is a valid executable basename and eligible host tool name.
pub fn is_valid_host_tool_name(tool: &str) -> bool {
    validate_host_tool_name(tool).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_executable_basenames_and_rejects_non_executables() {
        for valid in [
            "zip",
            "tar",
            "git",
            "python3",
            "git-lfs",
            "java",
            "mvn",
            "dotnet",
            "nodejs",
            "x86_64-linux-gnu-gcc",
            "wasm-bindgen-test-runner",
            "aarch64-linux-gnu-gcc",
            "arm-none-eabi-gcc",
            "x86_64-w64-mingw32-gcc",
            "rust-analyzer",
            "wasm-pack",
        ] {
            assert!(validate_host_tool_name(valid).is_ok(), "{valid}");
            assert!(validate_host_tool_basename(valid).is_ok(), "{valid}");
        }
        for (invalid, expected) in [
            ("../zip", "path separators"),
            ("tools/zip", "path separators"),
            ("bin\\zip", "path separators"),
            (".", "not executable basenames"),
            ("..", "not executable basenames"),
            ("", "whitespace"),
            (" zip", "whitespace"),
            ("zip\n", "whitespace"),
            ("zip;rm", "shell metacharacters"),
            ("zip&&rm", "shell metacharacters"),
            ("zip|cat", "shell metacharacters"),
            ("$(id)", "shell metacharacters"),
            ("zip`id`", "shell metacharacters"),
            ("zip*", "shell metacharacters"),
            ("wasm32-unknown-unknown", "target"),
            ("x86_64-unknown-linux-gnu", "target"),
            ("aarch64-apple-darwin", "target"),
            ("armv7-unknown-linux-gnueabihf", "target"),
            ("Rust", "language"),
            ("rust", "language"),
            ("browser", "capability"),
            ("1.2.3", "version"),
            ("node@20", "version"),
            ("gcc-13", "version"),
            ("GnuWin32.Tar", "identifier"),
            ("default-jdk-headless", "package"),
            ("openjdk-17-jdk-headless", "package"),
        ] {
            let error = validate_host_tool_name(invalid).unwrap_err();
            assert!(error.contains(expected), "{invalid}: {error}");
        }
    }

    #[test]
    fn basename_validation_accepts_real_executables_but_rejects_unsafe_names() {
        for valid in [
            "x86_64-linux-gnu-gcc",
            "wasm-bindgen-test-runner",
            "cargo",
            "rustc",
            "gcc-13",
            "clang-18",
        ] {
            assert!(validate_host_tool_basename(valid).is_ok(), "{valid}");
        }
        for invalid in [
            "",
            " ",
            ".",
            "..",
            "../escape",
            "dir/tool",
            "dir\\tool",
            "tool;id",
            "tool && other",
            "tool|other",
            "tool$(id)",
            "`tool`",
            "tool\nother",
            "tool\0name",
        ] {
            assert!(validate_host_tool_basename(invalid).is_err(), "{invalid:?}");
        }
    }
}
