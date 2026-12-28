#![cfg(target_os = "linux")]

use std::{fs, process::Command};
#[test]
fn launcher_replaces_its_process_with_exact_arguments_and_clean_environment() {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().to_str().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rustward-exec"))
        .args(["/synthetic/runtime", work, "/usr/bin/env"])
        .env_clear()
        .env("SYNTHETIC_INHERITED", "private")
        .env("PATH", "/bad")
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let lines = text.lines().collect::<std::collections::BTreeSet<_>>();
    let expected = [
        "PATH=/synthetic/runtime/bin".into(),
        format!("HOME={work}"),
        format!("TMPDIR={work}"),
        format!("RUSTWARD_WORK_DIRECTORY={work}"),
        "LANG=C.UTF-8".into(),
        "LC_ALL=C.UTF-8".into(),
        "TZ=UTC".into(),
    ];
    assert_eq!(lines, expected.iter().map(String::as_str).collect());
    let executable = root.path().join("task=value");
    fs::copy("/usr/bin/printf", &executable).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rustward-exec"))
        .args([
            "/synthetic/runtime",
            work,
            executable.to_str().unwrap(),
            "%s\n",
            "a=b",
            "two words",
            "$HOME;*",
            "",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"a=b\ntwo words\n$HOME;*\n\n");
    let output = Command::new(env!("CARGO_BIN_EXE_rustward-exec"))
        .args(["/synthetic/runtime", work, "/synthetic/missing"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(output.stderr, b"Rustward could not start the command.\n");
}

#[test]
fn passes_only_the_declared_credential_path() {
    let root = tempfile::tempdir().unwrap();
    let value = "synthetic-credential";
    let file = root.path().join("source");
    fs::write(&file, value).unwrap();
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let helper = bin.join("systemd-creds");
    fs::write(
        &helper,
        "#!/bin/sh\n[ \"$1\" = --user ] && [ \"$4\" = --name=sample ] && /bin/cat \"$5\"",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(helper, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |name: &str, directory: Option<&std::path::Path>, python: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rustward-exec"));
        command
            .current_dir(root.path())
            .env_clear()
            .env("RUSTWARD_CREDENTIAL_FILE", "/wrong");
        if let Some(path) = directory {
            command.env("RUNTIME_DIRECTORY", path);
        }
        command.args([
            "--credential-file",
            name,
            file.to_str().unwrap(),
            root.path().to_str().unwrap(),
        ]);
        if python {
            command.args(["--python-environment", "/shared/version"]);
        }
        command
            .args([root.path().to_str().unwrap(), "/work", "/usr/bin/env"])
            .output()
            .unwrap()
    };
    let result = run("sample", Some(root.path()), true);
    assert!(result.status.success());
    let env = String::from_utf8(result.stdout).unwrap();
    assert!(env.lines().any(|s| s
        == format!(
            "RUSTWARD_CREDENTIAL_FILE={}",
            root.path().join("sample").display()
        )));
    assert!(env.lines().any(|s| s == "VIRTUAL_ENV=/shared/version"));
    assert!(!env.contains("RUNTIME_DIRECTORY") && !env.contains(value));
    assert_eq!(
        fs::read_to_string(root.path().join("sample")).unwrap(),
        value
    );
    assert_eq!(
        fs::metadata(root.path().join("sample"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o400
    );
    for (name, directory) in [
        ("sample", None),
        ("sample", Some(std::path::Path::new("relative"))),
        ("absent", Some(root.path())),
        ("../sample", Some(root.path())),
    ] {
        assert!(!run(name, directory, false).status.success());
    }
}

#[test]
fn isolated_execution_refuses_an_untrusted_source_before_running_the_helper() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    fs::write(&source, b"synthetic").unwrap();
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let helper = bin.join("systemd-creds");
    fs::write(&helper, "#!/bin/sh\n: > helper-ran\n").unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    let dir = root.path();
    let result = Command::new(env!("CARGO_BIN_EXE_rustward-exec"))
        .current_dir(dir)
        .env("RUNTIME_DIRECTORY", dir)
        .args(["--isolated", "--credential-file", "sample"])
        .arg(&source)
        .arg(dir)
        .arg(dir)
        .arg(dir)
        .args(["/usr/bin/touch", "workload-ran"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert_eq!(
        result.stderr,
        b"Rustward could not prepare the required credential.\n"
    );
    assert!(result.stdout.is_empty());
    assert!(!dir.join("helper-ran").exists());
    assert!(!dir.join("workload-ran").exists());
}

#[test]
fn isolation_failure_never_falls_back_to_an_unprotected_program() {
    let root = tempfile::tempdir().unwrap();
    let absent = root.path().join("absent");
    let result = Command::new(env!("CARGO_BIN_EXE_rustward"))
        .arg("check-isolation")
        .arg(&absent)
        .current_dir(root.path())
        .output()
        .unwrap();
    assert!(!result.status.success());
    for (launcher, option) in [
        (env!("CARGO_BIN_EXE_rustward-exec"), "--isolated"),
        (env!("CARGO_BIN_EXE_rustward"), "launch-native"),
    ] {
        let result = Command::new(launcher)
            .current_dir(root.path())
            .args([option, "/runtime"])
            .arg(&absent)
            .args(["/usr/bin/touch", "workload-ran"])
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        assert!(!root.path().join("workload-ran").exists());
    }
}
