use std::process::Command;

#[test]
fn check_uses_builtin_model_when_file_and_environment_omit_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(dir.path().join("openspec")).expect("openspec");
    std::fs::write(
        dir.path().join("unicron.toml"),
        format!(
            "[project]\npath = {:?}\n[sidecar]\nsource = {:?}\n",
            dir.path().to_str().unwrap(),
            dir.path().to_str().unwrap()
        ),
    )
    .expect("config");

    let output = Command::new(env!("CARGO_BIN_EXE_unicron"))
        .args(["config", "check"])
        .current_dir(dir.path())
        .env_clear()
        .env("OPENCODE_BASE_URL", "http://127.0.0.1:1")
        .output()
        .expect("run config check");
    let stdout = String::from_utf8(output.stdout).expect("utf8 output");
    assert!(output.status.success(), "{stdout}");
    assert!(
        stdout.contains(&format!(
            "  default:     {} (built-in default)",
            unicron_config::DEFAULT_MODEL
        )),
        "{stdout}"
    );
    for role in unicron_config::ROLES {
        assert!(
            stdout.contains(&format!(
                "  {role:<12} {} (built-in default)",
                unicron_config::DEFAULT_MODEL
            )),
            "{stdout}"
        );
        assert!(
            stdout.contains(&format!(
                "  {role:<12} selection: {} (role model fallback)",
                unicron_config::DEFAULT_MODEL
            )),
            "{stdout}"
        );
    }
    assert!(stdout.contains("configuration check passed"), "{stdout}");
}

#[test]
fn check_reports_selection_model_provenance() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(dir.path().join("openspec")).expect("openspec");
    std::fs::write(
        dir.path().join("unicron.toml"),
        format!(
            "[project]\npath = {path:?}\n[sidecar]\nsource = {path:?}\n\
             [defaults]\nselection_model = \"opencode/instance-select\"\n\
             [roles.planner]\nselection_model = \"opencode/planner-select\"\n",
            path = dir.path().to_str().unwrap()
        ),
    )
    .expect("config");

    let output = Command::new(env!("CARGO_BIN_EXE_unicron"))
        .args(["config", "check"])
        .current_dir(dir.path())
        .env_clear()
        .env("OPENCODE_BASE_URL", "http://127.0.0.1:1")
        .output()
        .expect("run config check");
    let stdout = String::from_utf8(output.stdout).expect("utf8 output");
    assert!(output.status.success(), "{stdout}");
    let planner = unicron_config::Role::Planner;
    assert!(
        stdout.contains(&format!(
            "  {planner:<12} selection: opencode/planner-select (role override)"
        )),
        "{stdout}"
    );
    for role in unicron_config::ROLES {
        if role == planner {
            continue;
        }
        assert!(
            stdout.contains(&format!(
                "  {role:<12} selection: opencode/instance-select (instance default)"
            )),
            "{stdout}"
        );
    }
    assert!(stdout.contains("configuration check passed"), "{stdout}");
}
