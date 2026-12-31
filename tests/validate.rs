use std::{fs, os::unix::fs::symlink, process::Command};

#[test]
fn definition_roots_must_be_separate_from_application_state() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let root = tmp.path();
    for dir in ["tasks", "schedules", "state/output", "state-other"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    symlink("state", root.join("alias")).unwrap();
    let validate = |scope: &str, state: &str, definitions: &str| {
        fs::write(
            root.join("rustward.toml"),
            format!(
                "version=2\n[storage]\nstate_directory='{state}'\n[definitions]\n{scope}='{definitions}'\n"
            ),
        )
        .unwrap();
        Command::new(env!("CARGO_BIN_EXE_rustward"))
            .current_dir(root)
            .args(["validate", "./rustward.toml"])
            .output()
            .unwrap()
    };
    for scope in ["tasks", "schedules"] {
        let absolute = root.join("state");
        for (state, definitions) in [
            ("state", "state"),
            ("state", "state/./output"),
            ("state/output", "state"),
            ("state", "tasks/../state/output"),
            ("state", absolute.to_str().unwrap()),
            ("state/missing/child", "state"),
        ] {
            let result = validate(scope, state, definitions);
            let error = String::from_utf8(result.stderr).unwrap();
            assert!(!result.status.success(), "{scope} {state} {definitions}");
            assert!(error.contains(&format!("definitions.{scope}")), "{error}");
            assert!(error.contains("application-state directory"), "{error}");
        }
        for (state, definitions) in [
            ("state", "alias/output"),
            ("tasks/../state/output", "state"),
            ("tasks/../state", "tasks"),
            ("./state", "tasks"),
            ("alias/output", "state"),
            ("alias/future", "state"),
            ("state", "alias/../tasks"),
            ("state", "missing/../tasks"),
        ] {
            assert!(!validate(scope, state, definitions).status.success());
        }
        for (state, definitions) in [
            ("state", "state-other"),
            ("future/missing", "state"),
            ("state", "tasks/../schedules"),
        ] {
            let result = validate(scope, state, definitions);
            assert!(result.status.success(), "{result:?}");
        }
    }
    assert!(!root.join("future").exists());
    assert_eq!(fs::read_dir(root.join("state")).unwrap().count(), 1);
    let marker = root.join("new/new-installation");
    let contents = format!("{}\n", root.join("new").display());
    fs::create_dir(root.join("new")).unwrap();
    fs::write(&marker, &contents).unwrap();
    assert!(validate("tasks", "new", "tasks").status.success());
    assert_eq!(fs::read_to_string(marker).unwrap(), contents);
    assert_eq!(fs::read_dir(root.join("new")).unwrap().count(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn validation_and_startup_check_definitions_and_shared_access_before_first_use() {
    let root = tempfile::tempdir().unwrap();
    for dir in ["state", "tasks", "schedules"] {
        fs::create_dir(root.path().join(dir)).unwrap();
    }
    let state = root.path().join("state");
    let check = |settings: &str, valid: bool| {
        fs::write(
            root.path().join("rustward.toml"),
            format!("version=2\n[storage]\nstate_directory='state'\n{settings}"),
        )
        .unwrap();
        let validation = Command::new(env!("CARGO_BIN_EXE_rustward"))
            .current_dir(root.path())
            .args(["validate", "tasks/../rustward.toml"])
            .output()
            .unwrap();
        assert_eq!(validation.status.success(), valid, "{settings}");
        let result = Command::new(env!("CARGO_BIN_EXE_rustward"))
            .current_dir(root.path())
            .args(["serve", "tasks/../rustward.toml"])
            .arg(format!("validate-{}", std::process::id()))
            .args(["/runtimes", "/hosts"])
            .arg(&state)
            .args(["unused", "0"])
            .output()
            .unwrap();
        assert!(!result.status.success());
        let expected = if valid {
            "Keep work and catalogs separate"
        } else {
            "Invalid configuration"
        };
        assert!(String::from_utf8(result.stderr).unwrap().contains(expected));
    };
    for settings in [
        "[definitions]\ntasks='state'",
        "[definitions]\nschedules='tasks/../state'",
    ] {
        check(settings, false);
    }
    check("", true);
    let task = include_str!("../examples/tasks/synthetic-report.toml");
    let publish = |scope: &str| {
        fs::write(
            root.path().join("tasks/report.toml"),
            format!("{task}\n[credential]\nname='vault'\ndelivery='file'\nscope='{scope}'"),
        )
        .unwrap();
    };
    publish("shared");
    check("", true);
    check("[credentials.vault]\ntasks=[]", true);
    check("[credentials.vault]\ntasks=['report']", true);
    check("[credentials.vault]\ntasks=['report','report']", false);
    check("[credentials.vault]\ntasks=['missing']", false);
    check("[credentials.'../bad']\ntasks=[]", false);
    check("[credentials.vault]", false);
    publish("global");
    check("[credentials.vault]\ntasks=['report']", false);
    assert_eq!(fs::read_dir(state).unwrap().count(), 0);
}

#[test]
fn validates_without_running_the_program() {
    // The example program and working directory do not exist.
    let output = Command::new(env!("CARGO_BIN_EXE_rustward"))
        .args(["validate", "examples/rustward.toml"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("1 tasks")
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn reports_invalid_configuration_and_file_errors() {
    let output = Command::new(env!("CARGO_BIN_EXE_rustward"))
        .args(["validate", "Cargo.toml"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("Invalid configuration")
    );
    let output = Command::new(env!("CARGO_BIN_EXE_rustward"))
        .args(["validate", "examples/missing.toml"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("Invalid configuration")
    );
}

#[test]
fn rejects_unsupported_cli_arguments() {
    for arguments in [
        vec![],
        vec!["run", "examples/rustward.toml"],
        vec!["validate"],
        vec!["validate", "examples/rustward.toml", "extra"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_rustward"))
            .args(arguments)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8(output.stderr).unwrap().contains("Usage:"));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn service_reports_startup_and_control_errors() {
    let binary = env!("CARGO_BIN_EXE_rustward");
    let output = Command::new(binary)
        .args([
            "serve",
            "examples/missing.toml",
            "validation",
            "/runtimes",
            "/hosts",
            "/work",
            "missing",
            "0",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("service file must be named rustward.toml")
    );
    let output = Command::new(binary)
        .args(["ctl", "validation"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Control request"));
}

#[test]
fn both_executables_report_the_same_version() {
    for (name, binary) in [
        ("rustward", env!("CARGO_BIN_EXE_rustward")),
        ("rustward-exec", env!("CARGO_BIN_EXE_rustward-exec")),
    ] {
        let output = Command::new(binary).arg("--version").output().unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{name} {}\n", rustward::VERSION)
        );
        assert!(output.stderr.is_empty());
    }
}
